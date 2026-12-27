//! `fennec-server` -- serves a fennecdb file, or a directory of them, over HTTP.
//!
//! ```text
//! fennec-server [--http 127.0.0.1:8080] [--file data.fennec] [--http-token secret]
//! curl -d '{"q": "list"}' http://127.0.0.1:8080/query
//! ```

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

use fennec_abi::given;
use fennec_core::prelude::*;
use fennec_http::replication::{self, compare, Follower, Replication};
use fennec_http::tenants::{Refused, Tenants};
use fennec_server::durability::{self, SyncPolicy};
use fennec_server::exit::{self, Code};
use std::io::{IsTerminal, Read, Write};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// What `--version` says after the version: a test build's mark, which
/// keeps one out of a release -- every release's package check holds the
/// line to `fennec-server <version>` (`tools/linux-packages-check.sh`).
/// `test-clock` lets a file move a tenant node's clock (`make chaos`).
const BUILD: &str = if cfg!(feature = "test-clock") {
    "+test-clock"
} else {
    ""
};

const USAGE: &str = "\
usage: fennec-server [options]

  -f, --file <path>         persistent fennecdb file (in-memory when absent;
                            `:memory:` would be a file so named, and is
                            refused)
      --http <address>      where the HTTP/JSON endpoint listens
                            default: 127.0.0.1:8080. Port 0 takes one the
                            system picks: the `listening on: http://<address>`
                            line on stderr names it
      --dir <path>          one file per tenant in this directory, served
                            under /t/<tenant>/
      --admin-token <value> token for /_admin/ (--dir only): create, delete,
                            freeze and move tenants. Without it, off. Also
                            read from FENNEC_ADMIN_TOKEN: argv shows up in `ps`.
                            Past loopback 32 bytes at least
      --idle-close <s>      close a tenant untouched for this long  default: 300
                            (0 = never). The next request reopens it
      --lease               write a tenant only while the router's lease names
                            it and has not lapsed (--dir), starting with none:
                            what lets fennec-shard --auto-failover promote the
                            node's tenants elsewhere without two primaries
      --no-mmap             read the file into memory instead of mapping it.
                            Mapping leaves the documents in the file and
                            holds only what is derived from them; read it
                            instead over a network file system, or to have
                            --max-memory cover the data as well
      --tenant-max-bytes <size>  each tenant's quota of file bytes (--dir):
                            a write that would take its file past it is
                            refused, 507, before it lands; deletes, drops and
                            compact still run. A size: 64M, 2G, or bytes
      --tenant-max-rows <n> each tenant's quota of rows, its own collections'
                            together: 507 past it, deletes still run
      --tenant-max-streams <n>  each tenant's subscriptions, /_changes waits
                            and Fennec-After waits together: 429 with
                            Retry-After past it
      --tenant-max-held <n> each tenant's writes held until they can write
                            (Fennec-Wait), its workers waiting for jobs: 429
                            with Retry-After past it
      --tenant-max-requests <n>  each tenant's requests in flight: 429 with
                            Retry-After past it, so one tenant cannot hold
                            every worker thread
      --tenant-writes-per-sec <n>  each tenant's rows written a second, a
                            token bucket a second deep, charged as each
                            write lands: a write that writes nothing costs
                            nothing. 429 with Retry-After while it is in
                            debt, and retry_after_ms in the body
      --tenant-write-bytes-per-sec <size>  each tenant's bytes written a
                            second, charged as each write lands: 429 with
                            Retry-After while it is in debt
                            Every quota is 0 (none) unless given, but for
                            streams and held writes: a quarter of
                            --max-connections each, so no one tenant's waits
                            hold more than half the node's connections. Set
                            per tenant over these with
                            PUT /_admin/tenants/<t>/quota, which a router
                            sends with the tenant (PUT /_shard/tenants/<t>/quota)
      --warm <all|off|list> build the hash, text, ordered and sparse indexes
                            after the open, one at a time beside the
                            queries, rather than on the first read of each:
                            all, off, or collections and collection.fields
                            by commas. A tenant's as it opens (--dir)

      --sync <policy>       off | always | <ms>, 1 at least  default: 250
                            writes are buffered; this policy decides when
                            they reach the disk. Refused, but for off, with
                            neither --file nor --dir: nothing is on disk
      --auto-compact <ratio|off>  compact a file on its own once this share
                            of it is dead -- versions updates and deletes
                            left behind -- and at least 64 MB, beside the
                            queries: the write lock is taken only to put the
                            new file in place; sooner once the file reaches
                            three quarters of the memory the system has for
                            its pages and a third of it is dead, so it stays
                            in the page cache. Every file served is looked
                            at every 5 s, tenants and replicas too
                            default: 0.5 (the file stays under twice its data)
      --no-checkpoint       do not write a checkpoint on shutdown. The
                            default is to write one: each HNSW graph that
                            changed is appended to the file and the next
                            open does not rebuild it (4.4 s -> 13 ms at
                            100k x 128). Nothing else is rewritten: a
                            replica behind the stop is sent its writes
      --exit-on-stdin-close  shut down as on SIGTERM -- sync, checkpoint,
                            the file's lock let go, exit 0 -- once stdin
                            ends: for a parent holding a pipe on it, whose
                            end closes however the parent ends, kill -9
                            too. What arrives is read and dropped. Stdin of
                            /dev/null ends at once, and the server exits at
                            once; a terminal is refused, and so is a
                            secret, policy or keys file that is stdin
      --max-connections <n> ceiling on concurrent connections (0 = unlimited)
                            default: 100. Every connection is a thread. A
                            subscription gives its place back once it
                            streams, counted under --http-max-streams
                            instead -- but on a --dir node or at
                            --http-max-streams 0, where it keeps it
      --idle-timeout <s>    close a keep-alive connection silent for this
                            long (0 = never)  default: 60
      --header-timeout <s>  a request's time from its first byte, and a
                            second more for each KiB of it that came, head
                            and body alike: slower than 1 KiB a second, it
                            is answered 408 and its connection ended
                            (0 = only --idle-timeout, a read at a time)
                            default: 10
      --write-timeout <s>   the longest a write of an answer waits for its
                            client to take any of it: a client reading
                            nothing is let go within twice this (0 = never)
                            default: 30
      --max-memory <MiB>    data footprint ceiling (0 = off, the default).
                            Above it, writes stop with 507; reads, `del`
                            and `compact` keep working. A third of the
                            container memory limit is a good start:
                            `compact` peaks at ~3x the file. With --dir it
                            covers the open tenants together, and opening one
                            more over it closes the idle ones first
      --user <uid>:<gid>    started as root, run as this user and group: the
                            directory the server writes in (--file's, or
                            --dir) handed to them first where it is a volume
                            of its own holding nothing but the database,
                            then root dropped for good, before any file is
                            opened. Also read from FENNEC_USER, which the
                            image sets to 65534:65534; started as anyone
                            else, the variable is passed over. Unix only
      --insecure            allow listening without a token on a non-loopback
                            address, and, with no token, answering a router
                            that listens on one
      --tls-cert <pem>      serve HTTPS alone, with this certificate chain
      --tls-key <pem>       (the server's first, then its intermediates) and
                            its private key, both or neither. --metrics
                            speaks it too. Read again as they change, a
                            look a second at most: a renewal needs no
                            restart
      --tls-ca <pem>        the CAs every https:// this server dials is held
                            to -- --replica-of's primary, --otlp-endpoint,
                            a tenant's primary -- in place of Mozilla's
                            roots, which it trusts without it

      --http-token <value>  require `Authorization: Bearer <value>`. Also read
                            from FENNEC_HTTP_TOKEN: argv shows up in `ps`.
                            Past loopback 32 bytes at least
      --jwt-secret <value>  also take HS256 JSON Web Tokens signed with this,
                            each held to --policy: which collections, which
                            rows (`where owner = $jwt.sub`). Also read from
                            FENNEC_JWT_SECRET; at least 32 bytes
      --jwt-secret-file <path>  the secret from a file, refused where a byte
                            order mark begins it, as an editor may save one
      --jwt-keys <path>     instead of a secret, the keys of a JWKS file
                            (its `keys` list): `oct` keys take HS256 tokens,
                            `RSA` keys an identity provider's RS256 ones and
                            `EC` keys on P-256 its ES256 ones, a token's
                            `kid` names its key. Read again as the file
                            changes, which is how keys rotate. Also read from
                            FENNEC_JWT_KEYS
      --jwt-require-exp <on|off>  refuse a token with no `exp` claim, which
                            would be good for ever  default: on
                            (--mint-token gives one an hour)
      --jwt-max-age <s>     refuse a token whose `exp` lies further ahead
                            than this (0 = no bound, the default)
      --jwt-issuer <iss>    take only a token whose `iss` is this, as written
                            (a trailing / and all); repeatable, any one of
                            them. Without it, any issuer the keys sign for
                            (with --jwt-keys, said at the start)
      --jwt-audience <aud>  take only a token whose `aud`, a text or a list,
                            holds this; repeatable, any one of them. Without
                            it, any audience. Give both whenever the keys
                            sign tokens for more than one app: a Cloudflare
                            Access team, an Auth0 tenant, Firebase (one set
                            of keys for every project there is). The two
                            lists are not paired: any issuer given, with any
                            audience given. Where the caller picks its own
                            `aud` (Google's identity tokens, GitHub Actions,
                            Kubernetes), they are not enough: pin `sub`,
                            `azp` or `repository` in the policy's rules
      --jwt-client <id>     take only a token whose `azp` -- or `client_id`
                            where it has none -- is this; repeatable. For a
                            Cognito pool: --jwt-client for its access
                            tokens, --jwt-audience for its ID tokens
                            A token these refuse is 401 naming the check
      --jwt-role-claim <name>  the claim a rule's `for <role>` reads, a text
                            or a list holding the role  default: role.
                            A role of more than a word is quoted in the
                            policy: for \"Account Admin\"
      --jwt-tenant-claim <name>  with --dir, the claim naming the tenant a
                            token is for: it reaches /t/<t>/ only when the
                            claim names <t> (a text, or a list holding it)
                            default: tenant
      --jwt-unbound-tenants with --dir, take a token without the tenant
                            claim for every tenant. Without it such a token
                            is refused (403): a policy's `owner = $jwt.sub`
                            matches the same user in every tenant's file. One
                            holding the claim as null, an empty text or no
                            tenant's name is refused either way
      --policy <path>       the rules a token is held to, one per line:
                            <collection|*> <grants> [where <filter>]
                            [for <role>], the grants read, insert, update,
                            delete and write (all three) joined by commas;
                            `<collection> append-only` refuses every
                            update and delete a token asks for there. A
                            claim is $jwt.<name>, or $jwt.\"<name>\" for a
                            name of other characters ($jwt.\"cognito:groups\"),
                            a top-level one: a path into a nested object
                            is refused, and an unquoted name running into
                            `-` or `:`. A `#` outside quotes is a comment
      --mint-token <claims> print a token for this JSON object of claims,
                            signed with the secret or the first `oct` key,
                            and exit. Claims naming no `exp` get one an
                            hour away (--jwt-max-age's, where sooner), and
                            none naming `iss`, `aud` or `azp` the first
                            --jwt-issuer, --jwt-audience or --jwt-client
                            given: no token the server would refuse
                            Every --jwt-* flag but the keys' is refused
                            without --jwt-secret or --jwt-keys
      --http-cors <origin>  `Access-Control-Allow-Origin` (e.g. * or
                            https://example.com). Without it, no CORS header
      --http-read-only      turn off writes
      --hooks <path>        take webhook events at POST /_hooks/<name> (--file
                            only): a line a hook, `<name> <scheme> <secret
                            file> [<secret file>] [keep <d>] [tolerance <d>]
                            [key body] [max-body <size>]`, the
                            scheme stripe, github or standard (Standard
                            Webhooks, Svix), two secret files while a secret
                            rolls. Each event is verified by its signature
                            before anything of it is read, taken once by its
                            key by the statements defined `on hook <name>`,
                            and answered 2xx once it is on disk whatever
                            --sync says. Read at the start: a change needs a
                            restart. A node's tenants (--dir) take theirs at
                            /t/<tenant>/_hooks/<name>, each tenant's secrets
                            set with PUT /_admin/tenants/<tenant>/hooks/<name>
      --studio              serve fennec studio, the admin pages, at
                            /_studio/: collections, rows and edits in a
                            browser, with the token pasted into the page and
                            no authority of their own. Off by default; keep
                            it on a private network or behind your own auth
      --studio-connect <origin>  one origin the studio's pages may also send
                            requests to: a router (https://router:8080)
      --mcp                 serve MCP, the Model Context Protocol, at POST
                            /_mcp (/t/<tenant>/_mcp with --dir): an agent's
                            schema, search, query and get tools, each a
                            statement held to the request's token as
                            /query is. Off by default
      --mcp-write           also the write tool: put, insert, set and del,
                            within the token's grants. Implies --mcp
      --mcp-memory <collection>  also remember, recall and forget, an
                            agent's memories in this collection, made at
                            the first one. Implies --mcp
      --mcp-max-rows <n>    the most rows a tool answers, 1 to 10000; past
                            it the call is refused, never cut. Implies
                            --mcp  default: 100
      --mcp-max-bytes <size>  the most bytes a tool answers, refused past
                            it. Implies --mcp  default: 64K
      --mcp-calls-per-sec <n>  tool calls a second from one token's subject
                            (0 = no bound). Implies --mcp  default: 20
      --idempotency-ttl <s>  how long a write's Idempotency-Key and answer
                            are kept, in seconds, 1 at least. default: 86400
      --call-max-rows <n>   the most rows a named statement's call examines;
                            past it the call is put back  default: 100000
      --call-rate <n>       calls a second from one scoped token's subject,
                            and runs of the statements bound to its writes
                            (0 = no bound)  default: 100
      --request-rate <n>    requests a second from one scoped token's subject
                            to a database, every route; past it 429 with
                            the wait (0 = no bound)  default: 1000
      --request-max-rows <n>  the most rows one request of a scoped token
                            examines, a /batch's statements together; a
                            call's body is held to --call-max-rows instead;
                            past it 400, never cut (0 = no bound)
                            default: 10000000
      --http-max-answer-bytes <size>  the most bytes a read's answer holds,
                            counted as it is written; past it refused (413),
                            never cut: page it with limit and offset
                            (0 = no ceiling)  default: 256M
      --http-max-streams <n>  ceiling on a database's concurrent subscriptions,
                            on a --dir node each tenant's (0 = unlimited)
                            default: 64. Subscriptions (`GET /<name>/changes`)
                            are long lived and each holds a thread, counted
                            apart from --max-connections: a file's server
                            holds that many connections and this many
                            streams at most. At 0 a subscription stays one
                            of --max-connections. On a --dir node each is
                            one of --max-connections too, which every tenant
                            shares: --tenant-max-streams and
                            --tenant-max-held bound each tenant's share, and
                            a tenant whose quota bounds its streams is held
                            to that quota alone, this one bounding a tenant
                            whose quota bounds none
      --http-keepalive <s>  keep-alive interval while a subscription is silent
                            default: 20. Proxies drop silent connections
      --http-gzip <bytes|off>  an answer (JSON, NDJSON, text) this long or
                            longer goes as gzip to a client whose
                            Accept-Encoding takes it, a subscription's
                            events too; never one carrying an ETag, nor
                            to a client on this host or a private network
                            default: 1400. off: never
      --http-gzip-local     compress for a client on this host or a private
                            network too: behind a load balancer that does
                            not compress, or over a slow private link
      --changes <n>         entry count of the change ring  default: 4096.
                            It decides how far behind a subscriber may fall:
                            on overflow that subscriber is reseeded. At 100
                            writes per second, 4096 is a ~40 second window.
                            24 bytes per entry

      --slow-ms <ms>        log every statement that takes this long or longer,
                            with its text, from its arrival to its answer,
                            as a JSON line on stderr; 0 logs every one.
                            Off by default
      --audit <path>        append a JSON line to this file for each request
                            refused for its token, each change of the schema
                            and each admin request. Off by default
      --auth-delay <ms>     how long a refused token waits before it is
                            answered, doubled for each refusal from the same
                            address within a minute, 5 s at most. 0 turns it
                            off. default: 100
      --metrics <address>   also serve /_metrics, and nothing else, here --
                            an address apart from the data's. Readable with
                            --http-token or --admin-token; a non-loopback
                            address wants one of them (or --insecure)

      --otlp-endpoint <url> send OpenTelemetry traces, OTLP over HTTP as JSON,
                            to this collector: http://localhost:4318 (the
                            OpenTelemetry Collector, the Datadog Agent's OTLP
                            receiver), or an https:// one, its certificate
                            held to --tls-ca or Mozilla's roots. Also read from
                            OTEL_EXPORTER_OTLP_TRACES_ENDPOINT and
                            OTEL_EXPORTER_OTLP_ENDPOINT. Off by default
      --otlp-header <k=v>   a header on every post, such as an API key;
                            repeatable. Also OTEL_EXPORTER_OTLP_HEADERS
      --trace-sample <ratio>  the share of the requests that start a trace
                            here that are kept, 0 to 1  default: 1 with an
                            endpoint. A request whose traceparent was sampled
                            is traced whatever the ratio. This alone says it:
                            OTEL_TRACES_SAMPLER is not read. The service is
                            named by OTEL_SERVICE_NAME  default: fennec-server

      --replication-token <value>  turn replication on: /_replication feeds
                            replicas the writes on this file's disk, reports
                            status, and promotes a replica. With --dir every
                            tenant has one of its own under
                            /t/<tenant>/_replication. Refuses --sync off.
                            Also read from FENNEC_REPLICATION_TOKEN. Past
                            loopback 32 bytes at least
      --replica-of <url>    follow the primary at http://host:port, or
                            https://host:port over TLS (--tls-ca), and take
                            no write of its own (403). With --dir it
                            follows that node's tenant of the same name, and
                            a failover promotes them one at a time
                            (POST /_admin/tenants/<t>/promote)
      --promote             open a replica's file to take writes: its history
                            forks here. A replica's file opens only with
                            --replica-of or this
      --replica-compare <secs>  a replica compares its digest with its
                            primary's at one change this often, and says a
                            difference in an error line; 0 turns it off.
                            default: 3600
      --replication-buffer <MiB>  writes kept for replicas that fall behind
                            default: 64. One further behind is sent an image
      --cdc                 keep the writes on disk for GET /_changes (change
                            data capture), as many as --replication-buffer
                            holds, with no replicas. With --replication-token
                            it is on already
      --archive-to <dir>    archive this file's writes into <dir> as
                            `fennec archive` does -- images and the writes
                            after them, with when each was made, for
                            `fennec restore` to any moment -- from the stream
                            a replica gets, over a loopback pair: no token,
                            no listener, no second process. Best on another
                            disk. A write is answered whatever the archive
                            does; at a shutdown the archive takes the last
                            synced writes and syncs. Needs --file, refuses
                            --sync off
      --archive-to s3://<bucket>[/<prefix>]  make the bucket this file's
                            home: its writes put there as segments, one
                            server at a time holding the line by a lease it
                            renews in the bucket. Past its lease the server
                            answers no write and no unmarked read (503); a
                            read sent with Fennec-Read: replica is answered.
                            A new server restores the line, then asks the
                            holder to hand over; a stop hands it over. Keys
                            from AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY,
                            AWS_SESSION_TOKEN; region from AWS_REGION
      --restore-from s3://<bucket>[/<prefix>]  restore the file from the
                            line there when it is missing; with --archive-to
                            the same line, before asking its holder
      --s3-endpoint <url>   an S3-compatible store's address (R2, MinIO,
                            SeaweedFS), path-style; plain http:// only as
                            written. Also AWS_ENDPOINT_URL_S3,
                            AWS_ENDPOINT_URL, which an empty one leaves it
                            to  default: AWS
      --archive-every <dur> how often the writes taken are put while they
                            come (a bucket's)  default: 1s
      --archive-image-every <dur>  the longest between two images of the
                            live database once writes came after the last
                            (90s, 30m, 6h, 7d); one comes sooner once the
                            writes since outweigh it  default: 24h
      --archive-keep <dur>  let go of what no restore within it needs, as
                            `fennec archive --keep`  default: keep all
      --archive-key-file <path>  seal the archive with the key `fennec key`
                            wrote; `fennec restore --key-file` opens it.
                            Also read from FENNEC_KEY_FILE

      --follow <url>        mirror a table of the PostgreSQL server at
                            postgres://user@host/db into --file, and serve it:
                            its copy when there is no whole one, then its
                            changes as they commit, through a logical
                            replication slot. The collection takes no write
                            but the follower's, and fills as the copy lands.
                            TLS is the URL's ?sslmode=, libpq's, and its
                            &sslrootcert= (else ~/.postgresql/root.crt if
                            there): verify-full, the default for a host off
                            this machine, checks the certificate and name,
                            against Mozilla's CAs or the file's; prefer, the
                            default on this machine, and require check
                            nothing (require: unless a CA file is there).
                            Holding a password, the follower signs in by
                            SCRAM alone, bound to TLS where the server
                            offers it (&require_auth=, &channel_binding=,
                            libpq's); a sign-in is held to
                            &connect_timeout=, 30 s. Give the password in
                            PGPASSWORD rather than the URL, which any user
                            of the machine can read in the process list. A
                            follower that cannot go on stops the server
                            (exit 1): the PostgreSQL it follows is trusted
                            that far
      --follow-table <name> the table (required with --follow)
      --follow-into <name>  the collection  default: the table's name
      --follow-slot <name>, --follow-publication <name>
                            made if missing  default: fennec_<collection>
      --follow-index, --follow-vector, --follow-cast, --follow-id,
      --follow-where, --follow-batch
                            as `fennec import`'s --index and the rest: how the
                            rows become documents, the copy's and the
                            changes' alike

      --ping                ask the server at --http for GET /_health and
                            exit: 0 = up, 1 = not. For health checks
  -V, --version             print `fennec-server <version>` on stdout and
                            exit 0, before the database is opened or a port
                            bound

A flag given twice takes its last value, unless it is repeatable -- or one
of those that hold one thing, each refused a second time: --policy, --hooks,
--jwt-keys, --archive-to, --restore-from, --audit, --http-cors,
--studio-connect, --tls-ca, --follow-table and --follow-where. A flag
standing where another's value was left out (--http-token $TOKEN
--http-read-only with TOKEN unset) is refused, never taken for the value.

A token or key set empty in the environment is unset; one given empty as a
flag is refused at the start, as is a variable that is not text, and a token
that begins or ends in white space, which no request can send. A token taken
where --http or --metrics is past loopback is 32 bytes at least, refused at
the start otherwise, since guesses there may come from any number of
addresses: `openssl rand -hex 32` makes one. On loopback any length is taken;
behind a proxy or a router, which reach it from past this machine, give it 32
bytes too: a shorter one is warned of at the first request one sends. A
--hooks secret shorter than 32 bytes is taken, and warned of.

With --tls-cert and --tls-key fennec-server serves HTTPS itself, no proxy
in front needed; without them it speaks plain HTTP, for loopback or a TLS
terminator such as nginx or Caddy. What it dials -- a primary, a collector
-- it dials over TLS where the URL says https://.
";

fn fail(msg: &str) -> ! {
    fennec_http::log!("{msg}");
    exit::now(Code::Refused);
}

/// The flags that hold one thing, each refused a second time saying why
/// (`given::again`): the first given was dropped, and with it a policy's
/// rules, a hook, a key, a CA, an origin, the archive somebody counted on,
/// the line to start from -- of two logs the second, which stayed empty. The
/// later of every other flag is taken: the deploy kit's units put a
/// deployment's own flags after theirs, and `examples/collab` gives a node
/// another `--idempotency-ttl`.
const HOLD_ONE: [(&str, &str); 9] = [
    ("--policy", "one file holds every rule"),
    ("--hooks", "one file holds every hook"),
    ("--jwt-keys", "one file holds every key, in its `keys` list"),
    (
        "--archive-to",
        "a server archives into one place, a directory or a bucket",
    ),
    ("--restore-from", "a server starts from one line"),
    ("--audit", "one file takes the log"),
    ("--http-cors", "it takes one origin, or * for every one"),
    ("--studio-connect", "it takes one origin"),
    given::ONE_CA,
];

/// What a flag was told, refused at the start where it is empty: a JWT
/// flag, the file, an address.
fn told(value: &str, flag: &str) -> String {
    given::filled(flag, value).unwrap_or_else(|e| fail(&e));
    value.to_string()
}

/// Whether `path` is this process's stdin by any name: `/dev/stdin` or
/// `/dev/fd/0` by name or through links, or the same device and inode as
/// descriptor 0 -- a file stdin was redirected from, a pipe on Linux. Both:
/// macOS answers a stat of `/dev/fd/0` over a pipe with the device node's,
/// not the pipe's.
fn is_stdin(path: &str) -> bool {
    let named = |p: &std::path::Path| {
        matches!(
            p.to_str(),
            Some("/dev/stdin" | "/dev/fd/0" | "/proc/self/fd/0")
        )
    };
    named(std::path::Path::new(path))
        || std::fs::canonicalize(path).is_ok_and(|p| named(&p))
        || same_file_as_stdin(path)
}

#[cfg(unix)]
fn same_file_as_stdin(path: &str) -> bool {
    use std::os::fd::AsFd;
    use std::os::unix::fs::MetadataExt;
    let ours = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .map(std::fs::File::from)
        .and_then(|f| f.metadata());
    match (ours, std::fs::metadata(path)) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => false,
    }
}

/// Elsewhere a file has no device and inode to compare: the names alone.
#[cfg(not(unix))]
fn same_file_as_stdin(_: &str) -> bool {
    false
}

const HEALTH: &[u8] = b"GET /_health HTTP/1.1\r\nHost: fennec\r\nConnection: close\r\n\r\n";

/// `GET /_health` over TLS, the certificate not checked: the probe asks its
/// own server, on its own machine, whether it answers, and sends nothing a
/// listener could misuse -- no token, and `{"ok":true}` is all it reads.
#[cfg(feature = "tls")]
fn health_over_tls(addr: &str) -> std::io::Result<String> {
    let s = std::net::TcpStream::connect(addr)?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let mut s = fennec_tls::Client::unverified()
        .dial(s, "localhost")
        .map_err(std::io::Error::from)?;
    s.write_all(HEALTH)?;
    s.flush()?;
    let mut out = Vec::new();
    // Read to the end of the answer: a close with no `close_notify`, which
    // TLS reports as an error, after the answer came is its end all the same.
    match s.read_to_end(&mut out) {
        Err(e) if out.is_empty() => return Err(e),
        _ => {}
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(not(feature = "tls"))]
fn health_over_tls(_: &str) -> std::io::Result<String> {
    Err(std::io::Error::other(
        "the server speaks HTTPS, and this build has no TLS to ask it with",
    ))
}

/// Health check: `GET /_health` on the HTTP listener, which answers with no
/// token and takes no lock -- during a long `compact` a probe that queried
/// would wait too, and a healthy server would look dead.
fn health_check(addr: &str) -> Code {
    // A server listening on every address answers on loopback as well.
    let addr = match addr.rsplit_once(':') {
        Some(("0.0.0.0" | "", port)) => format!("127.0.0.1:{port}"),
        Some(("[::]", port)) => format!("[::1]:{port}"),
        _ => addr.to_string(),
    };
    let asked = (|| -> std::io::Result<String> {
        let mut s = std::net::TcpStream::connect(&addr)?;
        s.set_read_timeout(Some(Duration::from_secs(3)))?;
        s.write_all(HEALTH)?;
        let mut out = String::new();
        s.read_to_string(&mut out)?;
        // A server serving HTTPS alone answers a plain request so: asked
        // again over TLS, with no flag on the probe's command line -- a
        // container's health check names none.
        if out.contains(fennec_http::conn::PLAIN_TO_TLS) {
            return health_over_tls(&addr);
        }
        Ok(out)
    })();
    match asked {
        Ok(out) if out.starts_with("HTTP/1.1 200") => Code::Ok,
        Ok(out) => {
            let line = out.lines().next().unwrap_or("no answer");
            fennec_http::log!("ping failed: {line}");
            Code::Failed
        }
        Err(e) => {
            fennec_http::log!("ping failed: {e}");
            Code::Failed
        }
    }
}

/// Turns tracing on, an endpoint named by flag or environment, and says
/// where the spans go.
fn start_tracing(s: fennec_http::trace::Settings) {
    let (url, sample) = (s.endpoint.url(), s.sample);
    if let Err(e) = fennec_http::trace::install(s) {
        fail(&format!("could not start the tracing thread: {e}"));
    }
    fennec_http::log!("tracing: OTLP/HTTP JSON to {url}, sampling {sample}");
    // The last second's spans go out before the process does.
    durability::before_shutdown(|_| fennec_http::trace::flush(std::time::Duration::from_secs(2)));
}

fn main() {
    // Before any open: each named statement a file holds is read back into
    // its tree, its digest checked.
    fennec_http::install_statement_reader();
    // Said at the start, as a server told no JWT demands says it takes every
    // token: what Windows does with a rename (docs/design/windows.md) -- but
    // by a server, never by `--version`, `--help` or `--ping`, whose output
    // is theirs (`say_windows_renames`, below the code a Unix build compiles,
    // so no line of that code moves).
    #[cfg(windows)]
    say_windows_renames();
    let mut sync = SyncPolicy::Interval(Duration::from_millis(250));
    let mut sync_given = false;
    let mut checkpoint = true;
    let mut stdin_close = false;
    let mut file: Option<String> = None;
    let mut dir: Option<String> = None;
    let mut mmap = true;
    let mut lease = false;
    // `--warm`: None until given; a file is warmed whole unless told off,
    // a node's tenants only when told.
    let mut warm: Option<Option<fennec_http::warm::Warm>> = None;
    let mut idle_close = Duration::from_secs(300);
    let mut ping = false;
    let mut replication_token: Option<String> = None;
    let mut replica_of: Option<String> = None;
    let mut compare_every = compare::DEFAULT_EVERY;
    let mut promote = false;
    let mut cdc = false;
    let mut replication_buffer = replication::DEFAULT_BUFFER;
    let mut jwt_secret: Option<String> = None;
    let mut jwt_keys: Option<String> = None;
    let mut policy: Option<String> = None;
    let mut hooks_file: Option<String> = None;
    let mut mint: Option<String> = None;
    let mut demands = fennec_http::access::Demands::default();
    let mut follow_url: Option<String> = None;
    let mut follow_table: Option<String> = None;
    let mut follow_into: Option<String> = None;
    let mut follow_slot: Option<String> = None;
    let mut follow_publication: Option<String> = None;
    let mut follow_opts = fennec_import::Options::new("");
    let mut follow_named = false;
    let mut studio = false;
    let mut tls_cert: Option<String> = None;
    let mut tls_key: Option<String> = None;
    let mut studio_connect: Option<String> = None;
    let mut mcp: Option<fennec_http::mcp::Options> = None;
    let mut tracing = fennec_http::trace::Options::default();
    // `--user`, and the files the flags name that are read or made before
    // the server runs: each opened once root is dropped (below the
    // arguments), never as they are read.
    let mut user_flag: Option<String> = None;
    let mut audit_path: Option<String> = None;
    let mut jwt_secret_file: Option<String> = None;
    let mut policy_path: Option<String> = None;
    let mut tls_ca: Option<String> = None;
    // `--archive-to` and the flags beside it: its key read once root is
    // dropped, as every file a flag names.
    let mut archive_to: Option<String> = None;
    let mut archive_image_every: Option<Duration> = None;
    let mut archive_keep: Option<Duration> = None;
    let mut archive_key_file: Option<String> = None;
    // The bucket's: `--restore-from`, `--s3-endpoint`, `--archive-every`.
    let mut restore_from: Option<String> = None;
    let mut s3_endpoint: Option<String> = None;
    let mut archive_every: Option<Duration> = None;

    let args = given::arguments().unwrap_or_else(|e| fail(&e));
    let mut metrics: Option<String> = None;
    let mut quota = fennec_http::quota::Quota::default();
    // The quotas the flags set, 0 among them: the rest of streams and held
    // writes are a share of the node's connections (`quota::shared`).
    let mut quota_given: Vec<fennec_http::quota::Kind> = Vec::new();
    let mut http_cfg = fennec_http::Config::default();

    // A file read from stdin under `--exit-on-stdin-close` -- a secret, the
    // policy, the keys -- would be read to its end, which is the server's:
    // refused before it is read, wherever the flag stands among the
    // arguments, since a read of a pipe the parent holds open never returns.
    let watching_stdin = args.iter().any(|a| a == "--exit-on-stdin-close");
    let not_stdin = |flag: &str, path: &str| {
        if watching_stdin && is_stdin(path) {
            fail(&format!(
                "{flag} {path} is stdin, which --exit-on-stdin-close reads for its end: \
                 give it a file of its own"
            ));
        }
    };

    let mut i = 0;
    let own = |word: &str| given::lists(USAGE, word);
    let next = |i: &mut usize, flag: &str| -> String {
        *i += 1;
        given::value(&args, *i, flag, "fennec-server", own).unwrap_or_else(|e| fail(&e))
    };
    // The first flag that holds a JWT to something, for the refusal of one
    // given where no key verifies a JWT: taken and ignored, a server told
    // `--jwt-audience` and no keys looked held to it.
    let mut demanded: Option<String> = None;
    // The first that says which of a node's tenants a token is for, for the
    // refusal of one given to a server that has none.
    let mut tenants_told: Option<&str> = None;
    while i < args.len() {
        let flag = args[i].as_str();
        if let Some(refused) = given::again(&args, i, &HOLD_ONE) {
            fail(&refused);
        }
        if flag.starts_with("--jwt-")
            && !matches!(flag, "--jwt-secret" | "--jwt-keys" | "--jwt-secret-file")
        {
            demanded.get_or_insert_with(|| flag.to_string());
        }
        match args[i].as_str() {
            "--file" | "-f" => {
                let path = told(&next(&mut i, "--file"), "--file");
                let instead = "leave --file out for a database in memory";
                given::on_disk("--file", &path, instead).unwrap_or_else(|e| fail(&e));
                file = Some(path);
            }
            "--http" => http_cfg.addr = told(&next(&mut i, "--http"), "--http"),
            // `--dir "$DATA"` with DATA unset put the tenants' files in the
            // directory the server was started in, off the volume meant.
            "--dir" => match next(&mut i, "--dir") {
                d if d.is_empty() => {
                    fail("--dir is empty: give the directory the tenants' files go in")
                }
                d => dir = Some(d),
            },
            "--admin-token" => http_cfg.admin_token = Some(next(&mut i, "--admin-token")),
            "--idle-close" => {
                let v = next(&mut i, "--idle-close");
                let secs: u64 = v
                    .parse()
                    .unwrap_or_else(|_| fail(&format!("--idle-close expects seconds, got `{v}`")));
                idle_close = Duration::from_secs(secs);
            }
            "--sync" => {
                sync = SyncPolicy::parse(&next(&mut i, "--sync")).unwrap_or_else(|e| fail(&e));
                sync_given = true;
            }
            "--no-checkpoint" => checkpoint = false,
            "--exit-on-stdin-close" => stdin_close = true,
            "--max-connections" => {
                let v = next(&mut i, "--max-connections");
                http_cfg.max_connections = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--max-connections expects a number, got `{v}`"))
                })
            }
            "--idle-timeout" => {
                let v = next(&mut i, "--idle-timeout");
                let secs: u64 = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--idle-timeout expects seconds, got `{v}`"))
                });
                http_cfg.idle_timeout = (secs > 0).then(|| Duration::from_secs(secs));
            }
            "--header-timeout" | "--write-timeout" => {
                let v = next(&mut i, flag);
                let secs: u64 = v
                    .parse()
                    .unwrap_or_else(|_| fail(&format!("{flag} expects seconds, got `{v}`")));
                let bound = (secs > 0).then(|| Duration::from_secs(secs));
                match flag {
                    "--header-timeout" => http_cfg.header_timeout = bound,
                    _ => http_cfg.write_timeout = bound,
                }
            }
            "--max-memory" => {
                let v = next(&mut i, "--max-memory");
                http_cfg.max_memory = given::mib(flag, &v).unwrap_or_else(|e| fail(&e));
            }
            "--metrics" => metrics = Some(told(&next(&mut i, "--metrics"), "--metrics")),
            flag @ ("--tenant-max-bytes"
            | "--tenant-max-rows"
            | "--tenant-max-streams"
            | "--tenant-max-held"
            | "--tenant-max-requests"
            | "--tenant-writes-per-sec"
            | "--tenant-write-bytes-per-sec") => {
                use fennec_http::quota::Kind;
                let (kind, size) = match flag {
                    "--tenant-max-bytes" => (Kind::Bytes, true),
                    "--tenant-max-rows" => (Kind::Rows, false),
                    "--tenant-max-streams" => (Kind::Streams, false),
                    "--tenant-max-held" => (Kind::Held, false),
                    "--tenant-max-requests" => (Kind::Requests, false),
                    "--tenant-writes-per-sec" => (Kind::Writes, false),
                    _ => (Kind::WriteBytes, true),
                };
                let v = next(&mut i, flag);
                let n = match size {
                    true => fennec_http::quota::size(&v),
                    false => v.parse().ok(),
                };
                let n = n.unwrap_or_else(|| {
                    fail(&format!(
                        "{flag} expects {}, got `{v}`",
                        if size {
                            "a size (64M, 2G, bytes)"
                        } else {
                            "a number"
                        }
                    ))
                });
                quota = quota.with(kind, n);
                quota_given.push(kind);
            }
            "--otlp-endpoint" => tracing.endpoint = Some(next(&mut i, "--otlp-endpoint")),
            "--otlp-header" => {
                let kv = next(&mut i, "--otlp-header");
                tracing.header(&kv).unwrap_or_else(|e| fail(&e));
            }
            "--trace-sample" => {
                let v = next(&mut i, "--trace-sample");
                tracing.sample(&v).unwrap_or_else(|e| fail(&e));
            }
            "--audit" => audit_path = Some(next(&mut i, "--audit")),
            "--user" => user_flag = Some(next(&mut i, "--user")),
            "--auth-delay" => {
                let v = next(&mut i, "--auth-delay");
                let ms: u64 = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--auth-delay expects milliseconds, got `{v}`"))
                });
                fennec_http::audit::set_delay(ms);
            }
            "--slow-ms" => {
                let v = next(&mut i, "--slow-ms");
                let ms: u64 = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--slow-ms expects milliseconds, got `{v}`"))
                });
                fennec_http::metrics::set_slow(ms);
            }
            "--http-token" => http_cfg.token = Some(next(&mut i, "--http-token")),
            // The later of the secret and its file is the one taken.
            "--jwt-secret" => {
                jwt_secret = Some(next(&mut i, "--jwt-secret"));
                jwt_secret_file = None;
            }
            "--jwt-keys" => jwt_keys = Some(next(&mut i, "--jwt-keys")),
            "--jwt-require-exp" => {
                demands.require_exp = match next(&mut i, "--jwt-require-exp").as_str() {
                    "on" => true,
                    "off" => false,
                    v => fail(&format!("--jwt-require-exp expects on or off, got `{v}`")),
                }
            }
            // Given empty -- `--jwt-audience "$AUD"` with AUD unset -- each
            // is refused at the start: a server told `""` would take no
            // token, and none told would take every one; a tenant claim
            // named `""` is held by no token, which `--jwt-unbound-tenants`
            // then took for every tenant.
            "--jwt-tenant-claim" => {
                demands.tenant_claim =
                    told(&next(&mut i, "--jwt-tenant-claim"), "--jwt-tenant-claim");
                tenants_told.get_or_insert("--jwt-tenant-claim");
            }
            "--jwt-unbound-tenants" => {
                demands.unbound_tenants = true;
                tenants_told.get_or_insert("--jwt-unbound-tenants");
            }
            "--jwt-issuer" => demands
                .issuers
                .push(told(&next(&mut i, "--jwt-issuer"), "--jwt-issuer")),
            "--jwt-audience" => demands
                .audiences
                .push(told(&next(&mut i, "--jwt-audience"), "--jwt-audience")),
            "--jwt-client" => demands
                .clients
                .push(told(&next(&mut i, "--jwt-client"), "--jwt-client")),
            "--jwt-role-claim" => {
                demands.role_claim = told(&next(&mut i, "--jwt-role-claim"), "--jwt-role-claim")
            }
            "--jwt-max-age" => {
                let v = next(&mut i, "--jwt-max-age");
                let secs: u64 = v
                    .parse()
                    .unwrap_or_else(|_| fail(&format!("--jwt-max-age expects seconds, got `{v}`")));
                demands.max_age = (secs > 0).then_some(secs);
            }
            "--jwt-secret-file" => {
                jwt_secret_file = Some(next(&mut i, "--jwt-secret-file"));
                jwt_secret = None;
            }
            "--policy" => policy_path = Some(next(&mut i, "--policy")),
            "--hooks" => {
                let path = next(&mut i, "--hooks");
                not_stdin("--hooks", &path);
                hooks_file = Some(path);
            }
            "--mint-token" => mint = Some(next(&mut i, "--mint-token")),
            "--http-cors" => http_cfg.cors = Some(next(&mut i, "--http-cors")),
            "--http-read-only" => http_cfg.read_only = true,
            "--idempotency-ttl" => {
                let v = next(&mut i, "--idempotency-ttl");
                // 0 turns nothing off: every key was still taken, and each
                // sending of its write wrote again, as past the range, whose
                // milliseconds wrapped.
                http_cfg.idempotency_ttl = given::seconds(flag, &v).unwrap_or_else(|e| {
                    let none = match v.parse::<u64>() {
                        Ok(0) => ": a key kept for no time makes no write once",
                        _ => "",
                    };
                    fail(&format!("{e}{none}"))
                });
            }
            flag @ ("--call-max-rows" | "--call-rate") => {
                let v = next(&mut i, flag);
                let n = v.parse::<u64>().ok();
                let n = n.filter(|n| *n > 0 || flag == "--call-rate");
                let Some(n) = n else {
                    fail(&format!("{flag} expects a number, got `{v}`"));
                };
                match flag {
                    "--call-max-rows" => http_cfg.call_max_rows = n as usize,
                    _ => http_cfg.call_rate = n.min(u32::MAX as u64) as u32,
                }
            }
            "--request-max-rows" => {
                let v = next(&mut i, "--request-max-rows");
                http_cfg.request_max_rows = v.parse::<usize>().unwrap_or_else(|_| {
                    fail(&format!(
                        "--request-max-rows expects rows, 0 to {} (0 = no bound), got `{v}`",
                        usize::MAX
                    ))
                });
            }
            "--request-rate" => {
                let v = next(&mut i, "--request-rate");
                http_cfg.request_rate = v.parse::<u32>().unwrap_or_else(|_| {
                    fail(&format!(
                        "--request-rate expects requests a second, 0 to {} (0 = no bound), got `{v}`",
                        u32::MAX
                    ))
                });
            }
            "--http-max-answer-bytes" => {
                let v = next(&mut i, "--http-max-answer-bytes");
                let Some(n) = fennec_http::quota::size(&v) else {
                    fail(&format!(
                        "--http-max-answer-bytes expects a size, got `{v}`"
                    ));
                };
                http_cfg.max_answer_bytes = match n {
                    0 => usize::MAX,
                    n => usize::try_from(n).unwrap_or(usize::MAX),
                };
            }
            "--http-max-streams" => {
                let v = next(&mut i, "--http-max-streams");
                http_cfg.max_streams = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--http-max-streams expects a number, got `{v}`"))
                })
            }
            "--http-keepalive" => {
                let v = next(&mut i, "--http-keepalive");
                let secs: u64 = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--http-keepalive expects seconds, got `{v}`"))
                });
                if secs == 0 {
                    fail("--http-keepalive cannot be zero");
                }
                http_cfg.stream_keepalive = Duration::from_secs(secs);
            }
            "--http-gzip" => {
                let v = next(&mut i, "--http-gzip");
                http_cfg.gzip = match v.as_str() {
                    "off" => None,
                    _ => match v.parse::<usize>() {
                        Ok(n) if n > 0 => Some(n),
                        _ => fail(&format!(
                            "--http-gzip expects a size in bytes above 0, or off, got `{v}`"
                        )),
                    },
                };
            }
            "--http-gzip-local" => http_cfg.gzip_local = true,
            "--changes" => {
                let v = next(&mut i, "--changes");
                http_cfg.change_capacity = v
                    .parse()
                    .unwrap_or_else(|_| fail(&format!("--changes expects a number, got `{v}`")))
            }
            "--replication-token" => replication_token = Some(next(&mut i, "--replication-token")),
            "--replica-compare" => {
                let v = next(&mut i, "--replica-compare");
                let secs: u64 = v.parse().unwrap_or_else(|_| {
                    fail(&format!("--replica-compare expects seconds, got `{v}`"))
                });
                compare_every = Duration::from_secs(secs);
            }
            "--replica-of" => {
                let url = next(&mut i, "--replica-of");
                if let Err(e) = fennec_http::replication::Upstream::check_node(&url) {
                    fail(&e);
                }
                replica_of = Some(url)
            }
            "--promote" => promote = true,
            "--cdc" => cdc = true,
            "--archive-to" => archive_to = Some(next(&mut i, "--archive-to")),
            "--restore-from" => restore_from = Some(next(&mut i, "--restore-from")),
            "--s3-endpoint" => s3_endpoint = Some(next(&mut i, "--s3-endpoint")),
            flag @ ("--archive-image-every" | "--archive-keep" | "--archive-every") => {
                let v = next(&mut i, flag);
                let d = given::duration(flag, "24h or 7d", &v).unwrap_or_else(|e| fail(&e));
                match flag {
                    "--archive-image-every" => archive_image_every = Some(d),
                    "--archive-every" => archive_every = Some(d),
                    _ => archive_keep = Some(d),
                }
            }
            "--archive-key-file" => archive_key_file = Some(next(&mut i, "--archive-key-file")),
            "--replication-buffer" => {
                let v = next(&mut i, "--replication-buffer");
                replication_buffer = given::mib(flag, &v).unwrap_or_else(|e| fail(&e));
            }
            "--ping" => ping = true,
            "--no-mmap" => mmap = false,
            "--auto-compact" => {
                let v = next(&mut i, "--auto-compact");
                let policy = match v.as_str() {
                    "off" => None,
                    r => Some(
                        r.parse::<f64>()
                            .map_err(|_| Error::Query(String::new()))
                            .and_then(fennec_core::engine::CompactPolicy::at)
                            .unwrap_or_else(|_| {
                                fail(&format!(
                                    "--auto-compact expects a share of the file between 0 and 1, or off; got `{v}`"
                                ))
                            }),
                    ),
                };
                fennec_http::link::auto_compact(policy);
            }
            "--lease" => lease = true,
            "--warm" => {
                let v = next(&mut i, "--warm");
                warm = Some(match v.as_str() {
                    "off" => None,
                    v => Some(fennec_http::warm::Warm::parse(v).unwrap_or_else(|e| fail(&e))),
                });
            }
            "--insecure" => http_cfg.insecure = true,
            "--tls-cert" => tls_cert = Some(next(&mut i, "--tls-cert")),
            "--tls-key" => tls_key = Some(next(&mut i, "--tls-key")),
            "--tls-ca" => tls_ca = Some(next(&mut i, "--tls-ca")),
            "--studio" => studio = true,
            "--mcp" => {
                mcp.get_or_insert_with(Default::default);
            }
            "--mcp-write" => mcp.get_or_insert_with(Default::default).write = true,
            "--mcp-memory" => {
                let c = next(&mut i, "--mcp-memory");
                fennec_http::mcp::memory_named(flag, &c).unwrap_or_else(|e| fail(&e));
                mcp.get_or_insert_with(Default::default).memory = Some(c);
            }
            "--mcp-max-rows" => {
                let v = next(&mut i, "--mcp-max-rows");
                let rows = fennec_http::mcp::rows(flag, &v).unwrap_or_else(|e| fail(&e));
                mcp.get_or_insert_with(Default::default).max_rows = rows;
            }
            flag @ ("--mcp-max-bytes" | "--mcp-calls-per-sec") => {
                let v = next(&mut i, flag);
                let n = match flag {
                    "--mcp-max-bytes" => fennec_http::quota::size(&v).filter(|n| *n > 0),
                    _ => v.parse::<u64>().ok(),
                };
                let Some(n) = n else {
                    fail(&format!("{flag} expects a number, got `{v}`"));
                };
                let o = mcp.get_or_insert_with(Default::default);
                match flag {
                    "--mcp-max-bytes" => o.max_bytes = n as usize,
                    _ => o.calls_per_sec = n.min(u32::MAX as u64) as u32,
                }
            }
            "--studio-connect" => studio_connect = Some(next(&mut i, "--studio-connect")),
            "--follow" => follow_url = Some(next(&mut i, "--follow")),
            // The last of two was mirrored, and the first said nowhere.
            "--follow-table" if follow_table.is_some() => {
                fail("--follow-table a second time: a server mirrors one table")
            }
            "--follow-table" => follow_table = Some(next(&mut i, "--follow-table")),
            "--follow-into" => follow_into = Some(next(&mut i, "--follow-into")),
            "--follow-slot" => follow_slot = Some(next(&mut i, "--follow-slot")),
            "--follow-publication" => {
                follow_publication = Some(next(&mut i, "--follow-publication"))
            }
            flag if flag.starts_with("--follow-") => {
                let v = next(&mut i, flag);
                let as_import = format!("--{}", &flag["--follow-".len()..]);
                match fennec_import::args::option(&mut follow_opts, &as_import, &v) {
                    Some(Ok(())) => follow_named = true,
                    Some(Err(e)) => fail(&fennec_import::args::follow_flags(&e)),
                    None => fail(&format!("unknown option: {flag}\n\n{USAGE}")),
                }
            }
            "--help" | "-h" => {
                fennec_http::log!("fennec-server {}\n\n{USAGE}", fennec_core::VERSION);
                return;
            }
            // Read where `--help` is, a flag wherever one stands (never a
            // flag's value), and on stdout, where a package's check and a
            // script read it: the file is opened and the port bound only
            // once every argument has been read.
            "--version" | "-V" => {
                println!("fennec-server {}{BUILD}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => fail(&format!("unknown option: {other}\n\n{USAGE}")),
        }
        i += 1;
    }

    // Started as root with `--user` or `FENNEC_USER` -- the image sets the
    // variable, and starts as root to hand a volume its platform made
    // root's over -- the server becomes that user here, straight after the
    // arguments (fennec_server::user). Before any file is opened -- the
    // audit log, a secret, the policy, `<file>.lock` -- so every file the
    // server makes is the user's, and every one it reads is read as the
    // user will read it again (a keys file it watches); before any thread,
    // so none keeps root. `--ping`, the image's health check, and
    // `--mint-token` drop root too, handing nothing over: run as root in
    // the container, they make nothing root's. `--help` and `--version`
    // ended above, having opened nothing.
    #[cfg(unix)]
    {
        use fennec_server::user;
        let (euid, now) = user::current();
        // Root's alone, as `wanted` takes it: another's is passed over unread.
        let env = match euid {
            0 => given::variable("FENNEC_USER").unwrap_or_else(|e| fail(&e)),
            _ => None,
        };
        match user::wanted(user_flag.as_deref(), env.as_deref(), euid, now) {
            Err(e) => fail(&e),
            Ok(None) => {}
            Ok(Some((who, _))) if ping || mint.is_some() => {
                user::become_user(who).unwrap_or_else(|e| fail(&e))
            }
            Ok(Some((who, from))) => {
                let audit = audit_path.as_deref().map(std::path::Path::new);
                let writes = match (&file, &dir) {
                    (Some(f), _) => user::Writes::file(std::path::Path::new(f), audit),
                    (None, Some(d)) => user::Writes::node(std::path::Path::new(d), audit),
                    (None, None) => None,
                };
                user::start_as(who, from, writes.as_ref()).unwrap_or_else(|e| fail(&e));
            }
        }
    }
    #[cfg(not(unix))]
    if user_flag.is_some() {
        fail("--user is a Unix server's: a Windows service runs as the account it is given");
    }

    // Before any check of how a server would be configured: a probe runs in
    // the server's container and inherits its environment, so behind the
    // checks a `FENNEC_JWT_SECRET` with no `--policy` on the probe's command
    // line failed it (2), and the container never turned healthy.
    if ping {
        exit::now(health_check(&http_cfg.addr));
    }

    // The variables, each read where no flag was given for it, and only
    // here: a probe, `--help` and `--version` inherit a server's environment
    // and use none of it. One that is not text is refused, never taken for
    // one not set: a FENNEC_HTTP_TOKEN of raw bytes (`openssl rand 32`,
    // without -hex) served every request, asking for no token.
    {
        let token = |name: &str| given::token(name).unwrap_or_else(|e| fail(&e));
        http_cfg.token = (http_cfg.token.take()).or_else(|| token("FENNEC_HTTP_TOKEN"));
        http_cfg.admin_token =
            (http_cfg.admin_token.take()).or_else(|| token("FENNEC_ADMIN_TOKEN"));
        replication_token = replication_token.or_else(|| token("FENNEC_REPLICATION_TOKEN"));
        if jwt_secret_file.is_none() {
            jwt_secret = jwt_secret
                .or_else(|| given::secret("FENNEC_JWT_SECRET").unwrap_or_else(|e| fail(&e)));
        }
        jwt_keys = jwt_keys.or_else(|| {
            let path = given::variable("FENNEC_JWT_KEYS").unwrap_or_else(|e| fail(&e));
            path.filter(|p| !p.is_empty())
        });
    }

    // A token given empty as a flag -- `--http-token "$TOKEN"` with TOKEN
    // unset -- is refused, not taken: each check reads a request carrying
    // no `Authorization` as the empty token, so an empty admin token let
    // anyone into /_admin/ (create, delete, every tenant's image), and an
    // empty data token passed the check that keeps a server off a public
    // address and then answered nothing. The environment's are unset when
    // empty (`given::secret`), so only a flag reaches here empty.
    // Nor is one no request can carry (`given::carried`), which a variable's
    // was held to as it was read: the server answered every request 401. A
    // name `--follow` takes is held to being one here too, before the file
    // it is mirrored into is made.
    for (flag, value, carried) in [
        ("--http-token", http_cfg.token.as_deref(), true),
        ("--admin-token", http_cfg.admin_token.as_deref(), true),
        ("--replication-token", replication_token.as_deref(), true),
        ("--jwt-secret", jwt_secret.as_deref(), false),
        ("--jwt-keys", jwt_keys.as_deref(), false),
        ("--follow-table", follow_table.as_deref(), false),
        ("--follow-into", follow_into.as_deref(), false),
        ("--follow-slot", follow_slot.as_deref(), false),
        ("--follow-publication", follow_publication.as_deref(), false),
    ] {
        let Some(value) = value else { continue };
        given::filled(flag, value).unwrap_or_else(|e| fail(&e));
        if carried {
            given::carried(flag, value).unwrap_or_else(|e| fail(&e));
        }
    }

    let keyed = jwt_secret.is_some() || jwt_secret_file.is_some() || jwt_keys.is_some();
    if let (false, Some(flag)) = (keyed, &demanded) {
        fail(&format!(
            "{flag} holds JSON Web Tokens to something, and no --jwt-secret or --jwt-keys \
             verifies one: give the keys, or leave the flag out"
        ));
    }
    // A server's alone: `--mint-token` serves nothing, and mints whatever
    // else the line says.
    if mint.is_none() && dir.is_none() {
        // Taken by a file's server, whose one database is no tenant's, the
        // claim was asked of no token, and the server looked held to it.
        if let Some(flag) = tenants_told {
            fail(&format!(
                "{flag} says which of a node's tenants a token is for, and one file has none: \
                 give --dir, or leave the flag out"
            ));
        }
        // Over a database in memory it promised what nothing keeps: `docker
        // run <image> --http 0.0.0.0:8080 --sync always`, whose arguments
        // stand in place of the image's, left out the `--file` among them.
        if sync_given && sync != SyncPolicy::Off && file.is_none() {
            fail(
                "--sync puts writes on disk, and with neither --file nor --dir the database is \
                 in memory, gone at the stop: give one of them",
            );
        }
    }

    // The files the flags name, read as the user the server runs as: the
    // CAs before any dial. The one a start makes, the audit log, waits for
    // the whole line to be taken, below.
    if let Some(pem) = &tls_ca {
        fennec_http::dial::trust_ca(pem).unwrap_or_else(|e| fail(&e));
    }
    if let Some(path) = &jwt_secret_file {
        not_stdin("--jwt-secret-file", path);
        let secret = std::fs::read_to_string(path)
            .unwrap_or_else(|e| fail(&format!("could not read {path}: {e}")));
        // Taken with an editor's mark before it, the secret verified no
        // token its issuer signs, each 401 for its signature.
        given::unmarked(secret.as_bytes())
            .unwrap_or_else(|why| fail(&format!("--jwt-secret-file {path} {why}")));
        let secret = secret.trim_end_matches(['\n', '\r']);
        if secret.is_empty() {
            fail(&format!("--jwt-secret-file {path} is empty"));
        }
        jwt_secret = Some(secret.to_string());
    }
    if let Some(path) = &policy_path {
        not_stdin("--policy", path);
        match std::fs::read_to_string(path) {
            Ok(s) => policy = Some(s),
            Err(e) => fail(&format!("could not read {path}: {e}")),
        }
    }

    // Both or neither, each read and the key the certificate's, refused
    // (2) before anything is opened: a server told to speak HTTPS never
    // falls back to plain HTTP.
    http_cfg.tls = fennec_http::conn::from_flags(tls_cert.as_deref(), tls_key.as_deref())
        .unwrap_or_else(|e| fail(&e));

    // The keys are read once the arguments are, and again as the file
    // changes.
    if let Some(path) = &jwt_keys {
        not_stdin("--jwt-keys", path);
    }
    let access = |policy: &str| {
        match (&jwt_secret, &jwt_keys) {
            (Some(_), Some(_)) => {
                fail("--jwt-secret or --jwt-keys: the keys file holds the secret too")
            }
            (Some(secret), None) => fennec_http::access::Access::new(secret.as_bytes(), policy),
            (None, Some(path)) => {
                fennec_http::access::Access::from_jwks(std::path::Path::new(path), policy)
            }
            (None, None) => unreachable!(),
        }
        .map(|a| a.demanding(demands.clone()))
    };
    // An identity provider's keys sign every token it issues, for every app
    // it serves -- Firebase's one set for every project there is -- so keys
    // with no issuer named take a token anyone's project minted, its
    // claims and all. Said, not refused: keys of the app's own sign for it
    // alone.
    if jwt_keys.is_some() && demands.issuers.is_empty() {
        fennec_http::log!(
            "warning: --jwt-keys without --jwt-issuer takes every token the keys sign, whoever \
             it was issued for: an identity provider's keys sign for every app it serves \
             (Firebase's for every project). Give --jwt-issuer and --jwt-audience"
        );
    }
    if let Some(claims) = mint {
        if !keyed {
            fail("--mint-token signs with --jwt-secret or --jwt-keys");
        }
        let access = access("").unwrap_or_else(|e| fail(&e));
        println!("{}", access.mint(&claims).unwrap_or_else(|e| fail(&e)));
        return;
    }
    match (keyed, policy) {
        (true, Some(policy)) => {
            let access = access(&policy).unwrap_or_else(|e| fail(&e));
            http_cfg.access = Some(Arc::new(access));
        }
        (true, None) => {
            fail("--jwt-secret and --jwt-keys need --policy: without rules a token reads nothing")
        }
        (false, Some(_)) => fail(
            "--policy needs --jwt-secret or --jwt-keys: the rules are for the tokens they verify",
        ),
        (false, None) => {}
    }

    match (studio, studio_connect.as_deref()) {
        (true, connect) => {
            let s = fennec_http::studio::Studio::new(fennec_http::studio::ASSETS, connect)
                .unwrap_or_else(|e| fail(&e));
            http_cfg.studio = Some(Arc::new(s));
        }
        (false, Some(_)) => fail("--studio-connect is for the studio: add --studio"),
        (false, None) => {}
    }

    if let Some(o) = mcp {
        if o.write && http_cfg.read_only {
            fail("--mcp-write and --http-read-only: the server takes no writes, over MCP or not");
        }
        fennec_http::mcp::serving();
        http_cfg.mcp = Some(Arc::new(o));
    }

    // Read with the line, refused with it; its thread is started past it.
    let tracing = tracing
        .settings("fennec-server")
        .unwrap_or_else(|e| fail(&e));

    let replicating = replication_token.as_deref().is_some_and(|t| !t.is_empty());
    if replica_of.is_some() && !replicating {
        fail("--replica-of needs --replication-token: the primary asks for it");
    }
    if replica_of.is_some() && promote {
        fail("--replica-of follows a primary and --promote stops following: pick one");
    }
    if (replicating || promote) && file.is_none() && dir.is_none() {
        fail("replication works on a file or a directory of them: give --file or --dir");
    }
    if replicating && sync == SyncPolicy::Off {
        fail(
            "--sync off puts nothing on disk before shutdown, and a replica is sent only \
             what is on the primary's disk: use --sync always or --sync <ms>",
        );
    }
    if cdc && file.is_none() {
        fail("--cdc keeps a file's writes: give --file (a --dir node's tenants have theirs with --replication-token)");
    }
    if cdc && sync == SyncPolicy::Off {
        fail("--sync off puts nothing on disk before shutdown, and /_changes hands over only what is on disk: use --sync always or --sync <ms>");
    }
    if lease && dir.is_none() {
        fail("--lease is a tenant node's, whose router grants it: give --dir");
    }
    // `--archive-to`: one file's own stream into a directory, refused with
    // the flags before anything is opened or made.
    let in_bucket = archive_to
        .as_deref()
        .is_some_and(|to| to.starts_with("s3://"));
    match &archive_to {
        None => {
            let beside = [
                ("--archive-image-every", archive_image_every.is_some()),
                ("--archive-keep", archive_keep.is_some()),
                (
                    "--archive-key-file",
                    archive_key_file.is_some() && restore_from.is_none(),
                ),
                ("--archive-every", archive_every.is_some()),
            ];
            if let Some((flag, _)) = beside.iter().find(|(_, given)| *given) {
                fail(&format!("{flag} belongs to --archive-to"));
            }
        }
        Some(to) if to.is_empty() => fail("--archive-to is empty: give the archive's directory"),
        Some(_) if dir.is_some() => fail(
            "--archive-to archives one file's stream: a --dir node's tenants are archived by \
             `fennec archive --tenants <node> <root-dir>`",
        ),
        Some(_) if file.is_none() => fail("--archive-to archives a file's writes: give --file"),
        Some(_) if sync == SyncPolicy::Off => fail(
            "--sync off puts nothing on disk before shutdown, and an archive is sent only what \
             is on disk: use --sync always or --sync <ms>",
        ),
        Some(_) if in_bucket && replica_of.is_some() => fail(
            "--archive-to s3:// makes the bucket the file's home, and a replica's is its primary: \
             archive the primary",
        ),
        Some(_) if !in_bucket && archive_every.is_some() => {
            fail("--archive-every is a bucket's: a directory archive syncs every 250 ms")
        }
        Some(_) => {}
    }
    // `--restore-from` and `--s3-endpoint`, each address held to its form
    // before anything is opened.
    if let Some(from) = &restore_from {
        if file.is_none() {
            fail("--restore-from restores a file: give --file");
        }
        if replica_of.is_some() {
            fail("--restore-from restores a file of its own; a replica's comes from its primary");
        }
        if !from.starts_with("s3://") {
            fail("--restore-from takes a bucket's line: s3://<bucket>[/<prefix>]");
        }
    }
    if s3_endpoint.is_some() && !in_bucket && restore_from.is_none() {
        fail("--s3-endpoint names the store of --archive-to s3:// or --restore-from");
    }
    for url in [
        archive_to.as_deref().filter(|_| in_bucket),
        restore_from.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        if let Err(e) = fennec_bucket::Address::parse(url) {
            fail(&e);
        }
    }
    // Its key, read as the user the server runs as: `--archive-key-file`,
    // or `FENNEC_KEY_FILE` as `fennec archive` reads it. An empty one is
    // refused, never taken for none, which writes the archive in the clear.
    let archive_key = archive_to.as_ref().or(restore_from.as_ref()).and_then(|_| {
        let path = archive_key_file
            .clone()
            .or_else(|| given::variable("FENNEC_KEY_FILE").unwrap_or_else(|e| fail(&e)))?;
        if path.is_empty() {
            fail(
                "the key file is empty (--archive-key-file or FENNEC_KEY_FILE): name the key, \
                 or leave both out for an archive in the clear",
            );
        }
        not_stdin("--archive-key-file", &path);
        let key = fennec_archive::seal::Key::from_file(std::path::Path::new(&path));
        Some(key.unwrap_or_else(|e| fail(&format!("--archive-key-file {path}: {e}"))))
    });
    let image_every = archive_image_every.unwrap_or(fennec_server::archive_self::IMAGE_EVERY);
    let (archive_to, bucket_to) = match archive_to {
        Some(to) if in_bucket => (None, Some(to)),
        dir => (dir, None),
    };
    let bucket = (bucket_to.is_some() || restore_from.is_some()).then(|| {
        fennec_server::bucket_home::BucketTo {
            to: bucket_to,
            from: restore_from,
            endpoint: s3_endpoint,
            key: archive_key.clone(),
            every: archive_every.unwrap_or(fennec_server::bucket_home::ARCHIVE_EVERY),
            image_every,
            keep: archive_keep,
        }
    });
    if let (Some(b), Some(path)) = (&bucket, &file) {
        b.check(std::path::Path::new(path))
            .unwrap_or_else(|refused| fail(&refused.0));
    }
    if let Some(to) = &archive_to {
        let to = std::path::Path::new(to);
        if let Some(at) = fennec_server::archive_self::in_the_way(to) {
            fail(&format!(
                "--archive-to {}: {} is there, and is no directory",
                to.display(),
                at.display()
            ));
        }
    }
    let archive = archive_to.map(|to| fennec_server::archive_self::ArchiveTo {
        dir: to.into(),
        key: archive_key,
        image_every,
        keep: archive_keep,
    });
    // A terminal ends only at Ctrl-D, and a server reading one from the
    // background is stopped whole by SIGTTIN, `<file>.lock` held: the stuck
    // server the flag is there to prevent.
    if stdin_close && std::io::stdin().is_terminal() {
        fail(
            "--exit-on-stdin-close watches a pipe its parent holds, and stdin is a terminal: \
             in a terminal, Ctrl-C stops the server as cleanly",
        );
    }
    if !quota.is_none() && dir.is_none() {
        fail("the --tenant-* quotas hold a node's tenants: give --dir");
    }
    // The hooks and their secrets, read once, each refusal naming its line
    // and never a secret: a file's server's alone, since a 2xx means the
    // event is on disk, and a node's tenants keep theirs beside their files,
    // set through its admin routes (`fennec_http::tenant_hooks`).
    if let Some(path) = &hooks_file {
        if dir.is_some() {
            fail(
                "--hooks takes a file's events: a node's tenants keep their own beside their \
                 files, set with PUT /_admin/tenants/<tenant>/hooks/<name> (give --file, not \
                 --dir)",
            );
        }
        if file.is_none() {
            fail("--hooks answers an event once it is on disk: give --file");
        }
        let text = std::fs::read_to_string(path)
            .unwrap_or_else(|e| fail(&format!("could not read {path}: {e}")));
        let secret = |f: &str| {
            not_stdin("a hooks file's secret", f);
            std::fs::read(f)
        };
        let hooks = fennec_http::hooks::Hooks::read(&text, secret, http_cfg.max_body)
            .unwrap_or_else(|e| fail(&format!("{path}: {e}")));
        http_cfg.hooks = Some(Arc::new(hooks));
    }

    // `--follow`: the follower writes the file this server serves, the one
    // writer of the collection it mirrors.
    let mirror = match follow_url {
        None => {
            let named = follow_table.is_some()
                || follow_into.is_some()
                || follow_slot.is_some()
                || follow_publication.is_some()
                || follow_named;
            if named {
                fail("the --follow-* options belong to --follow <postgres://...>");
            }
            None
        }
        Some(url) => {
            if dir.is_some() {
                fail("--follow mirrors a table into one file: give --file, not --dir");
            }
            if file.is_none() {
                fail(
                    "--follow mirrors a table into a file, and confirms to PostgreSQL only \
                     what is on its disk: give --file",
                );
            }
            if replica_of.is_some() {
                fail("--follow writes the file, and a replica's writes come from its primary: pick one");
            }
            let url = fennec_import::pg::Url::parse(&url).unwrap_or_else(|e| fail(&e.to_string()));
            let table =
                follow_table.unwrap_or_else(|| fail("--follow needs --follow-table <name>"));
            follow_opts.into = follow_into.unwrap_or_else(|| table.clone());
            let named = fennec_import::follow::Follow::named_after(&follow_opts.into);
            let follow = fennec_import::follow::Follow {
                slot: follow_slot.unwrap_or(named.slot),
                publication: follow_publication.unwrap_or(named.publication),
            };
            Some(fennec_server::mirror::Mirror {
                url,
                table,
                opts: follow_opts,
                follow,
            })
        }
    };

    // `--sync always` must hold for every write, and so must `--max-memory`;
    // both are the HTTP endpoint's to apply, as it takes every write.
    http_cfg.sync_on_write = sync == SyncPolicy::Always;

    // An endpoint on an open network without a token is a question of the
    // flags alone, refused with them (2) before anything is opened; so is a
    // token taken there shorter than `fennec_http::TOKEN_MIN`, from the flag
    // or its variable (`fennec_http::short_token`). The data and admin tokens
    // are taken on --metrics' listener too, the replication token on the
    // HTTP one alone. Each listener's name is looked up once, here: judged
    // of the addresses the lookup answered and bound on them below, never
    // on a second lookup, and a name not looked up is judged past loopback.
    let http_listen = fennec_http::Listen::look_up(&http_cfg.addr);
    let metrics_listen = metrics.as_deref().map(fennec_http::Listen::look_up);
    let listeners: Vec<&fennec_http::Listen> = std::iter::once(&http_listen)
        .chain(metrics_listen.as_ref())
        .collect();
    let tokens = [
        (
            "--http-token (FENNEC_HTTP_TOKEN)",
            http_cfg.token.as_deref(),
            &listeners[..],
        ),
        (
            "--admin-token (FENNEC_ADMIN_TOKEN)",
            http_cfg.admin_token.as_deref(),
            &listeners[..],
        ),
        (
            "--replication-token (FENNEC_REPLICATION_TOKEN)",
            replication_token.as_deref(),
            &listeners[..1],
        ),
    ];
    for (flag, token, on) in tokens {
        if let Some(refused) = fennec_http::short_token(flag, token, on) {
            fail(&refused);
        }
    }
    // An address that is none is the line's fault too: left to the bind, it
    // was refused once the file was made and open.
    for (flag, on) in ["--http", "--metrics"].iter().zip(&listeners) {
        if let Some(refused) = on.malformed(flag) {
            fail(&refused);
        }
    }
    // Every one shorter is on loopback alone, which a proxy or a router in
    // front takes past this machine: the first request through one warns
    // of them (`fennec_http::kept_short`), as of a hook's secret on such a
    // listener. Past loopback a hook's short secret is warned of now:
    // refused, a sender's secret would stop a server its operator cannot
    // change without the sender (`docs/design/access.md`, *Short tokens*).
    let mut short: Vec<String> = (tokens.iter())
        .filter(|(_, token, _)| token.is_some_and(|t| fennec_http::too_short(t.len())))
        .map(|(flag, ..)| flag.to_string())
        .collect();
    let short_hooks = (http_cfg.hooks.iter())
        .flat_map(|hooks| hooks.iter().filter(|h| h.short))
        .map(|h| format!("hook `{}`'s secret", h.name));
    if http_listen.past_loopback() {
        for hook in short_hooks {
            fennec_http::log!(
                "warning: {hook} is shorter than {} bytes, and --http is past loopback: a \
                 shorter one can be guessed, from one event signed with it too. Where its \
                 sender lets you choose it, make one with `openssl rand -hex 32`",
                fennec_http::TOKEN_MIN
            );
        }
    } else {
        short.extend(short_hooks);
    }
    fennec_http::kept_short(&short);
    if let Some(refused) = fennec_http::exposed(&http_cfg, false, &http_listen) {
        fail(&format!("could not open the HTTP endpoint: {refused}"));
    }
    let mut metrics_cfg = metrics.map(|addr| fennec_http::Config {
        addr,
        token: http_cfg.token.clone(),
        admin_token: http_cfg.admin_token.clone(),
        insecure: http_cfg.insecure,
        idle_timeout: http_cfg.idle_timeout,
        header_timeout: http_cfg.header_timeout,
        write_timeout: http_cfg.write_timeout,
        // The same certificate: no listener of a server told to speak
        // HTTPS is plain, so a token a scrape sends never goes in the clear.
        tls: http_cfg.tls.clone(),
        ..fennec_http::Config::default()
    });
    if let Some(refused) = (metrics_cfg.as_ref().zip(metrics_listen.as_ref()))
        .and_then(|(c, on)| fennec_http::exposed(c, true, on))
    {
        fail(&format!("could not open the metrics endpoint: {refused}"));
    }
    if dir.is_some() {
        if promote {
            fail(
                "a tenant is promoted one at a time, by the router: \
                 POST /_admin/tenants/<tenant>/promote",
            );
        }
        if file.is_some() {
            fail(
                "--dir and --file are exclusive: one serves a file, the other a directory of them",
            );
        }
        if metrics_cfg.is_some() {
            fail("with --dir the HTTP listener serves /_metrics: --metrics is for a --file server");
        }
    }

    // The line is taken whole, and only now what it has a start make: the
    // audit log, before any request. Opened among the files read, a line
    // refused after it -- a quota without --dir, a variable that is not
    // text -- left a log made. The exporter's thread after it, which a log
    // that cannot be opened starts none of.
    if let Some(path) = &audit_path {
        if let Err(e) = fennec_http::audit::open(std::path::Path::new(path)) {
            fail(&format!("could not open {path}: {e}"));
        }
    }
    if let Some(settings) = tracing {
        start_tracing(settings);
    }

    if let Some(dir) = dir {
        let repl = replication_token.filter(|_| replicating).map(|token| {
            fennec_http::tenants::Replicated {
                token,
                buffer: replication_buffer,
                upstream: replica_of.clone(),
                sync_on_write: sync == SyncPolicy::Always,
            }
        });
        let quota = fennec_http::quota::shared(quota, &quota_given, http_cfg.max_connections);
        serve_dir(
            &dir,
            http_cfg,
            &http_listen,
            sync,
            checkpoint,
            idle_close,
            mmap,
            lease,
            repl,
            warm.flatten(),
            quota,
            stdin_close,
            compare_every,
        );
    }

    // `<file>.lock` for as long as the process serves the file: a second
    // process over it -- another server, `fennec mcp --file`, an app through
    // the native library, the shell -- corrupts it, and each takes the lock
    // and is refused while another holds it. The system lets it go at the
    // exit. The refusal names the holder where it can be told; its first
    // words stay what the desktop app reads (`it is open already`).
    let _held = file.as_deref().map(|path| {
        fennec_abi::lock::hold(path).unwrap_or_else(|e| {
            let who = match e {
                fennec_abi::lock::Refused::Held => fennec_abi::lock::holder(path)
                    .filter(|h| h.is_known())
                    .map_or(String::new(), |h| format!(" (held by {h})")),
                _ => String::new(),
            };
            fennec_http::log!("could not open {path}: {e}{who}");
            exit::now(Code::Failed);
        })
    });
    // A file whose home is a bucket: restored from it where it is missing,
    // and with `--archive-to s3://` its line claimed, under the lock and
    // before the open -- a server waiting for a live holder does not
    // listen meanwhile (docs/design/durability.md#a-server-whose-home-is-a-bucket).
    let mut home = match (&bucket, &file) {
        (Some(b), Some(path)) => {
            let t = fennec_archive::bucket_line::Timings::SERVER;
            match fennec_server::bucket_home::start(b, std::path::Path::new(path), t) {
                Ok(h) => h,
                Err(fennec_server::bucket_home::Refused(why, code)) => {
                    fennec_http::log!("{why}");
                    exit::now(code);
                }
            }
        }
        _ => None,
    };
    let mut feed = None;
    let mut db = match &file {
        Some(path) => {
            let opened = if replicating || cdc || archive.is_some() || home.is_some() {
                replication::open_serving(path, replication_buffer, mmap).map(|(db, f)| {
                    feed = Some(f);
                    db
                })
            } else {
                fennec_core::fs::open_serving(path, mmap, Box::new(Ok))
            };
            match opened {
                Ok(db) => {
                    fennec_http::log!("opened: {path}");
                    if let Some(c) = db.cut_on_open() {
                        fennec_http::log!(
                            "{path}: cut {} bytes at {} ({} records) off its end, a torn tail: \
                             no whole record after it says a sync covered it",
                            c.bytes,
                            c.at,
                            c.records
                        );
                    }
                    // What the open removed beside the file -- an image a
                    // compact, a checkpoint, a copy or a `.save` was writing
                    // as the process before ended -- or kept for a lock file
                    // beside it, a line each.
                    for s in db.swept_on_open() {
                        fennec_http::log!("{}", s.said(path));
                    }
                    #[cfg(windows)]
                    say_volume(path, mmap);
                    db
                }
                Err(e) => {
                    fennec_http::log!("could not open {path}: {e}");
                    exit::now(Code::Failed);
                }
            }
        }
        None => {
            // Syncing makes no sense for an in-memory database, nor does a
            // checkpoint: there is no file to write to, but the image would
            // still be built in memory.
            sync = SyncPolicy::Off;
            http_cfg.sync_on_write = false;
            checkpoint = false;
            Database::new()
        }
    };
    // Held to the line's end as the claim read it, and the engine's fence
    // installed before anything can write: nothing runs beside the file yet.
    if let (Some(h), Some(path)) = (&home, &file) {
        if let Err(fennec_server::bucket_home::Refused(why, code)) =
            h.check(&mut db, std::path::Path::new(path))
        {
            fennec_http::log!("{why}");
            exit::now(code);
        }
    }

    // Both listeners straight after the open, before anything writes the
    // file or runs beside it: a port that cannot be had stops the start
    // here, having written nothing but what the open itself does (a file
    // made where there was none, a torn tail cut). Taken after the threads
    // started, it stopped a server whose mirror had made its slot and
    // copied 200 000 rows, and whose shutdown rewrote a file of vectors at
    // each try a supervisor's restarts made; taken after the history is
    // settled, a failed `--promote` had forked and synced its file. Not
    // before the open: a connection would wait in the backlog through it,
    // where it is refused at once.
    // Each on the addresses its name was looked up to and judged by, before
    // the open.
    // A generation claimed for a server that cannot listen is ended where
    // the line ends, so the next start claims at once.
    let metrics_listener = metrics_listen.as_ref().map(|on| {
        on.bind().unwrap_or_else(|e| {
            if let Some(h) = &home {
                h.give_up();
            }
            fail(&format!("could not open the metrics endpoint: {e}"))
        })
    });
    let listener = match http_listen.bind() {
        Ok(l) => l,
        Err(e) => {
            fennec_http::log!("could not open the HTTP endpoint: {e}");
            if let Some(h) = &home {
                h.give_up();
            }
            exit::now(Code::Failed);
        }
    };

    if let Some(m) = &mirror {
        if let Err(e) = db.install_plugin(&fennec_server::mirror::GuardPlugin(m.opts.into.clone()))
        {
            fennec_http::log!("could not load the plugin: {e}");
            exit::now(Code::Failed);
        }
    }

    if let Some(path) = &file {
        // A history of its own for a file whose stream an archive follows,
        // as for one replicas do: on the root's, which proves nothing past
        // change 0, every stream after the first began with an image.
        if let Err(e) = replication::settle_history(
            &mut db,
            path,
            ("a replica's file", "writes"),
            replicating || archive.is_some() || home.is_some(),
            replica_of.is_some(),
            promote,
            // Its run: a history of its own where the file did not stop
            // clean, so no change stream resumes past changes a power loss
            // took (`replication::settle_run`).
            true,
        ) {
            fennec_http::log!("{e}");
            exit::now(Code::Failed);
        }
    }

    // A file's server takes its hooks' events (`fennec_http::hooks`), so a
    // webhook consumer may be defined over it: one whose hook the hooks
    // file does not name is logged, not refused (`hooks::log_unheld`).
    if file.is_some() {
        db.allow_hooks();
    }
    let read_only = http_cfg.read_only;
    let shared = Arc::new(RwLock::new(db));
    // From here threads run beside the database -- the graph keeper, the
    // sweeper, the scheduler, a replica's follower, the mirror, the
    // listener -- and every
    // way down is the one shutdown: a thread the start cannot make is logged
    // and stops the server through it (`durability::stop_with`), never past
    // its sync, and with no checkpoint, the server having served nothing
    // (`durability::serving`). Before the HTTP thread announces its
    // listener, too: once the line is out a supervisor may send SIGTERM, and
    // the flag it sets waits for the syncer below.
    durability::install_signal_handlers();
    let started = (|| -> std::result::Result<(), String> {
        // The bucket's generation begun before any thread that may write
        // runs -- the sweeper, the scheduler -- its start record put and the
        // file put as the line's first image where it holds none: until
        // then the engine's fence refuses every write.
        if let Some(h) = home.take() {
            let feed = feed
                .clone()
                .ok_or("--archive-to s3:// opens its file with a feed")?;
            let gate = h
                .run(Arc::clone(&shared), feed)
                .map_err(|e| format!("could not begin the bucket's generation: {e}"))?;
            http_cfg.home = Some(Arc::clone(&gate));
            if let Some(m) = metrics_cfg.as_mut() {
                m.home = Some(gate);
            }
        }
        // What the open left out of the graphs is linked beside the queries:
        // the port opens in the time the documents take to read. The graphs
        // are kept in the file as they change, so a crash leaves only what
        // came after the last of them to link.
        if let Some(path) = &file {
            fennec_http::link::beside(path, &shared);
            fennec_http::link::keep(path, &shared);
        }
        // The rows past their time (`@ttl`) are deleted once a minute, a
        // replica's by its primary.
        fennec_http::sweep::watch(file.as_deref().unwrap_or("the database"), &shared);

        // The follower applies the primary's writes; this server's own feed
        // passes them on to replicas of its own.
        let follower = match &replica_of {
            None => None,
            Some(url) => {
                let f = Follower::new(
                    url,
                    replication_token.clone().unwrap_or_default(),
                    Arc::clone(&shared),
                    feed.clone(),
                    sync == SyncPolicy::Always,
                )?;
                f.start("fennec-replica".into())
                    .map_err(|e| format!("could not start the replica thread: {e}"))?;
                fennec_http::log!("following: {url}");
                compare::start_one(compare_every, &f)
                    .map_err(|e| format!("could not start the comparisons' thread: {e}"))?;
                Some(f)
            }
        };
        let repl = match replication_token.filter(|_| replicating) {
            Some(token) => Some(Replication::new(Some(token), feed.clone(), follower)),
            // The feed for `/_changes` alone: no token, so no replica is fed.
            None if cdc => Some(Replication::new(None, feed.clone(), None)),
            None => None,
        };

        if stdin_close {
            durability::exit_on_stdin_close()
                .map_err(|e| format!("could not start the stdin thread: {e}"))?;
        }

        if let Some(m) = mirror {
            let table = m.table.clone();
            fennec_server::mirror::start(m, Arc::clone(&shared))
                .map_err(|e| format!("could not start the follower: {e}"))?;
            fennec_http::log!("following: {table}");
        }

        // `--archive-to`: the file's own stream archived, from before the
        // listener answers, so the archive holds every write it takes; after
        // the mirror, whose shutdown hook then runs first: a batch it lands
        // as its follower stops is in what the archive's waits for.
        if let Some(to) = archive {
            let shown = to.dir.display().to_string();
            let feed = feed
                .clone()
                .ok_or("--archive-to opens its file with a feed")?;
            fennec_server::archive_self::start(to, Arc::clone(&shared), feed)
                .map_err(|e| format!("could not archive into {shown}: {e}"))?;
            fennec_http::log!("archiving: into {shown}");
        }

        // `--metrics`: /_metrics alone on a listener of its own, readable
        // with the tokens the HTTP endpoint takes.
        if let (Some(mcfg), Some(listener)) = (metrics_cfg, metrics_listener) {
            let server = fennec_http::Server::metrics_only(Arc::clone(&shared), repl.clone(), mcfg);
            std::thread::Builder::new()
                .name("fennec-metrics".into())
                .spawn(move || {
                    if let Err(e) = server.serve_on(listener) {
                        fennec_http::log!("metrics server error: {e}");
                    }
                })
                .map_err(|e| format!("could not start the metrics thread: {e}"))?;
        }

        let mut http_server = fennec_http::Server::new(Arc::clone(&shared), http_cfg);
        // The scheduled statements run by the clock, a replica's by its
        // primary until it is promoted. Here, after both listeners -- a
        // first look may run a missed slot, and a server failing at a port
        // has written none -- once `Server::new` gave the database its
        // `--call-max-rows` and its watcher, and before the endpoint takes
        // a definition. A server taking no writes runs none, and says how
        // many it holds unrun; its file keeps their slots due, to the
        // server that next writes it.
        let what = file.as_deref().unwrap_or("the database");
        if read_only {
            let mut g = shared.write().unwrap_or_else(|e| e.into_inner());
            fennec_http::schedule::unrun(what, "--http-read-only runs none", &mut g);
        } else {
            fennec_http::schedule::watch(
                what,
                &shared,
                sync == SyncPolicy::Always,
                durability::stop_failed,
            )?;
        }

        if let Some(repl) = repl {
            http_server = http_server.with_replication(repl);
        }
        fennec_http::log!(
            "fennec-server {}: {}",
            fennec_core::VERSION,
            match &file {
                Some(path) => format!("{path}  [sync={}]", sync.describe()),
                None => "in memory".to_string(),
            }
        );
        // Before the thread that says it listens: a stop asked for after its
        // line is a supervisor's answer to a server that served.
        let asked = durability::shutdown_requested();
        std::thread::Builder::new()
            .name("fennec-http".into())
            .spawn(move || {
                if let Err(e) = http_server.serve_on(listener) {
                    fennec_http::log!("HTTP server error: {e}");
                    durability::stop_with(Code::Failed);
                }
            })
            .map_err(|e| format!("could not start the HTTP thread: {e}"))?;
        if !asked {
            durability::serving();
        }

        // `--warm`: the derived indexes built beside the first queries,
        // which otherwise build each on its first read. Once the endpoint is
        // up: `Server::new` takes the write lock to attach its watcher, and
        // started before it, a build's read lock held the listener back by
        // the 141 ms a `@text` index of 100 000 products takes.
        if let Some(w) = &warm.unwrap_or_else(|| Some(fennec_http::warm::Warm::default())) {
            fennec_http::warm::start(file.as_deref().unwrap_or("the database"), &shared, w);
        }
        Ok(())
    })();
    // 2, as these exited before they went through the shutdown.
    if let Err(e) = started {
        fennec_http::log!("{e}");
        durability::stop_with(Code::Refused);
    }

    durability::run_syncer(shared, sync, checkpoint);
}

