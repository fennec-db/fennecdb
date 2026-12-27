//! `fennec-shard` -- one HTTP front for many `fennec-server --dir` nodes.
//!
//! ```text
//! fennec-server --dir /data/n1 --http 127.0.0.1:8081 --admin-token a1
//! fennec-server --dir /data/n2 --http 127.0.0.1:8082 --admin-token a2
//! fennec-shard --listen 127.0.0.1:8090 --directory shard.fennec
//! curl -X PUT localhost:8090/_shard/nodes/n1 -d '{"addr":"127.0.0.1:8081","token":"a1"}'
//! curl -X PUT localhost:8090/_shard/tenants/acme
//! curl localhost:8090/t/acme/
//! ```

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

use fennec_abi::given;
use fennec_http::crypto::ct_eq;
use fennec_http::replication::{self, compare, Follower, Replication};
use fennec_shard::directory::Directory;
use fennec_shard::exit::{self, Code};
use fennec_shard::{Config, Router};
use std::sync::{Arc, RwLock};
use std::time::Duration;

const USAGE: &str = "\
usage: fennec-shard [options]

  -l, --listen <address>    default 127.0.0.1:8090. Port 0 takes one the system
                            picks: the `listening on: http://<address>` line
                            on stderr names it
  -d, --directory <path>    the directory file: which node holds which tenant
                            default: shard.fennec
      --token <value>       require `Authorization: Bearer <value>` on /_shard/.
                            Data requests pass their own Authorization through
                            to the nodes, which check it against --http-token.
                            Past loopback 32 bytes at least
      --insecure            allow a non-loopback address without --token, and
                            forwarding there to a node that asks no token
      --tls-cert <pem>      serve clients HTTPS alone, with this certificate
      --tls-key <pem>       chain and its private key, both or neither. Read
                            again as they change, a look a second at most: a
                            renewal needs no restart. A node is asked over
                            TLS where its address is https://host:port
      --tls-ca <pem>        the CAs every https:// the router dials is held
                            to -- its nodes, a region's routers, --replica-of
                            and --global -- in place of Mozilla's roots
      --http-cors <origin>  `Access-Control-Allow-Origin` (e.g. * or
                            https://example.com), as fennec-server takes it:
                            on every answer the router gives, its own and
                            the nodes' it forwards, whose CORS headers it
                            replaces, and a browser's preflight answered
                            here. Without it, the router sends none of its
                            own and passes the nodes' through
      --studio              serve fennec studio, the admin pages, at /_studio/:
                            a tenant's collections and rows in a browser,
                            through this router, with the token pasted in.
                            Off by default; keep it on a private network
      --entry-token <value> the global entry's ENTRY_TOKEN
                            (integrations/cloudflare/entry): a request whose
                            Fennec-Client header carries the entry's mark for
                            its address, made within 60 s of this clock, is
                            that client's -- its refusal's wait and count, a
                            good token's clearing, the audit line, the trace
                            and the client named to a node or another
                            region's router -- where it would be Cloudflare's
                            address. A header seen can be replayed for that
                            minute, naming that one address. Without it, or
                            for a header that does not check, the
                            connection's address counts. Every router drops
                            the header from what it forwards. A token of its
                            own, since the entry's Worker holds it: refused
                            equal to --token, --replication-token or a node's
                            admin token the directory holds; the nodes' data
                            and replication tokens this router never sees,
                            and those are yours to keep apart. One at a time:
                            to change it, start each router with the new one,
                            then put it in the Worker (ENTRY_TOKEN); between
                            the two every request is served, and its client
                            counted by Cloudflare's address, as bad_mark in
                            fennec_router_entry_clients_total. Past loopback
                            32 bytes at least
      --audit <path>        append a JSON line to this file for each request
                            refused for its token and each /_shard/ request
                            that changes something
      --auth-delay <ms>     how long a request refused for its token waits,
                            doubled for each one from the same address within
                            a minute, 5 s at most; 0 turns it off. default: 100
      --max-connections <n> ceiling on concurrent connections (0 = unlimited)
                            default: 1000
      --max-body <MiB>      request body ceiling, 1 at least  default: 64
      --http-max-answer-bytes <size>  the most bytes of a node's answer it
                            reads whole to forward; past it the answer is
                            copied as it comes (0 = no ceiling)  default:
                            256M, a node's
      --header-timeout <s>  a client's request's time from its first byte,
                            and a second more for each KiB of it that came,
                            head and body alike: slower than 1 KiB a second,
                            it is answered 408 and its connection ended
                            (0 = only the 60 s a read)  default: 10
      --write-timeout <s>   the longest a write to a client, an answer or a
                            relayed stream, waits for it to take any of it:
                            a client reading nothing is let go within twice
                            this (0 = never)  default: 30
      --upstream-timeout <s> connect/read bound towards a node  default: 60
      --fanout-timeout <s>  the longest a query across tenants (POST /_shard/query)
                            runs, every call to a node within it; a request
                            may ask for less (timeout_ms)  default: 30
      --fanout-max-rows <n> rows such a query gathers from its tenants at
                            most, 1 at least: past it the query is refused
                            (413), never answered with what fitted
                            default: 100000
      --fanout-max-bytes <MiB>  bytes of the tenants' answers it gathers at
                            most, 1 at least, refused past it likewise
                            default: 64
      --fanout-concurrency <n>  calls to the nodes it has out at once, the
                            tenants taken node by node in turn  default: 16
      --replicas            give each tenant created on a node in no pair a
                            replica on another node of its region -- one in
                            another zone first, then the one holding the
                            fewest -- so a node's tenants fail over across
                            the others rather than onto one idle standby.
                            The nodes need --replication-token, the same one
      --default-region <name>  the region a tenant created naming neither a
                            region nor a node is placed in. Without it, such
                            a tenant goes to the node with the fewest bytes
                            whatever its region, and lives in that node's
      --auto-failover <s>   lease each node the tenants it holds for this long,
                            renewed every third of it, and fail a node over on
                            its own once it has gone a tenth past it unrenewed.
                            The nodes need --lease: a node the router cannot
                            reach stops taking writes as its lease lapses, so
                            no tenant has two primaries. Off by default; 5 is a
                            start. A standby router leases nothing until it is
                            promoted, and then waits out a lease before it
                            fails anything over
      --otlp-endpoint <url> send OpenTelemetry traces, OTLP over HTTP as JSON,
                            to this collector: http://localhost:4318 (the
                            OpenTelemetry Collector, the Datadog Agent's OTLP
                            receiver), or https:// to dial one over TLS.
                            A collector on this host or network may forward
                            over TLS instead. Also read from
                            OTEL_EXPORTER_OTLP_TRACES_ENDPOINT and
                            OTEL_EXPORTER_OTLP_ENDPOINT. Off by default
      --otlp-header <k=v>   a header on every post, such as an API key;
                            repeatable. Also OTEL_EXPORTER_OTLP_HEADERS
      --trace-sample <ratio>  the share of the requests that start a trace
                            here that are kept, 0 to 1  default: 1 with an
                            endpoint. A request whose traceparent was sampled
                            is traced whatever the ratio. This alone says it:
                            OTEL_TRACES_SAMPLER is not read. The service is
                            named by OTEL_SERVICE_NAME  default: fennec-shard
      --replication-token <value>  serve the directory to standby routers at
                            /_replication, and present this to a primary.
                            Past loopback 32 bytes at least
      --replica-of <url>    follow the primary router at http://host:port
                            (https:// over TLS): the directory arrives from
                            it, /_shard/ changes are refused here, and
                            forwarding goes on as ever
      --replica-compare <secs>  a standby compares its directory's digest
                            with its primary router's at one change this
                            often, and says a difference in an error line;
                            0 turns it off. default: 3600
      --promote             take writes on a standby's directory file: its
                            history forks here. A standby's file opens only
                            with --replica-of or this
      --replication-buffer <MiB>  directory writes kept for standbys that fall
                            behind  default: 8
      --region <name>       keep this region's own directory in --directory:
                            its nodes and tenants, leased and failed over by
                            this router with no word from another region, so
                            a region cut off from the rest goes on taking
                            writes. Needs --global and --replication-token;
                            the global router records it with PUT
                            /_shard/regions/<name> {\"routers\": [..]}. With
                            --replica-of, a standby of the region's router,
                            promoted as any standby router is
      --global <url>        the global router, http(s)://host:port, repeatable or
                            comma-separated, the one keeping the global
                            directory first: a region's router follows its
                            directory from it -- where every other tenant
                            lives -- and sends it the changes it takes: a
                            create, a delete, a move across regions
      --global-directory <path>  the region's router's copy of the global
                            directory  default: the --directory file with
                            .global before .fennec
      --near <region>       the region this router stands in: a read its
                            client marks (Fennec-Read: replica) of a tenant
                            with a read replica there goes to it, every
                            other request home. A region's router (--region)
                            is near its region already
      --replica-timeout <ms>  how long a read replica has to answer such a
                            read, past the wait its Fennec-After asks for;
                            one that does not is let be for 5 s, its
                            region's reads going home  default: 2000
  -V, --version             print `fennec-shard <version>` on stdout and exit
                            0, before the directory is opened or the address
                            bound

The token is also read from the FENNEC_SHARD_TOKEN environment variable, the
entry's from FENNEC_SHARD_ENTRY_TOKEN and the replication token from
FENNEC_SHARD_REPLICATION_TOKEN: argv shows up in `ps`. Each one set and empty
is unset; one that is not text is refused, as is a token that begins or ends
in white space, which no request can send. Where --listen is past loopback
each is 32 bytes at least, refused at the start otherwise, since guesses there
may come from any number of addresses: `openssl rand -hex 32` makes one. On
loopback any length is taken; behind a TLS proxy, which reaches the router
from past this machine, give each 32 bytes too: a shorter one is warned of at
the first request it sends.

A flag given twice takes its last value, unless it is repeatable -- or
--audit, --http-cors or --tls-ca, each holding one thing and refused a second
time. A flag standing where another's value was left out (--token $ROOT
--insecure with ROOT unset) is refused, never taken for the value.
";

fn fail(msg: &str) -> ! {
    fennec_http::log!("{msg}");
    exit::now(Code::Refused);
}

/// `<path>.lock` (`fennec_abi::lock`) for as long as the router runs, taken
/// before the file is opened, as `fennec-server --file` takes its file's: a
/// second router over the directory, or a shell over it, would corrupt it,
/// and each takes the lock and is refused while another holds it. Held by
/// another, the router exits 1 having written nothing but the lock file,
/// naming the holder where it can be told; a lock file that cannot be made
/// -- a directory missing, or not the router's to write -- is a path that
/// cannot be opened, 2, as a directory file that cannot be is. The system
/// lets the lock go at the exit.
fn hold_file(path: &str, what: &str) -> fennec_abi::lock::FileLock {
    fennec_abi::lock::hold(path).unwrap_or_else(|e| {
        let (who, code) = match e {
            fennec_abi::lock::Refused::Held => (
                fennec_abi::lock::holder(path)
                    .filter(|h| h.is_known())
                    .map_or(String::new(), |h| format!(" (held by {h})")),
                Code::Failed,
            ),
            fennec_abi::lock::Refused::Io(_) => (String::new(), Code::Refused),
        };
        fennec_http::log!("could not open {what} {path}: {e}{who}");
        exit::now(code);
    })
}

/// Refuses `--entry-token` where a node `dir` holds has it for its admin
/// token, which reaches `/_admin/` there; a node added later is refused it
/// as it is added (`PUT /_shard/nodes/<n>`).
fn refuse_node_token(dir: &Directory, entry_token: Option<&str>, path: &str) {
    let Some(t) = entry_token else { return };
    if let Some((name, _)) = dir
        .nodes()
        .iter()
        .find(|(_, n)| same_token(Some(&n.token), t))
    {
        fail(&format!(
            "--entry-token is node `{name}`'s admin token in {path}: the entry's Worker holds \
             its token, and that one reaches /_admin/ on the node; give the entry one of its own"
        ));
    }
}

/// Whether `held` is the token `t`, compared as every token is: no request
/// reaches these, which hold one flag's token to another's at the start,
/// but a token compared any other way would be one more to tell apart
/// (`tools/secret_eq_check.py`).
fn same_token(held: Option<&str>, t: &str) -> bool {
    held.is_some_and(|h| ct_eq(h.as_bytes(), t.as_bytes()))
}

/// The flags that hold one thing, each refused a second time saying why, as
/// fennec-server's `HOLD_ONE` are; the later of every other is taken, which a
/// deployment's own flags after the kit's rest on.
const HOLD_ONE: [(&str, &str); 3] = [
    ("--audit", "one file takes the log"),
    ("--http-cors", "it takes one origin, or * for every one"),
    given::ONE_CA,
];

fn main() {
    let mut cfg = Config::default();
    let mut path = "shard.fennec".to_string();
    let mut replication_token: Option<String> = None;
    let mut replica_of: Option<String> = None;
    let mut compare_every = compare::DEFAULT_EVERY;
    let mut promote = false;
    let mut replication_buffer = 8 << 20;
    let mut global_path: Option<String> = None;
    let mut tracing = fennec_http::trace::Options::default();
    let args = given::arguments().unwrap_or_else(|e| fail(&e));
    let mut tls_cert: Option<String> = None;
    let mut tls_key: Option<String> = None;
    // The files the flags name, read or made once the whole line is read
    // and none of it refused: opened as each flag was read, `--audit
    // --help <no such flag>` made a file named `--help` before the flag
    // after it was refused, and `--tls-ca` read one.
    let mut tls_ca: Option<String> = None;
    let mut audit_path: Option<String> = None;
    let mut i = 0;
    let own = |word: &str| given::lists(USAGE, word);
    let next = |i: &mut usize, flag: &str| -> String {
        *i += 1;
        given::value(&args, *i, flag, "fennec-shard", own).unwrap_or_else(|e| fail(&e))
    };
    let number = |v: String, flag: &str| -> u64 {
        v.parse()
            .unwrap_or_else(|_| fail(&format!("{flag} expects a number, got `{v}`")))
    };
    let mib = |v: String, flag: &str| given::mib(flag, &v).unwrap_or_else(|e| fail(&e));
    // The directory's file, or its global copy's.
    let on_disk = |v: String, flag: &str| {
        given::filled(flag, &v)
            .and_then(|()| given::on_disk(flag, &v, "the router keeps it on disk: name a file"))
            .unwrap_or_else(|e| fail(&e));
        v
    };
    // What a request is held to: 0 reads as no bound, as it is for
    // `--max-connections`, and refused every request that met it.
    let bound = |n: usize, flag: &str| match n {
        0 => fail(&format!("{flag} cannot be zero")),
        n => n,
    };
    while i < args.len() {
        if let Some(refused) = given::again(&args, i, &HOLD_ONE) {
            fail(&refused);
        }
        match args[i].as_str() {
            "--listen" | "-l" => {
                cfg.addr = next(&mut i, "--listen");
                given::filled("--listen", &cfg.addr).unwrap_or_else(|e| fail(&e));
            }
            "--directory" | "-d" => path = on_disk(next(&mut i, "--directory"), "--directory"),
            "--token" => cfg.token = Some(next(&mut i, "--token")),
            "--entry-token" => cfg.entry_token = Some(next(&mut i, "--entry-token")),
            "--insecure" => cfg.insecure = true,
            "--tls-cert" => tls_cert = Some(next(&mut i, "--tls-cert")),
            "--tls-key" => tls_key = Some(next(&mut i, "--tls-key")),
            "--tls-ca" => tls_ca = Some(next(&mut i, "--tls-ca")),
            "--http-cors" => cfg.cors = Some(next(&mut i, "--http-cors")),
            "--studio" => {
                let s = fennec_http::studio::Studio::new(fennec_http::studio::ASSETS, None)
                    .unwrap_or_else(|e| fail(&e));
                cfg.studio = Some(Arc::new(s));
            }
            "--audit" => audit_path = Some(next(&mut i, "--audit")),
            "--auth-delay" => {
                fennec_http::audit::set_delay(number(next(&mut i, "--auth-delay"), "--auth-delay"))
            }
            "--replicas" => cfg.replicas = true,
            "--default-region" => {
                let r = next(&mut i, "--default-region");
                if !fennec_http::tenants::shaped(&r) {
                    fail(&format!(
                        "--default-region `{r}`: a region is named [a-z0-9_-], 1 to {} characters",
                        fennec_http::tenants::MAX_NAME
                    ));
                }
                cfg.default_region = Some(r);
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
            "--auto-failover" => {
                let v = next(&mut i, "--auto-failover");
                let lease = given::seconds("--auto-failover", &v).unwrap_or_else(|e| fail(&e));
                cfg.auto_failover = Some(lease);
            }
            "--max-connections" => {
                cfg.max_connections =
                    number(next(&mut i, "--max-connections"), "--max-connections") as usize
            }
            "--max-body" => {
                let v = next(&mut i, "--max-body");
                cfg.max_body = bound(mib(v, "--max-body"), "--max-body");
            }
            "--http-max-answer-bytes" => {
                let v = next(&mut i, "--http-max-answer-bytes");
                let Some(n) = fennec_http::quota::size(&v) else {
                    fail(&format!(
                        "--http-max-answer-bytes expects a size, got `{v}`"
                    ));
                };
                cfg.max_answer_bytes = match n {
                    0 => usize::MAX,
                    n => usize::try_from(n).unwrap_or(usize::MAX),
                };
            }
            flag @ ("--header-timeout" | "--write-timeout") => {
                let secs = number(next(&mut i, flag), flag);
                let bound = (secs > 0).then(|| Duration::from_secs(secs));
                match flag {
                    "--header-timeout" => cfg.header_timeout = bound,
                    _ => cfg.write_timeout = bound,
                }
            }
            // Each is a deadline, now and so many seconds: past what a clock
            // holds, every request to a node was a panic and no answer.
            flag @ ("--upstream-timeout" | "--fanout-timeout") => {
                let v = next(&mut i, flag);
                let within = given::seconds(flag, &v).unwrap_or_else(|e| fail(&e));
                match flag {
                    "--upstream-timeout" => cfg.upstream_timeout = within,
                    _ => cfg.fanout.timeout = within,
                }
            }
            "--fanout-max-rows" => {
                let n = number(next(&mut i, "--fanout-max-rows"), "--fanout-max-rows");
                cfg.fanout.max_rows = bound(n as usize, "--fanout-max-rows");
            }
            "--fanout-max-bytes" => {
                let v = next(&mut i, "--fanout-max-bytes");
                cfg.fanout.max_bytes = bound(mib(v, "--fanout-max-bytes"), "--fanout-max-bytes");
            }
            "--fanout-concurrency" => {
                let n = number(next(&mut i, "--fanout-concurrency"), "--fanout-concurrency");
                if n == 0 {
                    fail("--fanout-concurrency is how many calls go out at once: 1 at least");
                }
                cfg.fanout.concurrency = n as usize;
            }
            "--replication-token" => replication_token = Some(next(&mut i, "--replication-token")),
            "--replica-of" => {
                let url = next(&mut i, "--replica-of");
                if let Err(e) = fennec_http::replication::Upstream::check_node(&url) {
                    fail(&e);
                }
                replica_of = Some(url)
            }
            "--replica-compare" => {
                let secs = number(next(&mut i, "--replica-compare"), "--replica-compare");
                compare_every = Duration::from_secs(secs);
            }
            "--promote" => promote = true,
            "--region" => {
                let r = next(&mut i, "--region");
                if !fennec_http::tenants::shaped(&r) {
                    fail(&format!(
                        "--region `{r}`: a region is named [a-z0-9_-], 1 to {} characters",
                        fennec_http::tenants::MAX_NAME
                    ));
                }
                cfg.region = Some(r);
            }
            "--global" => {
                for url in next(&mut i, "--global").split(',').map(str::trim) {
                    if let Err(e) = fennec_http::replication::Upstream::check_node(url) {
                        fail(&e);
                    }
                    cfg.global.push(url.to_string());
                }
            }
            "--global-directory" => {
                let v = next(&mut i, "--global-directory");
                global_path = Some(on_disk(v, "--global-directory"));
            }
            "--near" => {
                let r = next(&mut i, "--near");
                if !fennec_http::tenants::shaped(&r) {
                    fail(&format!(
                        "--near `{r}`: a region is named [a-z0-9_-], 1 to {} characters",
                        fennec_http::tenants::MAX_NAME
                    ));
                }
                cfg.near = Some(r);
            }
            "--replica-timeout" => {
                let ms = number(next(&mut i, "--replica-timeout"), "--replica-timeout");
                if ms == 0 {
                    fail("--replica-timeout cannot be zero");
                }
                cfg.replica_timeout = Duration::from_millis(ms);
            }
            "--replication-buffer" => {
                replication_buffer =
                    mib(next(&mut i, "--replication-buffer"), "--replication-buffer");
            }
            "--help" | "-h" => {
                fennec_http::log!("fennec-shard {}\n\n{USAGE}", fennec_core::VERSION);
                return;
            }
            // As fennec-server reads it: where `--help` is, on stdout, and
            // before the directory is opened or the address bound, which
            // come once every argument has been read.
            "--version" | "-V" => {
                println!("fennec-shard {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => fail(&format!("unknown option: {other}\n\n{USAGE}")),
        }
        i += 1;
    }

    // The variables, each read where no flag was given for it. Set and empty
    // is unset, as a deployment's template leaves it: taken for a token, an
    // empty FENNEC_SHARD_TOKEN let a request with no `Authorization` at all
    // into /_shard/ -- moves, deletes, every node's address -- and passed the
    // check that keeps a router off a public address without a token. One
    // that is not text did both, read as one not set: refused.
    {
        let token = |name: &str| given::token(name).unwrap_or_else(|e| fail(&e));
        cfg.token = cfg.token.take().or_else(|| token("FENNEC_SHARD_TOKEN"));
        replication_token = replication_token.or_else(|| token("FENNEC_SHARD_REPLICATION_TOKEN"));
        // No request carries the entry's: it is a key its Worker marks an
        // address with, whatever its bytes.
        cfg.entry_token = cfg
            .entry_token
            .take()
            .or_else(|| given::secret("FENNEC_SHARD_ENTRY_TOKEN").unwrap_or_else(|e| fail(&e)));
    }

    // Both or neither, each read and the key the certificate's, refused
    // before anything is opened, as fennec-server refuses them.
    cfg.tls = fennec_http::conn::from_flags(tls_cert.as_deref(), tls_key.as_deref())
        .unwrap_or_else(|e| fail(&e));

    // Read with the line, refused with it; the thread is started once the
    // files the flags name were read: started before, a `--tls-ca` or an
    // `--audit` refused (2) printed `tracing:` and started an exporter
    // first, where fennec-server reads them before it starts tracing.
    let tracing = tracing
        .settings("fennec-shard")
        .unwrap_or_else(|e| fail(&e));

    // An empty key would let anyone make the entry's mark, and a token
    // the entry's Worker holds that this router takes for something else
    // would reach more than the client's name: `--token` moves and deletes
    // every tenant, and the directory's replication stream carries every
    // node's admin token.
    // A token given empty as a flag -- `--token "$ROOT"` with ROOT unset --
    // is refused, not taken; the environment's are unset when empty.
    for (flag, value) in [
        ("--token", cfg.token.as_deref()),
        ("--replication-token", replication_token.as_deref()),
    ] {
        let Some(value) = value else { continue };
        given::filled(flag, value)
            .and_then(|()| given::carried(flag, value))
            .unwrap_or_else(|e| fail(&e));
    }
    match cfg.entry_token.as_deref() {
        Some("") => fail("--entry-token is empty: the entry's mark would be anyone's to make"),
        Some(t) if same_token(cfg.token.as_deref(), t) => fail(
            "--entry-token is --token: the entry's Worker holds its token, and --token moves \
             and deletes every tenant; give the entry one of its own",
        ),
        Some(t) if same_token(replication_token.as_deref(), t) => fail(
            "--entry-token is --replication-token: the entry's Worker holds its token, and \
             the directory's replication stream carries every node's admin token; give the \
             entry one of its own",
        ),
        _ => {}
    }
    // Past loopback each is 32 bytes at least, as a node's tokens are
    // (`fennec_http::short_token`), from the flag or its variable: a refused
    // guess at one waits, but by its address alone, and every one is taken
    // on --listen -- looked up once, here, judged of the addresses that
    // lookup answered and bound on them (`Router::bind_on`), a name not
    // looked up judged past loopback. One shorter on loopback is warned of
    // as the first request comes through a proxy (`fennec_http::kept_short`).
    let listen = fennec_http::Listen::look_up(&cfg.addr);
    let tokens = [
        ("--token (FENNEC_SHARD_TOKEN)", cfg.token.as_deref()),
        (
            "--entry-token (FENNEC_SHARD_ENTRY_TOKEN)",
            cfg.entry_token.as_deref(),
        ),
        (
            "--replication-token (FENNEC_SHARD_REPLICATION_TOKEN)",
            replication_token.as_deref(),
        ),
    ];
    for (flag, token) in tokens {
        if let Some(refused) = fennec_http::short_token(flag, token, &[&listen]) {
            fail(&refused);
        }
    }
    // An address that is none is the line's fault too: left to the bind, it
    // was refused once the directory was made and open.
    if let Some(refused) = listen.malformed("--listen") {
        fail(&refused);
    }
    let short: Vec<String> = (tokens.iter())
        .filter(|(_, token)| token.is_some_and(|t| fennec_http::too_short(t.len())))
        .map(|(flag, _)| flag.to_string())
        .collect();
    fennec_http::kept_short(&short);
    let replicating = replication_token.as_deref().is_some_and(|t| !t.is_empty());
    if replica_of.is_some() && !replicating {
        fail("--replica-of needs --replication-token: the primary asks for it");
    }
    if replica_of.is_some() && promote {
        fail("--replica-of follows a primary and --promote stops following: pick one");
    }
    if cfg.region.is_some() && (cfg.global.is_empty() || !replicating) {
        fail(
            "--region needs --global, the global router, and --replication-token: a region's \
             router follows the global directory, where every other tenant lives",
        );
    }
    if cfg.region.is_none() && (!cfg.global.is_empty() || global_path.is_some()) {
        fail(
            "--global names the global router to a region's router (--region); a router of the \
             global directory follows its primary with --replica-of",
        );
    }

    // The CAs before any dial, the audit log before any request: each once
    // every flag was read and the line as a whole was not refused.
    if let Some(pem) = &tls_ca {
        fennec_http::dial::trust_ca(pem).unwrap_or_else(|e| fail(&e));
    }
    if let Some(p) = &audit_path {
        if let Err(e) = fennec_http::audit::open(std::path::Path::new(p)) {
            fail(&format!("could not open {p}: {e}"));
        }
    }
    if let Some(s) = tracing {
        let (url, sample) = (s.endpoint.url(), s.sample);
        if let Err(e) = fennec_http::trace::install(s) {
            fail(&format!("could not start the tracing thread: {e}"));
        }
        fennec_http::log!("tracing: OTLP/HTTP JSON to {url}, sampling {sample}");
    }

    // Held until the process ends, every way it ends.
    let _held = hold_file(&path, "the directory");
    // The directory goes through the feed a standby reads it from; without
    // a token it is an ordinary file.
    let (db, feed) = if replicating {
        match replication::open(&path, replication_buffer) {
            Ok((db, feed)) => (db, Some(feed)),
            Err(e) => fail(&format!("could not open the directory {path}: {e}")),
        }
    } else {
        match fennec_core::fs::open(&path) {
            Ok(db) => (db, None),
            Err(e) => fail(&format!("could not open the directory {path}: {e}")),
        }
    };
    let mut db = db;
    // What the open removed beside the directory's file -- a compact's or a
    // checkpoint's image a crash left -- or kept for a lock file beside it,
    // a line each, as a server logs its file's.
    for s in db.swept_on_open() {
        fennec_http::log!("{}", s.said(&path));
    }
    if let Err(e) = replication::settle_history(
        &mut db,
        &path,
        ("a standby's directory", "directory changes"),
        replicating,
        replica_of.is_some(),
        promote,
        // No run: only routers follow the directory, by replication, which
        // ships what is on disk alone.
        false,
    ) {
        fail(&e);
    }
    let db = Arc::new(RwLock::new(db));
    let mut dir = match Directory::load(Arc::clone(&db)) {
        Ok(d) => d,
        Err(e) => fail(&format!("could not read the directory {path}: {e}")),
    };
    refuse_node_token(&dir, cfg.entry_token.as_deref(), &path);
    if cfg.region.is_none() {
        if let Err(e) = dir.settle_scope(None) {
            fail(&format!("{path}: {e}"));
        }
    }

    // A region's router's copy of the global directory, followed from the
    // global router: where every tenant outside the region lives.
    let global = cfg.region.as_ref().map(|_| {
        let gpath = global_path
            .clone()
            .unwrap_or_else(|| match path.strip_suffix(".fennec") {
                Some(stem) => format!("{stem}.global.fennec"),
                None => format!("{path}.global"),
            });
        // Held until the process ends, as the directory's is: kept by no
        // value of its own, the system lets it go at the exit.
        std::mem::forget(hold_file(&gpath, "the global directory's copy"));
        let (mut gdb, gfeed) = match replication::open(&gpath, replication_buffer) {
            Ok(opened) => opened,
            Err(e) => fail(&format!(
                "could not open the global directory's copy {gpath}: {e}"
            )),
        };
        for s in gdb.swept_on_open() {
            fennec_http::log!("{}", s.said(&gpath));
        }
        // As the file had it, before a fork its open made where it did not
        // stop clean (`Database::history_found`).
        let lineage = gdb.history_found().lineage;
        if let Err(e) = gdb.follow(lineage) {
            fail(&format!("could not settle {gpath}'s history: {e}"));
        }
        let gdb = Arc::new(RwLock::new(gdb));
        let gdir = match Directory::load(Arc::clone(&gdb)) {
            Ok(d) => d,
            Err(e) => fail(&format!(
                "could not read the global directory's copy {gpath}: {e}"
            )),
        };
        refuse_node_token(&gdir, cfg.entry_token.as_deref(), &gpath);
        let f = Follower::new(
            &cfg.global[0],
            replication_token.clone().unwrap_or_default(),
            gdb,
            Some(gfeed),
            true,
        )
        .unwrap_or_else(|e| fail(&e));
        f.start("fennec-global".into()).unwrap_or_else(|e| {
            fail(&format!(
                "could not start the global directory's thread: {e}"
            ))
        });
        fennec_http::log!("following the global directory: {}", cfg.global[0]);
        gdir
    });

    // The follower applies the primary's directory writes; this router's own
    // feed passes them on to standbys of its own.
    let follower = replica_of.as_ref().map(|url| {
        let f = Follower::new(
            url,
            replication_token.clone().unwrap_or_default(),
            Arc::clone(&db),
            feed.clone(),
            true,
        )
        .unwrap_or_else(|e| fail(&e));
        f.start("fennec-standby".into())
            .unwrap_or_else(|e| fail(&format!("could not start the standby thread: {e}")));
        fennec_http::log!("following: {url}");
        // The directory compared with the primary's at one change, as a
        // file's replica is: a failover routes every tenant by it.
        compare::start_one(compare_every, &f)
            .unwrap_or_else(|e| fail(&format!("could not start the comparisons' thread: {e}")));
        f
    });
    let repl = replication_token
        .filter(|_| replicating)
        .map(|token| Replication::new(Some(token), feed, follower));
    let router = match (global, repl) {
        (Some(global), repl) => Router::regional(dir, cfg, repl, global)
            .unwrap_or_else(|e| fail(&format!("{path}: {e}"))),
        (None, Some(repl)) => Router::replicated(dir, cfg, repl),
        (None, None) => Router::new(dir, cfg),
    };
    let listener = match router.bind_on(&listen) {
        Ok(l) => l,
        Err(e) => fail(&format!("could not listen: {e}")),
    };
    if let Err(e) = router.start_leasing() {
        fail(&format!("could not start the leasing thread: {e}"));
    }
    if let Err(e) = router.serve_on(listener) {
        fennec_http::log!("router error: {e}");
        exit::now(Code::Failed);
    }
}

// A release holds no simulation: under `--cfg fennec_sim` the clocks and
// the index maps' hasher are a simulator's (`fennec_core::time::sim`,
// `fennec_core::maps::Keys`). A cfg reaches rustc from RUSTFLAGS,
// CARGO_ENCODED_RUSTFLAGS, a target's rustflags or build.rustflags alike,
// so the crate refuses it here, whichever set it. Last in the file, so
// that no line a panic's location names moves.
#[cfg(fennec_sim)]
compile_error!("fennec-shard is never built with --cfg fennec_sim, a simulation's build");