/// `--dir`: the HTTP listener over a directory of tenants, and on this
/// thread what a single file's [`durability::run_syncer`] does but its
/// periodic sync -- idle close, and on the shutdown signal a final sync and
/// checkpoint of every open tenant. Under `--sync <ms>` each tenant is
/// synced on a thread of its own (`Tenants::sync_every`), so that its
/// window is a file's, whatever the others' syncs take.
#[allow(clippy::too_many_arguments)]
fn serve_dir(
    dir: &str,
    http_cfg: fennec_http::Config,
    http_listen: &fennec_http::Listen,
    sync: SyncPolicy,
    checkpoint: bool,
    idle_close: Duration,
    mmap: bool,
    lease: bool,
    repl: Option<fennec_http::tenants::Replicated>,
    warm: Option<fennec_http::warm::Warm>,
    quota: fennec_http::quota::Quota,
    stdin_close: bool,
    compare_every: Duration,
) -> ! {
    let tenants = match Tenants::new(dir) {
        Ok(t) => t,
        Err(e) => fail(&format!("could not use {dir}: {e}")),
    };
    let mut tenants = tenants
        .with_change_capacity(http_cfg.change_capacity)
        .with_max_memory(http_cfg.max_memory)
        .with_checkpoint(checkpoint)
        .with_mmap(mmap)
        .with_warm(warm)
        .with_quota(quota);
    let follows = repl.as_ref().and_then(|r| r.upstream.clone());
    let replicating = repl.is_some();
    if let Some(r) = repl {
        tenants = tenants.with_replication(r);
    }
    if lease {
        tenants = tenants.with_lease();
        fennec_http::log!("taking writes under the router's lease: none until it grants one");
    }
    let tenants = Arc::new(tenants);
    fennec_http::log!(
        "serving tenants from: {dir}  ({} on disk)",
        tenants.names().len()
    );
    #[cfg(windows)]
    say_volume(dir, mmap);
    {
        use fennec_http::quota::Kind;
        let n = |k| match quota.get(k) {
            0 => "any number".to_string(),
            n => n.to_string(),
        };
        fennec_http::log!(
            "each tenant may hold {} streams and {} held writes of the node's {} connections",
            n(Kind::Streams),
            n(Kind::Held),
            match http_cfg.max_connections {
                0 => "unbounded".to_string(),
                c => c.to_string(),
            }
        );
    }
    // The listener before any tenant opens: a port that cannot be had stops
    // the start here, with nothing to sync. Taken after, a standby's failed
    // starts opened its tenants and rewrote each one's file of vectors at
    // every restart its unit made. On the addresses judged at the start.
    let listener = http_listen
        .bind()
        .unwrap_or_else(|e| fail(&format!("could not open the HTTP endpoint: {e}")));
    // The tenants' scheduled statements run from one thread, a tenant at a
    // time (`fennec_http::schedule::Node`), set on the registry before any
    // tenant opens -- each that opens is told this node runs its schedules
    // -- and its thread started below, past the listener, since a first
    // look may run a missed slot. A node taking no writes runs none: each
    // tenant says how many it holds unrun as it opens.
    let scheduler = (!http_cfg.read_only)
        .then(|| fennec_http::schedule::Node::attach(&tenants, sync == SyncPolicy::Always));
    // A replica's tenants have to be open to follow: nothing else touches
    // them there, and a follower that is not running is a replica falling
    // behind. Opening one starts its follower -- every tenant on a standby,
    // and elsewhere those following a node of their own. And a tenant a
    // move's freeze is kept for says in the log that it is frozen still.
    if let Some(url) = &follows {
        fennec_http::log!("following the tenants of: {url}");
    }
    // One whose file another process holds (503) is said as it is met.
    for (name, Refused(status, msg)) in tenants.resume_following() {
        if status != 503 {
            fennec_http::log!("tenant `{name}` did not open ({status}): {msg}");
        }
    }
    // After the tenants open, not before: a SIGTERM while they open stops
    // the node at once, as the default action does -- nothing is written
    // yet that a sync would keep -- rather than wait for every one of them
    // past a supervisor's grace. From here every way down is the one
    // shutdown, a thread the start cannot make stopping the node through it
    // (`durability::stop_with`), every open tenant synced, none checkpointed
    // before it served (`durability::serving`). Before the thread that
    // announces the listener, too: once the line is out, SIGTERM must sync,
    // and so must the end of stdin, which sets the same flag this loop
    // looks at.
    durability::install_signal_handlers();

    let started = (|| -> std::result::Result<(), String> {
        let http_server = fennec_http::Server::with_tenants(Arc::clone(&tenants), http_cfg);
        if stdin_close {
            durability::exit_on_stdin_close()
                .map_err(|e| format!("could not start the stdin thread: {e}"))?;
        }
        // After `with_tenants` gave each tenant its `--call-max-rows`, and
        // before the endpoint takes a request.
        if let Some(s) = &scheduler {
            s.start(durability::stop_failed)?;
        }
        // The copies here compared with their primaries, one after another
        // a round: a tenant follows its own primary on a node that
        // replicates, whether or not the node follows one.
        if replicating {
            let t = Arc::clone(&tenants);
            compare::start(compare_every, Box::new(move || t.followers()))
                .map_err(|e| format!("could not start the comparisons' thread: {e}"))?;
        }
        // A test build's clock, moved by a file (`make chaos`), its thread
        // started with the node's as the scheduler's is.
        #[cfg(feature = "test-clock")]
        fennec_http::test_clock::follow(&tenants)?;
        // `--sync <ms>`: each tenant synced on a thread of its own, every
        // interval. Synced in turn on this thread, a tenant's sync waited
        // for every one before it and the next for the slowest: two
        // tenants on the power-cut rig handed a write over 772 ms after its
        // answer, past the 650 ms the rig's window held them to (run
        // 43696612848).
        if matches!(sync, SyncPolicy::Interval(_)) {
            tenants.sync_every(sync.tick(), durability::stop_failed)?;
        }
        // Before the thread that says it listens, as a file server reads it.
        let asked = durability::shutdown_requested();
        std::thread::Builder::new()
            .name("fennec-http".into())
            .spawn(move || {
                if let Err(e) = http_server.serve_on(listener) {
                    fennec_http::log!("HTTP server error: {e}");
                    durability::stop_with(Code::Failed);
                }
            })
            .map_err(|e| format!("could not start the HTTP thread: {e}"))?;
        if !asked {
            durability::serving();
        }
        Ok(())
    })();
    // 2, as these exited before they went through the shutdown.
    if let Err(e) = started {
        fennec_http::log!("{e}");
        durability::stop_with(Code::Refused);
    }

    let tick = sync.tick();
    loop {
        if !durability::wait_tick(tick, durability::shutdown_flag()) {
            // Windows' close, a user's logoff and its shutdown end the
            // process 5 s after: the tenants synced before each wait.
            #[cfg(windows)]
            durability::before_the_deadline(|| tenants.sync_dirty());
            fennec_http::waits::end_all(durability::HELD_GRACE);
            // Each TLS connection ends with its `close_notify`.
            fennec_http::conn::end_all(fennec_http::conn::END_GRACE);
            #[cfg(windows)]
            durability::before_the_deadline(|| tenants.sync_dirty());
            // The write locks come back held: nothing is accepted between
            // the last sync and exit.
            fennec_http::trace::flush(Duration::from_secs(2));
            if checkpoint && !durability::checkpoints() {
                fennec_http::log!(
                    "no checkpoint: the node {}",
                    if durability::served() {
                        "stops on a failure"
                    } else {
                        "stopped before it served"
                    }
                );
            }
            let (open, unsynced) = tenants.shutdown_with(durability::checkpoints());
            // As a file's server whose last sync failed (`durability`).
            if unsynced > 0 {
                durability::exit_with(Code::Failed);
            }
            match unsynced {
                0 => fennec_http::log!("\nshutting down: {open} open tenant(s) synced"),
                n => fennec_http::log!(
                    "\nshutting down: the last writes of {n} of {open} open tenant(s) are not on \
                     disk"
                ),
            }
            exit::now(durability::exit_code());
        }
        tenants.rebind_hooks();
        if !idle_close.is_zero() {
            tenants.close_idle(idle_close);
        }
    }
}

/// Says what the volume a served file or a node's directory is on does with
/// a rename, and how the file is held (docs/design/windows.md, decisions 1
/// and 3): NTFS and ReFS replace a file other handles hold open, as a
/// checkpoint and a compact need, and their files are mapped; FAT32 and
/// exFAT have no such rename, and std's falls back to the classic one,
/// which the server's own handle on the file refuses, so a file there is
/// read into memory, as one on a share is.
#[cfg(windows)]
fn say_volume(path: &str, mmap: bool) {
    let held = if !mmap {
        "read into memory (--no-mmap)"
    } else if !fennec_core::fs::mappable(std::path::Path::new(path)) {
        "read into memory"
    } else {
        mapped_as()
    };
    match fennec_core::fs::volume(std::path::Path::new(path)) {
        Ok(v) if v.remote => fennec_http::log!(
            "windows: {path} is on a share ({}): the file is {held}, since a share's read \
             error would end the process through a view",
            v.file_system
        ),
        Ok(v) if v.posix_renames() => fennec_http::log!(
            "windows: {path} is on {}, whose renames replace a file other handles hold open; \
             the file is {held}",
            v.file_system
        ),
        Ok(v) => fennec_http::log!(
            "windows: {path} is on {}, which has no POSIX renames: the file is {held}, and a \
             checkpoint or a compact there fails while the file is open, and stops the writes \
             -- serve it from NTFS or ReFS",
            v.file_system
        ),
        Err(e) => fennec_http::log!(
            "windows: the volume {path} is on could not be read ({e}): the file is {held}"
        ),
    }
}

/// What Windows does with a rename, said at the start -- unless the
/// arguments ask for the version, the usage or a probe, which print their
/// own output and end: `--version`'s stderr is empty there too. Nothing a
/// Unix gives is left to say Windows lacks: slice 2 mapped the file, slice
/// 3 took the console's events (docs/design/windows.md).
#[cfg(windows)]
fn say_windows_renames() {
    let ends_at_once = |a: &str| matches!(a, "--version" | "-V" | "--help" | "-h" | "--ping");
    if !std::env::args_os()
        .skip(1)
        .any(|a| a.to_str().is_some_and(ends_at_once))
    {
        fennec_http::log!("windows: a rename is made durable, the file and its directory flushed");
    }
}

/// How [`say_volume`] says a file it may map is held: a 32-bit build maps
/// none (`fennec_core::fs::open`).
#[cfg(all(windows, target_pointer_width = "64"))]
fn mapped_as() -> &'static str {
    if fennec_core::fs::placeholders() {
        "mapped, a view laid past the last at each handover"
    } else {
        "mapped whole and anew at each handover: this Windows lays no views in a \
         placeholder (Windows 10 1803 and later do)"
    }
}

#[cfg(all(windows, not(target_pointer_width = "64")))]
fn mapped_as() -> &'static str {
    "read into memory, as a 32-bit build reads every file"
}

// A release holds no simulation: under `--cfg fennec_sim` the clocks and
// the index maps' hasher are a simulator's (`fennec_core::time::sim`,
// `fennec_core::maps::Keys`). A cfg reaches rustc from RUSTFLAGS,
// CARGO_ENCODED_RUSTFLAGS, a target's rustflags or build.rustflags alike,
// so the crate refuses it here, whichever set it. Last in the file, so
// that no line a panic's location names moves.
#[cfg(fennec_sim)]
compile_error!("fennec-server is never built with --cfg fennec_sim, a simulation's build");
