# The crates

The long form of the invariants [CLAUDE.md](../../CLAUDE.md) lists under *The crates*: zero dependencies, limits that error rather than truncate and the build profiles -- and the toolchain's, which [tools/CLAUDE.md](../../tools/CLAUDE.md) keeps under that title (moved there to make room). Each section below but the last, and but the measurement under Profiles ([where the binaries' bytes went](#where-the-binaries-bytes-went)), [the bucket client](#the-bucket-client) and [the archive crate](#the-archive-crate), is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Zero dependencies

**Zero dependencies is a hard rule** for `fennec-core`, `fennec-ql`, `fennec-abi`, `fennec-wasm`, `fennec-ffi`,
`fennec-http`, `fennec-wire`, `fennec-server`, `fennec-import`, `fennec-shard`. The WASM output has to stay small and
auditable; own codec, own JSON, own HNSW, own SCRAM/crypto, own decimal-to-`f64`
and back (`str::parse` drags in a 12 KB table, `{}` on a float 20.8 KB of
Grisu and Dragon -- see `num.rs`). `fennec-core` does
dev-depend on `fennec-ql` (Cargo allows the cycle through a dev dependency) so tests
can write real queries. `fennec-bench` is one exception: a measurement
harness (`publish = false`), where `rusqlite` and `postgres` live.
`fennec-tls` is the other, and the only one a shipped binary takes.

### TLS, the one exception

**What is allowed, and where.** rustls 0.23 with no default features and
`ring`, `std` and `tls12`, and webpki-roots for the default trust store, in
`crates/fennec-tls` alone (rcgen beside them as its dev-dependency, to make
a private CA as a test runs). Every other crate that speaks TLS takes
`fennec-tls`, optional, behind a feature named `tls`: `fennec-wire`
(`tls = ["dep:fennec-tls"]`), `fennec-import`, `fennec-http` (its
listeners' HTTPS, [http.md](http.md#tls)), and the binaries
`fennec-server`, `fennec-shard` and `fennec`, which have it in their
defaults. The
workspace names `fennec-wire` and `fennec-import` without their default
features, so a crate gets TLS only by asking, and `cargo build -p X
--no-default-features` builds every crate but the two exceptions with
nothing from outside the workspace, as before. The first slice dials
PostgreSQL (`sslmode`, [replication.md](replication.md#follow)); the
second has `fennec-server` and `fennec-shard` serve HTTPS
(`--tls-cert`, [http.md](http.md#tls)); the third has every HTTP dial
take an `https://` URL -- a replica's, the router's to its nodes and
regions, the OTLP exporter's, `fennec backup` and `mcp --url`
([http.md](http.md#dialing-https)) -- by the same crate.

**Why.** The user's decision, on 2026-11-01. Almost no Rust project writes
TLS itself, and a client of our own -- the handshake and its state machine,
X.509 path building and name checks, the AEADs and the key schedule, each
with a history of CVEs in the libraries that did write them -- was judged
too risky for what it guards: SCRAM's exchange, a password's proof and a
table's rows on a network nobody owns. A terminator in front covers a
listener, never a dial, and `--follow` to a managed PostgreSQL (RDS, Cloud
SQL, Azure, Supabase, Neon) has to dial over TLS. rustls rather than
OpenSSL or BoringSSL for a static musl binary with no C library to match;
ring rather than rustls's default provider, aws-lc-rs, whose build wants
cmake and a C toolchain of its own in every job, where ring's C and
assembly build with the `cc` the release jobs already have (musl-tools,
Apple's clang, MSVC, the alpine image's gcc). `tls12` because PostgreSQL
servers and the proxies in front of them still speak 1.2 alone.
webpki-roots, Mozilla's roots compiled in, rather than the system's store:
a static binary in a `scratch` image has no store to read. BoringSSL, as
Bun takes it, is being weighed against rustls; so no type of rustls's
crosses `fennec-tls`'s API -- a `Client` and a `Server` built from DER or
PEM bytes or files, `dial(stream, name)` handing back a `TlsStream` that is
`Read` and `Write`, and the crate's own `Error` -- and the backend can be
changed there without touching a caller.

**What it costs.** Twelve crates (rustls, rustls-webpki, rustls-pki-types,
ring, untrusted, getrandom, libc, cfg-if, once_cell, subtle, zeroize,
webpki-roots), as vulpes counted them, where a release server binary went
from 0.84 to 2.10 MB. Here, measured on 2026-11-01 on macOS arm64 against
main's tree (a KB 1024 bytes): `fennec-server`, release, 4725 -> 5776 KB
(+1051 KB, 22%), its code by crate (`make size-report BIN=fennec-server`)
rustls 299 KB, ring's Rust 63 beside its C and assembly, rustls-webpki 35,
fennec-tls 20, rustls-pki-types 7, the rest ring's tables, Mozilla's roots
and unwinding; `fennec` as a release ships it (`--profile cli`) 2627 ->
3357 KB, with rustls, rustls-webpki and ring built for size in that
profile (at release speed they made it 3533: Cargo.toml's
`[profile.cli.package.*]` says what the 176 KB cost). The image's binary,
static musl: arm64 4.87 -> 5.98 MB, amd64 5.61 -> 7.00 MB. Built without `tls`
the server is 4741 KB -- 16 KB, one Mach-O page, for `sslmode`'s parsing
and what stays of the `SSLRequest` -- and the shell 2627 KB, main's bytes'
size; `make small` (2091 KB), `--no-default-features` (2479 KB) and the
browser module (826 184 bytes, sha256 `cc21e9de...`) come out the same
bytes as main's. A clean release build of `fennec-server` took 46 and
68 s on main and 64 and 59 s here, `--profile cli` 36 and 38 s against 41
and 49, built in turns with other builds loading the machine to 2-5: ring's
C compiles beside the workspace's crates, and the cost is the link's
larger LTO. A million-row `fennec import` (`make pgvector-tls`'s server)
took 2245 ms at the median on main in plain text, 2173 here with
`sslmode=disable` and 2357 under `verify-full`, at the same loads.
Serving HTTPS, the second slice ([http.md](http.md#tls)), measured on
2026-11-02 the same way: `fennec-server` 5777 -> 5922 KB (rustls's server
half and the listener's code), without `tls` 4741 -> 4758; `fennec-shard`,
which took no TLS before, 4256 -> 5113 KB; the image's binary arm64 6.11
MB, amd64 7.18. Dialing HTTPS, the third
([http.md](http.md#dialing-https)): `fennec-shard` 5 251 968 -> 5 550 256
bytes (rustls's client half, the verifier and Mozilla's roots, its first
dial), `fennec-server` and `fennec` one 16 KB page each.

**What must never happen.** A dependency in `fennec-core`, `fennec-ql`,
`fennec-abi`, `fennec-wasm`, the browser module or `fennec-ffi`, the
library apps embed -- not `fennec-tls`, not anything -- and another crate
coming in by this door: `fennec-tls` takes rustls and webpki-roots -- and
ring, rustls's own, by name for the digest of a channel binding
(`server_end_point`), its version the one rustls resolves -- rcgen
to test, and nothing else, and no other crate takes a crate from outside
the workspace because TLS now does. `tools/deps_check.py`, in CI's fmt
job, fails a change that breaks either: a crate but `fennec-tls` and
`fennec-bench` naming a crate from outside the workspace, of any kind;
`fennec-tls` naming one beyond its four; `fennec-tls` taken other than
optional behind `tls`; the trees of `fennec-core`, `fennec-ql`,
`fennec-abi`, `fennec-wasm` and `fennec-ffi`, every feature on, reaching
outside the workspace or `fennec-tls`; or `fennec-tls`'s own tree, normal
and build edges as Cargo.lock resolves them for the shipped targets,
differing from `TLS_TREE`, its sixteen crates by name and version, or a target's own tree from that and `TLS_EXTRA`'s: ring's `windows-sys` crates are allowed in `aarch64-pc-windows-msvc`'s tree alone. Naming
only the two direct dependencies held nothing: a rustls feature turned on
(`aws-lc-rs`, `brotli`) or a `cargo update` brings crates in, or moves
them, without a line of any Cargo.toml changing, so the check fails and
says to review the crate and write the list again. Not `cargo deny`: a
dependency of its own, for the one question asked. A change that would
take another dependency anywhere argues its case first, as this one did.

**A week's cooldown.** `.cargo/config.toml` sets `[registry]
global-min-publish-age = "7 days"` (stable since Cargo 1.100.0): a `cargo
update` takes no release published within the week, the newest old enough
instead -- under it the dry run held `zeroize` at 1.9.1 where 1.9.2 was 4
days old -- since a compromised release of a crate is usually found and
pulled within days, and these crates come in only by an update. It bounds
resolution alone: every version Cargo.lock holds builds as it is, a lock of
versions younger than the bound included, and `deps_check.py` reads the
same tree.

**Build scripts.** Three crates of that tree run one: ring's compiles its
C and assembly, libc's and rustls's probe the compiler.
`tools/image-cargo.sh`, which builds the images' binaries and holds each
to the bytes of the build context, takes a workspace crate's build script
-- fennec-http's, which gzips fennec studio's files -- only as it holds
the script's runs too (what one reads cargo tracks by mtime alone): the
script leaves a copy of every file it read in `OUT_DIR/read/`, and each run
is held to the context file by file
([http.md](http.md#the-studios-files-as-gzip)). It takes a crates.io one
only by name and version -- `ring@0.17.14`, `rustls@0.23.46`,
`libc@0.2.189` -- each read first and found to read only its own files,
which Cargo.lock's checksum fixes, and the environment, which cargo tracks
by value. Taking every registry crate's, as the first cut did, would run
at the build whatever a new dependency or version brought, read by no one.
Bumping one means reading its `build.rs` at the new version and writing
the version there; `deploy/test/image_cargo.py` (`make deploy-check`)
holds libc's taken at its version and refused at another, and a
workspace script's run kept from other bytes refused.

### The bucket client

`crates/fennec-bucket` is the S3 client an archive writes a bucket with,
the first track of the archive to S3-compatible buckets: SigV4, requests
over connections kept alive and bounded in time, the retry rule, a
multipart writer, ListObjectsV2, the probe of a store's conditional writes,
and `fennec_http::objects::Objects` for a `Bucket` -- with a stand-in S3
server behind its `stand-in` feature, for the tests of what writes and
reads a bucket. `fennec-server` has linked it since 13 December, for the archive's moves
to buckets (`--archive-to s3://`).

**What it takes.** fennec-http alone -- `crypto` for SHA-256, HMAC and the
wiped `Secret`, `dial` for a name looked up within a bound and HTTPS by its
URL -- and TLS by fennec-http's `tls` feature, as every dial of the process
takes it. `tools/deps_check.py`'s `WITHIN` holds it there: a normal or
build dependency on another crate of the workspace fails, and so does a
dev dependency but the one on itself its tests name to turn `stand-in` on
(Cargo takes a crate naming itself so; a plain `cargo test --workspace`
then builds its tests with the stand-in, and no binary linking the crate
does). It holds no unsafe code (`#![forbid(unsafe_code)]`,
`tools/unsafe_count.py`'s row of zeros). Built at `opt-level = "z"` in the
release and `cli` profiles (`[profile.release.package.fennec-bucket]`): it
waits on the network, a PUT a round trip of milliseconds where its
signing is microseconds.

**What it would cost.** Measured on 13 December 2026 (aarch64-apple-darwin,
the release profile, sections summed as the design's appendix sums them:
`__text`, `__const`, `__cstring`, `__eh_frame`, `__unwind_info`,
`__gcc_except_tab`), in a scratch copy of the tree outside it, every call
of the client -- the probe and each of `Objects`' through a `&dyn Objects`
-- reached from `fennec-server`'s `main` behind an environment variable
nobody sets: **+76 304 bytes** (`__text` +59 520; the stripped file 7 240 592 ->
7 323 664, in 16 KiB pages), against 7 108 609 of `main`'s server. Built at
opt-level 3 instead it was +104 100 (before the trim below, which took
4 564 off the opt-level-z build): `z` is 22% less. Of the text, 36 KB is
the client's own functions (`Bucket::once`, a request signed, sent and
read, 8.9 KB of them), 20 KB what LTO inlined of it into `main` -- the
address's and the credentials' reading, the endpoint, the probe -- and the
rest unwinding tables and the messages' text. The design estimated 16 to
20 KB for this client at `z` from a scratch client of a request at a time;
this one adds the retry loop and its backoff, a read going on by its
range, the multipart writer and its abort, the listings' checks and their
pages, the probe, the clock's correction, the time bound on every read and
write, and errors reduced to their code -- about four times the bytes, all
of it what the design asks of Track A. Trimmed before it was measured
again: a query's pairs sorted by hand rather than by the standard library's
stable sort (3.2 KB of sorting code for at most five pairs), and the
messages written through two helpers rather than a `format!` each. The server links none of it in this change, so
no budget moves.

**Addresses.** `s3://<bucket>[/<prefix>]`, every key of the archive under
`<prefix>/`: the `Objects` keys are the archive's, the prefix put before
each and taken off each key a listing names. A bucket is 3 to 63 of
`a-z`, `0-9`, `.` and `-`; a prefix has no empty part. A named endpoint --
`--s3-endpoint`, else `AWS_ENDPOINT_URL_S3`, else `AWS_ENDPOINT_URL` -- is
addressed path-style, `<endpoint>/<bucket>/<key>`, and dialed as written
(`dial::split_url`): HTTPS where it says `https://`, plain HTTP only where
it says `http://`, which a request says once in the log where the host is
not this machine, and never with a session token, which travels in a
header -- that start is refused. This machine is a loopback address or the
name `localhost`, which is then dialed only at the loopback addresses its
lookup gives, refused unsent where it gives none (`wire::connect_within`):
taken by its text alone until an outside review (20 December 2026), a hosts
file or a resolver mapping it elsewhere would have had the token cross the
network in the clear (the owner's decisions of 13 December:
plain HTTP to a named endpoint beyond loopback allowed and said; path-style
for every custom endpoint). Without one, AWS's own endpoint, virtual-host,
HTTPS, in `AWS_REGION`'s region (else `AWS_DEFAULT_REGION`'s; neither is
refused by name, a bucket named with a dot too, whose host no AWS
certificate names). A named endpoint with no region signs for `us-east-1`,
which R2 reads as `auto`. The `Host` a request names leaves out the
scheme's own port, as the SDKs send it.

**Credentials.** `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and
`AWS_SESSION_TOKEN`, a variable set and empty taken as unset. The secret and the token are
`crypto::Secret`s, which print `Secret(..)` and wipe themselves; a
`Credentials` and a `Bucket` print neither. The day's signing key is
derived on the stack -- `"AWS4" + secret` in a block-sized array, or its
hash where the secret is longer than a block -- each step wiped as the
next is made, and kept for the day as an `HmacKey`, whose states wipe
themselves (`sign::signing_key`; noted where each was wiped in a test
build, `the_signing_keys_steps_are_wiped`). A request's head, which holds
the token, is built into one buffer made with room for all of it and
wiped, its whole capacity, once sent or failed (`wire::send`,
`a_heads_bytes_are_wiped_once_sent`). An error answer is reduced to its
`<Code>` and `<Message>`, each cut to 512 characters and the message shown
as a peer's words are (`replication::peer_words_within`, 200 of them):
never its `<StringToSign>` or `<CanonicalRequest>`, which AWS echoes on a
`SignatureDoesNotMatch` and which carry the token's header -- the stand-in
echoes them as AWS does, and `tests/secrets.rs` runs every error path
with a secret and a token of marker bytes, neither found in any error,
log line or `Debug`. The body is scrubbed of both before any of it is cut
(`scrubbed`): a run beginning with a secret's first 12 bytes and going on
as the secret does, whole or cut short by the store, is written
`(a secret)`. A refusal's body is scrubbed as it comes (`Bucket::once`) of
the pair its call signed with, which a call keeps for every try, and again
of the two the bucket holds where it is made an error: scrubbed of the
held pairs alone, an answer coming after two refreshes found its own in
neither (an outside review, 20 December 2026). A store answering `400 InvalidRequest` with the request's
headers in its `<Message>` put the token into `fennec-server`'s log as its
start was refused (found in review of the server's home in a bucket); cut
at 200 characters first, a long token's start would have gone all the
same (`a_stores_echo_of_a_secret_is_taken_out`). It copies the body only
where a secret is in it, on an error's path alone.

**The container's credentials** (`container.rs`; the owner's answer to the
design's question 5, 13 December 2026). Where neither half of a key pair is
set, `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` (a path on ECS's agent,
`http://169.254.170.2`) or `AWS_CONTAINER_CREDENTIALS_FULL_URI` names where
a GET answers a pair, a token and an `Expiration`, sent as its
`Authorization` what the file `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`
names holds, read again at every fetch, else
`AWS_CONTAINER_AUTHORIZATION_TOKEN` -- the order the AWS SDKs read them
in. EKS Pod Identity names its agent (`169.254.170.23`) and the file
alone, which the kubelet rotates in place: until the review's second
round (19 December 2026) the file was not read and every fetch there was
refused. It is read before a byte is sent, into a buffer made once to
16 KiB and wiped after, its ends' white space taken off; one missing,
empty, past its bound or holding a byte no header may fails the fetch by
the variable's name, the token never said. Plain HTTP is taken only to
the agent's addresses (`169.254.170.2`, `169.254.170.23`, `fd00:ec2::23`)
or loopback, as the SDKs take it, the name `localhost` dialed only at the
loopback addresses its lookup gives; any other host only over `https://`.
A fetch is one bound, 5 s, its dial -- the lookup, every address and the
handshake as a whole (`wire::connect_within`) -- and its answer within it
however the endpoint trickles (`wire::Timed`), its body held to 16 KiB by its length
before a byte is read or as its chunks come, and it is never sent again
inside a request: one that fails is handed back at once, a refusal the
caller sees, and the next request asks no sooner than 10 s on -- a
container endpoint down can hold a call no longer than one fetch. The
pair is asked for again once within five minutes of its expiry, a fetch
made by one request while the others wait for it, the day's signing key
made again with it (keyed by the fetch's count); while a refresh fails and
the pair held has not expired, it signs on, said in the log. An answer
that expired already is a failure, judged by the clock read once it came:
read before the fetch, a pair that expired while it was asked for was
signed with, and the store refused it (an outside review, 20 December
2026). EC2's IMDSv2 and STS's web identity are
not read: the owner did not ask for them, and every platform the design
names injects a pair or runs the container agent.

The answer is a hostile peer's JSON, read by a reader of its own rather
than fennec-core's: the core's builds each string by pushing, so a secret's
text would grow through copies freed unwiped, where this one decodes a
string into a text made once to its raw length -- a decoded string is never
longer -- and hands it to a `Secret`, wiping it on a refusal part way. The
answer is read through a buffer of its own wiped as it drops (a
`BufReader`'s is freed as it is), into one made to 16 KiB and wiped after.
It takes an object of members, each field read a string said once,
escapes and surrogate pairs undone, every other member's value passed over
within 32 levels of nesting, its brackets matched, nothing after the
object; an `Expiration` is `YYYY-MM-DDTHH:MM:SS`, a fraction and `Z` or
`+00:00`, its day held to its month. A refusal names the field and what is
wrong, never a byte of the answer, and the endpoint is named by its host
and port alone -- its path names the task. Its arithmetic is checked
(`deny(clippy::arithmetic_side_effects)`), and it is the `bucket_credentials`
fuzz target. `tests/container.rs` holds it against a stand-in of the
agent: the pair signs, asked again within five minutes of its expiry and
not before; a `500`, an answer past its size, no JSON, no secret, a field
given twice, an expired pair, an unframed body, an endpoint silent or
trickling, each refused within the bound and asked once, nothing written;
and no secret, token or path of it in an error, a log line or a `Debug`.

**Every request bounded in time.** A connection within 5 s as a whole --
its lookup, every address it gives tried in what is left, and the handshake
in what is left then (`wire::connect_within`): `dial::connect` gives each
step the bound afresh, which held a dial of a name of n silent addresses 5 +
5n + 5 s, past what `root::SETTLED` sums, until an outside review (20
December 2026); a request within 10 s and a second
more for every 256 KiB it sends or receives, a completed upload credited
with its object's bytes, which the store assembles -- each read and write
given the socket timeout of what is left, so a store trickling a byte at a
time is cut at the bound.

**The retry rule.** A request is sent again only where it cannot have run
or may run twice, which is every call the client makes:

| Call | Sent again because |
|---|---|
| GET, HEAD, ListObjectsV2, ListMultipartUploads | a read: it cannot have changed anything |
| DELETE, an upload aborted | it may run twice: the second finds nothing |
| UploadPart | it may run twice: the same number, the same bytes |
| PUT, `If-None-Match: *` | it may run twice: a `412` is read by a HEAD of `x-amz-meta-fennec-sum`, the body's SHA-256 the signature already computed -- ours where equal, another writer's where not |
| CreateMultipartUpload | it may run twice: an upload begun twice leaves one in progress, which `abort_uploads` takes away (R2 too, after 7 days) |
| CompleteMultipartUpload, `If-None-Match: *` | it may run twice: a `412`, a `404 NoSuchUpload` where an earlier try ended the upload, or a `409 ConditionalRequestConflict` where one races it, is read by a HEAD of `x-amz-meta-fennec-upload` |

It is sent again after the store's failure -- a `500`, `502`, `503` or
`504`, a `429` (R2's answer to a create-only PUT racing others for its
key, measured on 13 December 2026: the write did not run), a connection
reset or closed, a timeout -- with full jitter under a
bound doubling from 2 s to 30 s (AWS's advice for a throttled request),
`Retry-After` -- seconds, or a date taken from the answer's own `Date` --
waited out where it asks longer, up to that longest backoff, 30 s: a
longer ask would spend the patience at once, where a few tries 30 s
apart may meet the store's end of its throttling. Each try goes on a new
connection and a fresh lookup, until the bucket's patience (120 s unless
told) is spent, the error then saying how many tries it took -- counted
from before the call waits for its credentials, so a container's fetch,
or a queue of them, is the call's patience and no wait beside it (an
outside review, 20 December 2026), and a call whose wait spent the
patience sends nothing (`Tries::first`): held only before a try sent
again, its first try went out however late (the review's second round). A refusal whose body has
neither a length nor chunks -- a proxy's error page in front of a store,
HAProxy's `503`, its end the connection's close -- is judged by its
status alone, its body never read and its connection never reused: a
`503` so framed waits its backoff as any `503` does, where refusing the
framing would have failed the call at once. A `2xx` so framed is still
refused, its body being what the request asked for. A `409
ConditionalRequestConflict` on a PUT is sent again; at a completion it is
read by the upload's label as a `412` is -- ours where an earlier try
landed, the likely race on a key of one writer, and the caller's
otherwise, to begin anew. Until an outside review (20 December 2026) a
completion's `409` failed a landed upload's call, and no test sent a
`409` at all. A `400 RequestTimeout` -- S3 stopped
reading the request before its body ended, so it did not run -- is sent
again with backoff, as the AWS SDKs take it (found in the review's second
round, 19 December 2026: a part's 16 MiB on a slow link failed the
upload's call at once). Never sent again: an answer of the store's own --
a `403`, a `404`, any other `400`, a `301`, whose redirect is never
followed and whose `x-amz-bucket-region` the error names -- nor an answer
the client refuses (a head or a body past its bounds, XML that does not
read), nor a failure of the caller's own writer. Two are sent again at
once, once a call: a request on a connection kept alive that the store had
closed before a byte of its answer came -- a timeout is not that, but the
store's slowness, and waits its backoff rather than spend a second bound
at once; a connection is looked at before it is taken again
(`dial::Stream::peer`, as the router's and the MCP bridge's pools do) and
only one its store said nothing on is, so this is a close racing the
request -- and one the store refused as
`RequestTimeTooSkewed`, after the client takes the store's `Date` as its
clock's offset, signs with it and says once in the log how far off the
clock is -- a HEAD's `403`, which has no body to name the skew, counts as
one where its `Date` is five minutes from the clock signed with, as the
SDKs read it. A read cut off goes on from where it was, by its range,
held to the same object by its ETag (`If-Match`) and its length: the
rest's head is judged before a byte of its body reaches the caller's
writer (`fits`), whether it then comes whole or is cut again -- a `206`
from the cut to the object's end, its `Content-Length` that range's, its
total the one held, its ETag, where it names one, the one `If-Match`
held it to -- and chunks must bring it to that end; from the object's
start only a `200` is. Over HTTPS a cut reads as a plain one does: a TCP
end with no `close_notify`, between records or inside one, is rustls's
`UnexpectedEof`, gone on from, and a record changed in flight its
`InvalidData`, refused -- held across rustls's versions by fennec-tls's
`a_cut_with_no_close_notify_is_unexpected_eof_never_invalid_data`; a
bucket test through a TLS relay would have the crate's own tests take
`tls` and fennec-tls for what that one test holds. A `206` short of the
end passed as the whole object, and a `200` or a `206` from elsewhere,
cut off, had its bytes counted and read on from, until an outside
review (20 December 2026); any other `2xx`, a transforming proxy's `203`,
did so too until its second round (21 December). A first answer in chunks
names no length: the rest is held to the first `206`'s total. Chunks cut
after their last data byte -- in the line of the zero-size chunk or its
trailers -- go on from the object's length, where a `416` naming it
(`Content-Range: bytes */<length>`, which RFC 9110 asks of a store and
does not oblige) is the read whole, `If-Match` judged before `Range`. A
try that moved the read on by 64 KiB at the least (`RENEWS`) starts the
patience and the backoff again: the patience is for a store that does
not answer, and a large image's restore over a slow link, cut once after
streaming for longer, was given up on at that cut. One that moved it
less starts nothing: renewed by any byte, a store cutting every try
after one held a read a try's bound and a backoff for each of its bytes,
a fence's slot read of a kilobyte for hours where its client is bounded
to a lease's renewal (the review's second round); one cutting every try
past 64 KiB holds the read a try for each 64 KiB of it. The caller's writer
interrupted is written again, never a failure of its own; one taking
none of a write is, handed back at once rather than asking the store
for its patience. A connection is kept for the next request only where
nothing was read past its answer's end and no `204` named a body it did
not send: bytes a store wrote past its framing, a second answer among
them, would be the next request's answer -- a create-only PUT reading a
stray `200` as created.

**Multipart.** Above 16 MiB an object goes in parts of
`max(16 MiB, ceil(len / 9 000))` rounded up to a MiB, every part the same
but the last (R2's rule) and fewer than 10 000 of them (AWS's and R2's),
up to S3's 5 TiB; one part buffered at a time, its room asked with
`try_reserve_exact`, put before the next is filled. The completion is
create-only and its `200` read to its end: AWS may answer `200` and put an
`<Error>` in the body, which is sent again where it is `InternalError`,
`SlowDown` or `ServiceUnavailable` and an error otherwise. A completion
refused or failed aborts its upload, and an abort that fails -- the store
down, the credentials lapsed -- is said in the log with its own error, the
call's own error the one handed back: the upload is storage alone, left
to a line's next sweep of its earlier generations, R2's seven days or an
AWS lifecycle rule (`AbortIncompleteMultipartUpload`), a backup's object
to those two alone. `abort_uploads` tries every stale upload it lists, an
abort the store refuses counted, and is then an error naming how many were
left and the first one's error: it stopped at the first, every upload
after it left unsaid, until an outside review (20 December 2026). An
abort that got no answer -- the store failing for the whole patience, no
credentials -- ends the walk, said the same way: each upload after it
would spend a patience more, five stale ones ten minutes of a takeover or
a home's begin waiting on the sweep (its second round). A completion's
`2xx` body is scrubbed of the pair its call signed with as a refusal's
is, since an `<Error>` in it becomes the call's error. **Where the code differs from the
design:** the design reads a refused create by `x-amz-meta-fennec-sum`,
but a multipart object's metadata is fixed when its upload begins, before
its bytes are known; so an upload is begun with a random label
(`x-amz-meta-fennec-upload`, 128 bits), which becomes the object's, and a
refused completion is read by it. So above 16 MiB `Ours` is the call's
own upload, landed and its answer lost, and a key there before the call
is `Theirs` whatever it holds, the same bytes a later call sends again
among them -- the trait says so (`Objects::create_with`), for a store in
memory to answer as a bucket does. Neither way out was taken: a label a
resend repeats would have to come from the bytes, which an image streamed
once off its pair gives only after the upload has begun, or from the
caller, which would call two different bodies one; and reading the object
back to hash it is a download of its size. A caller sends a body past
16 MiB again under a key of its own -- an image's key names its
generation, its change and its time -- or reads it back to judge it.

**The probe.** `Bucket::probe` creates `.probe-<random>` twice with
`If-None-Match: *` and deletes it: `200` then `412` passes; a second
`200` -- the header ignored -- or a refusal of the header stops a writer
in the store's words. It cannot show that a store checks and writes in one
step under concurrency, which the docs say per store.

**Its parsers.** fennec-http's `http/answer.rs` frames an answer, a
reader of its own so the MCP bridge and the router can share it, which
cannot reach fennec-bucket (an answer's head, held to 16 KiB and 100
fields, a `1xx` before it read past within them; a `101`, a folded
line, a field's name that is no token, two
lengths unlike, a length beside chunks, chunks named twice or in
HTTP/1.0 and a coding other than `chunked` refused, a `close` in any
`Connection` field winning; a body by its length or its chunks, refused
once it would pass the most its caller takes, by its length before a
byte of it is read; never to the connection's close; chunks read as the
server reads a request's -- a size its hex digits, then nothing or
extensions after whitespace and a `;` with no control byte, every
framing line in CRLF with no other CR, trailers fields -- and a chunked
body's extensions and trailers held to 16 KiB together, refused past it
naming the bound: one-byte chunks each carrying a kilobyte of extension
read a thousand times the body's bound off the wire, the request's time
growing with them). fennec-bucket's `answer.rs` keeps the fields an S3
client reads, each held to a length of its own (an ETag, a sum, an
upload's label, `Date`, `Retry-After` as seconds or a date, a range, a
`416`'s length, a bucket's region). The two of them, and
`xml.rs` (a page held to 4 MiB and 1 000 entries and to saying whether it
is the last, one that is not to naming where the next starts -- a page of
uploads both its key and its upload id; each key or upload id listed to
1 024 bytes and no control character, each key inside the prefix, a
listing's keys each after the key before it; text with XML's entities and
character references, a reference's digits alone -- `&#+65;` was read
as `A` until the review's second round -- and every character one XML
allows, anything else refused; an error's code a word),
deny `clippy::arithmetic_side_effects` at their tops
([conventions.md](conventions.md#arithmetic)), and are fuzzed:
`bucket_answer` and `bucket_xml` ([conventions.md](conventions.md#fuzzing)).
A listing walked is held to 4 M keys and to a continuation that moves --
no page it read named again as a next (`Pages`: the page asked for at
once, any other by Brent's cycle finding, one name kept and kept anew
at each power of two, so a loop is found within three times the longer
of its length and the pages before it), and as many pages that hold
nothing and name a next as keys (`EMPTY_PAGES_MOST`): a page of keys
moves past the last, but pages of none naming one another, two tokens in
turn, were walked for ever (found in the review's second round, 19
December 2026). Its first bound, a thousand such pages in a row, was
wrong: a versioned bucket's delete markers make an honest store answer
such pages, S3 does not say how many markers a page moves past, and an
archive's prune leaves a run of them at the head of its segments that
grows at each prune -- in the bucket the docs advise for an archive --
so prune, restore and verify of an old archive would have been refused;
a loop is now refused as soon as a name comes back, and only a store
naming a new page for ever meets the count; a listing of uploads is
walked under the same bounds. A listing of keys is held to byte order
across its pages too: R2 lists a key after a longer one it
begins where the longer one's next byte is at or below `9` (measured 14
December 2026), and that listing is refused, never read in R2's order --
a line writes no such pair, so R2's listing of a line is in byte order
([replication.md](replication.md#an-archive-in-a-bucket)). A listing of
uploads is held to its prefix, its size and the walk's bounds, not to
order: each upload is judged by its key alone -- under the root, an older
generation's, aborted by its id and never deleted -- and AWS lists a
key's uploads in the order they began where the stand-in lists them by
id, so a check of their order would refuse AWS's; uploads listed out of
order, or markers that go back, have the walk list again within its
bounds, and an upload aborted twice is answered 404, taken as done.

**What a page must say** (an outside review, 20 December 2026). A page
that left `<IsTruncated>` out was read as the last: S3 writes it on every
page, but a store that did not would cut a restore's listing of a line,
or a node root's of its lines, at its first thousand keys without a
word, and restore an older state. It is refused, as a value other than
`true` or `false` was. A page of uploads cut short that names no upload
id to go on from was sent on with an empty marker, which a store reads
as none -- the page's last key's later uploads skipped -- or as given,
every upload of that key listed and aborted again; it is refused, as a
missing key marker was, so a store that never sends it has its uploads
left for its own lifecycle rule rather than half cleaned. A key or an
upload id listed holding a control character -- `&#1;`, `&#10;` or a raw
escape -- is refused, as `Bucket::full` refuses a key the client writes:
XML allows a tab, a line feed and a carriage return, and a key a line's
reader refused went into the error by name, and on into the log, where a
line feed forged a line; a reference to a character XML does not allow
(`&#1;`, `&#xFFFE;`) is refused wherever text is read, as `&#0;` was.
Each has an `xml.rs` test and a `bucket_xml` seed. SeaweedFS 4.57 sends
every field these ask for (20 December 2026, by `curl` and by
`a_listing_crosses_its_pages`): `<IsTruncated>` on both listings, a
`<NextContinuationToken>` and, on a page of uploads cut short, both
markers, the id one naming the upload after which the key's next comes.
R2's page of uploads cut short is not yet seen; a store that left the id
marker out would have its cleanup refused. SeaweedFS answers a listing of
uploads that asks no number with up to 10 000 (`<MaxUploads>10000`),
past the 1 000 a page is held to, so more than 1 000 uploads under one
prefix there would have the cleanup refused too; the client asks
`max-uploads` only where told (`Bucket::page_size`) until R2 is seen to
take it.

**The stand-in.** `src/stand_in.rs`, behind `stand-in`, and its example
binary (`examples/stand_in.rs`: port 0 of the loopback address, `listening
on: http://<address>` on stderr, the key pair in `AWS_*`). Path-style PUT,
GET with a range, HEAD, DELETE, ListObjectsV2 (`prefix`, `start-after`,
`continuation-token`, `max-keys`, its page size settable to test the
pages; in R2's order unless a test asks for bytes, `StandIn::list_in`), the
multipart calls and ListMultipartUploads (`prefix`, `key-marker`,
`upload-id-marker`, `max-uploads`, a key's uploads by id) -- each part but the
last at least 5 MiB and the same size, as S3 and R2 hold them --
`If-None-Match: *` on a PUT and a completion, `If-Match` (412, 404 on a
missing key), user metadata. Every signature is checked from the bytes as
they came, by code of its own -- the path decoded and encoded again, the
query taken apart and sorted, the headers the request says it signed read
off the wire, every `x-amz-` header held to have been signed, the payload
held to its hash, the key derived again -- and compared with
`crypto::ct_eq`, the token too; past 15 minutes of its clock a request is
refused `RequestTimeTooSkewed`, its `Date` the stand-in's. A test sets
faults through its handle: a write landed and its connection closed
unanswered, a connection closed before anything landed, a read cut off
after so many bytes, a status for the next requests, a request held at a
gate and then served or hung until the gate opens, by method, key, query
or access key, a write slowed to a rate, a completed upload's `200` holding
an `<Error>`, a proxy's refusal whose page runs to the connection's
close, a store ignoring `If-None-Match`, `If-Match` on a missing key
writing it (MinIO's measured answer), a listing out of order, outside its
prefix, of a size of 2^60, naming its own page as the next, or chunked
without end.

**Tests.** `src/sign.rs` holds the signer to `sigv4_vectors.txt`: 24
cases of AWS's SigV4 suite as botocore carries it (those whose path needs
no normalization, which S3 never does, a session token's among them) and
S3's four worked examples (a GET with a range, a PUT, a subresource, a
listing), each canonical request, string to sign and `Authorization`;
the canonical request is also hashed as the client builds it. The
crate's `tests/` run every call against the stand-in, the retry rule
against its faults, conditional creates (`Created`, `Ours`, `Theirs`),
multipart with its `200` holding an `<Error>`, the hostile listings and
the secrets; `tests/store.rs` runs every call against a real store named by
`FENNEC_BUCKET_URL` and `FENNEC_BUCKET_ENDPOINT`, ignored unless asked for
-- run on 13 December 2026 against SeaweedFS (`chrislusf/seaweedfs`) in
Docker, its own local key pair, on a port Docker picked: the probe, every
call and a three-part object passed -- `a_create_only_race_has_one_winner`
holds a store's conditional create to one winner among eight racers, 25
rounds, and `a_listing_crosses_its_pages` lists keys and uploads across a
store's pages: a bucket told a page size (`Bucket::page_size`) asks for
it, `max-keys` and `max-uploads`, so seven keys and six uploads cross
pages of two by the store's own tokens and markers, where every other
test lists less than a page (untold, it asks for 1 000 keys and no number
of uploads, S3's 1 000; `client.rs` holds the knob to the stand-in). They
are the four ignored tests `tools/skips-allowlist.json` counts
for the crate, on Linux and macOS alike, run weekly against SeaweedFS by
`s3-compat.yml` with the bucket tests of the server and the shell
([durability.md](durability.md#where-each-guarantee-is-held)).

### The archive crate

`crates/fennec-archive` holds the archive and the seal: `archive.rs` (an
archive in a directory -- its writer, images, segments and history,
`verify`, `prune` and the restore), `node_archive.rs` (a node's tenants
archived over one stream), `seal.rs` (sealed archives and backups) and
`bucket_line.rs` with `bucket_line/` (a line in a bucket: its keys,
records, fence, writer, reader and prune). Until 14 December 2026 they were
fennec-http's, which the release profile builds at `opt-level = 3` for the
request path around them; the S3 archive design's open question 13 moved
them into a crate the release and `cli` profiles build at `opt-level =
"z"` (`[profile.release.package.fennec-archive]`), as fennec-bucket is:
an archive waits on a disk or a bucket, and no request or write runs it
but the fence of a server whose home is a bucket, which reads atomics
against the clock and builds as it did at 3 ([what it costs](#the-archive-crate)).

**Where it sits.** Above fennec-http, beside fennec-bucket: it follows
fennec-http's replication stream (`replication::Upstream`, `Receiver`,
`Message` and the message readers), seals with its `crypto`, writes a
bucket through `objects::Objects`, measures a lease by `lease::Moment` and
dials by `dial`. No code of fennec-http called the moved files but
`node_archive.rs`, which moved with them, so nothing needed a seam: what
the archive takes from fennec-http was widened from `pub(crate)` to `pub`
-- the stream's bounds (`MESSAGE`, `LONGEST`, `SHORT`, `SILENCE`,
`VERSION`) and readers (`past_head`, `read_kind`, `kind_head`, `u64_at`,
`taken_of`, `passed_over`, `connect`), `Upstream`'s address
and token, `Moment`'s clock and `conn::open_to` -- and nothing else.
`fennec-server` (`--archive-to`, `--restore-from`), the shell (its
`backup` feature) and the fuzzer link it. `tools/deps_check.py`'s `ABOVE`
holds the direction: fennec-http and every crate beneath it name it as a
dev dependency at most. fennec-http's tests do, for those that archive
what it serves -- the modes of a server's files, a primary's bad bytes
refused by an archiver, the heap an archive's image takes, a sealing key's
wipe, the replica benchmark's archive and restore -- as fennec-core's
tests take fennec-ql. The replica benchmark (`examples/replica.rs`) is
built by the night over its base's tree too, where the archive was
`fennec_http::archive`: it names the crate by fennec-http's
`archive-crate` feature, which compiles nothing and which fennec-http's
dev dependency on itself turns on, so the one file builds on both sides.

**Its tests.** The archive's own moved with it, one binary
(`tests/archive.rs`, `bucket_line.rs`, `node_archive.rs`, `compat.rs` and
the sealed fixtures of 0.2.0 and version 2), the fuzz targets naming
`fennec_archive`. Its lib tests reach fennec-http's lib-test seams -- the
system's randomness given or refused on a thread, a wipe's notes, the
allocator that reads each block let go, `Feed::push_durable` -- through
fennec-http's `test-seams` feature, which only its dev dependency names
and `tools/release_features_check.py` holds out of every command that
makes a binary; the allocator is installed at its root under `cfg(test)`,
as fennec-http's lib tests install it.

**What it won** (14 December 2026). CI's build job measures the x86_64
musl release `fennec-server` at 9 124 688 bytes against main's 9 161 552
at 9b8a1840: **36 864 fewer** (-0.40%). Its size job, by section and
crate from the build that keeps its symbols: the code -59 200 bytes --
the archive's own -71 706 (fennec-http's -196 488, fennec-archive's
+124 782, its code at `z` 36% smaller) and +12 506 of generic code each
crate now instantiates for itself (`core` +4 260, `alloc` +3 717,
`fennec_server` +3 024, `hashbrown`, `std` and fennec-core the rest) --
and the rest of the file +26 432 (`.eh_frame` +19 240, `.eh_frame_hdr`
+3 352, `.gcc_except_table` +1 404, relocations and `.data.rel.ro`
+3 936, padding -1 500; the job strips by `strip --strip-all`, so its
file reads -32 768): at `z` fewer calls are inlined, and each function
left whole has its own unwinding entry. On aarch64-apple-darwin (`size -m`, the six
sections the design's appendix A.7 sums) the stripped server is 48 448
bytes smaller (7 721 264 -> 7 672 816; `__text` -46 720, the sections
-43 894), Apple's compact unwinding costing a function four bytes; on
aarch64 Linux musl (`rust:1.100.0-alpine`) its sections sum 5 668 fewer
(`.text` -36 800, the unwinding tables +29 716, `.data.rel.ro` +1 416). The design estimated
50 to 55 KB from fennec-http built whole at `z` (A.7), which counted
neither the tables nor the generic code a crate boundary copies.

The shell gains nothing: the `cli` profile built fennec-http, and the
archive in it, at `z` already. The boundary costs it 4 096 bytes on x86_64
(CI's build job: 5 458 928 -> 5 463 024; its code +4 608: fennec-archive's
+159 142 against fennec-http's -156 713, the rest generic copies), 16 560
on aarch64-apple-darwin (4 118 112 -> 4 134 672, a 16 KiB page; `__text`
+4 928). Its `tools/size-budgets.json` entry stays as it was, CI's
figure 0.23% over it, within the 1% the job and `site/build.py` allow.

**What it costs.** Nothing on a request or a write. A server whose home
is a bucket asks the fence at every request and as each block lands
(fennec-server's `bucket_home::Gate`, whose `Home` checks call the
fence's `writes_open`, `reads_open` and `answers_open`, and the engine's
fence as a block lands): a put four checks, a read two. Inlined from
fennec-archive, they first converted a moment through a `Duration`,
which at 3 folded away and at `z` kept its division by 10^9 and the
multiplication back -- 13 instructions a check, Gate's `writes` 30 -> 43,
`reads` 27 -> 40 and `answers` 24 -> 37 on aarch64-apple-darwin (the
release build with its symbols, counted to the first `ret`), about 52 a
put, 0.4% of the 12 363 the gate counts for `http-put`; the gate has no
bucket-home workload and did not see it. `Moment::nanos` and `from_nanos` make the conversion
a field read, and the three are 30, 27 and 24 again, the base's. The
rest: `tools/perf_gate.py
run --base origin/main --runs 5` in Docker (`rust:1.100.0-bookworm`,
aarch64, valgrind) reads every workload within +/-0.04% of the base's
instructions an op but `core-near-filtered` (-0.38%, its runs' spread
3.6%), heap bytes an op +0.00% throughout, every index's memory +0.00%:
fennec-http's code is the code it was, the gate's program links none of
the archive. `make instr-compare` (fennec-http's `replays`, 8 identities
of each build, 7 rounds, macOS arm64) reads a `put` at 21 354.3
instructions an op at the base and 21 314.0 here (standard errors 28.5
and 24.1), a keyed one at 65 813.3 and 65 769.8 (39.7 and 52.7). A durable write's answer (`rust:1.100.0-alpine`,
`--cpus=3`, release, `--sync always`, one client over keep-alive, 5 000
puts after 500, the sides alternated) moved by nothing the machine's
noise does not move more: on a tmpfs, 15 rounds, with `--archive-to
<dir>` p50 281.1 µs at 3 and 276.6 at `z` (medians of the rounds, -1.6%),
p99 503.4 and 498.8 (-0.9%), where without an archive, the same code on
both sides, they read -4.2% and +6.7%; on the container's disk, two runs
of 5 and 7 rounds while other containers wrote, every figure spread over
twice its median either way. The archive's thread is no part of a
write's answer -- a directory archive fences nothing -- and the gate holds
the code a write runs.

The archive's own code is slower per record at `z`, where its records are
small. Counted under callgrind (`valgrind --tool=callgrind`, the release
profile's `fennec` of each side, so the archive at 3 against `z` as the
server builds it, one archive of each shape made by the base and read by
both): a restore of 200 000 rows in 400 blocks of 500 (172.6 MB) +0.02%
instructions, its `verify` +0.03%; of 30 000 one-row writes (1.0 MB) +7.09%
(79.6 to 85.2 million, about 190 instructions a record), its `verify`
+8.24%. At the replay rates #851 measured (500 000 one-row records a
second) that is about 0.1 µs a record, 2.5 s more for a
gigabyte of one-row writes that replays in about 36 s, where the fetch of
that gigabyte is what bounds a start. `fennec archive` following a server
through the 200 000-row load took 0.21 to 0.25 s of CPU at 3 and 0.24 to
0.31 at `z` (the medians of the two runs), 0.019 to 0.026 s and 0.026 to
0.030 through the 30 000 one-row writes: a few hundredths of a core over
loads of seconds, the archive's last byte written 0.1 to 0.4 s after the
load's end on both sides. `opt-level = "s"`, the alternative, halves the
cost a record (the one-row restore +3.74%, its `verify` +4.18%, counted
the same way) and wins fewer bytes. On x86_64 musl, the target the
budgets hold, built from a Mac as CI's build job builds it (`cargo build
--release --target x86_64-unknown-linux-musl -p fennec-server`, one
toolchain for the three, rust-lld linking and clang making ring's C, the
file's bytes): the base 9 106 880, `z` 9 076 672 (-30 208), `s` 9 087 808
(-19 072); `.text` -59 712 and -31 680, `.eh_frame` +19 240 and +9 080
-- what CI's size job read of `z`, to 512 bytes of the code and the byte
of the table. On aarch64 Linux musl `s`'s sections sum 6 864 more than
the base's, where `z`'s sum 5 668 fewer. So `z`: 11 136 bytes more of
every x86_64 server and image than `s` takes off, for about 90
instructions more a one-row record of a restore, which a fetch bounds.

**Not taken.** fennec-http at `opt-level = "z"` in the release profile,
which appendix A.7 of the design measured: it holds the server's request
path. A `bucket` feature: every budgeted server build would carry it, and
`make small` builds the shell without fennec-http at all. The bucket line
alone in a crate: its writer writes through the archive's (`Writes`) and
its reader restores through `Archive`, so the three move together.

## Limits

**Limits error, they do not truncate.** `near`, `match` and `fuse` rankings
cap at 10 000 rows (`limit + offset`), an expression tree at 512 levels, a
`lookup` chain at 8, an `in (get ...)` at 100 000 values and 4 levels and
an `in $n` parameter's list at the inner `get`'s 100 000 values
(`query::param_list`); all of them return a query error, because a
silently cut result is a wrong answer believed right. A `match` beside
`order`, `count` or an aggregate ranks nothing and keeps no ceiling of its
own: a count answers no rows, and a page put in order is held to what an
ordered `get` is ([text.md](text.md#match-as-a-filter)). A value past
its type's range is refused the same way: a whole float going into an
`int` at or past 2^63 either side -- `1e300`, a JSON integer past 64 bits
(read as the float it rounds to, `-9223372036854775809` exactly -2^63), a
`set`'s float result -- is a type error naming the field (`Value::coerce`,
`engine::in_field`), where `as` saturated it to `i64::MAX` and an `@hash`
lookup then found a row the scan does not, while a key looked up by the
float -2^63 is `i64::MIN` and by 2^63 none, as `=` finds them
(`Value::key_as`, [indexes.md](indexes.md#sorted)). A list's elements
too: an `[int]`'s, a `[float]`'s and a `[timestamp]`'s are read as written
and each held to its type as a scalar is, refused naming the field and the
element counted from 0 -- "field `xs`, element 2: an int is from ..." --
where they were the `f32`s of a vector, `[16777217]` stored as 16777216
and 2^63 as `i64::MAX` ([vector-search.md](vector-search.md#numbers-in)).
A float past an `f64`'s range is refused so too, by every reader -- JSON,
FennecQL, the query string, an import -- naming the number, where it was
and the range: `1e400` read as an infinity, which JSON writes as `null`,
and `1e-400` as 0 (`num::read_f64`,
[vector-search.md](vector-search.md#numbers-in), *Past the range,
refused*). A statement's `coalesce`s, `case`s, `greatest`s and `least`s of
two kinds are asked of 1 048 576 values together at most, before a row is read
([indexes.md](indexes.md#between-kinds)). Full table in
`site/content/docs/limits.html`.

*What a statement makes for one row out of values it was given or the row
holds is at most 16 MiB of memory* (`query::MAX_MADE`): the text a `+`
joins, a text with its marks, what a `set` writes into a row of the row's
own values. A
request's bytes add up; these multiply. `set t {s: s + s}` in a `/batch` 30
times over, 900 bytes, doubled 80 KB of text past the memory of any server,
`set t {m.a: m, m.b: m}` an object the same way, and a tag of 0.5 MB went
around each of 20 000 words -- each the process gone, for a token that may
write, or read, one row. Each is refused before it is made, in a write with
its block put back. A value a `put` or a `set` is given is as long as it
came, up to a document's 4 GiB, whatever hands it on: a parameter, a
literal, an upsert's `new.body` and SQL's `excluded.body`, `coalesce($1,
body)` -- what an expression makes is held past the bytes it was given
(`Calc::given`), or a sync of 17 MiB documents went in once and was refused
at its second run. Only what is computed from a row is held.
The bound is MongoDB's whole document rather than the 64 MiB a body may be,
since a row being written is held several times over -- the row as it was,
the value, the document, its record -- 0.4 GB at 64 MiB and 0.11 at 16. A
tag of `highlight()` or `snippet()`, and an ellipsis, is at most 1 024 bytes
(`MAX_TAG`): under the 16 MiB alone, a page of 1 000 rows made 16 GB.
Held by `made.rs`.

*Memory, not the bytes a value is written in* (`Value::held`, the one count
of both bounds). A value takes 32 bytes where it stands, whatever it holds,
an object's member its key's own 32 and the key's text besides; by their
lengths an empty text, list or object was 0 and a `null` 1. So `select $1
as x` with 20 000 empty texts, 78 KB of a request, over 2 000 rows was
1.3 GB counted as none and ended a server of 1 GB for a token that may only
read, and `set t {m.a: m, m.b: m}` 24 times over a row's `{}` the same.
16 MiB are half a million values of no length, or a quarter of a million
members of an object; the browser module, whose values take 16 bytes,
counts a server's 32, or it would take what a server refuses. A copy has no
room to spare, so its lengths are what it takes; an allocation's own 16
bytes or so are left out.

*What a statement makes over all its rows, past what it was given, is at
most 256 MiB* (`query::MAX_MADE_OVER`, `Made`). Each row within 16 MiB, their
number multiplied it: 5 000 rows of 4 KB marked with two tags of 1 KB, a
request of 2 KB, ended a server of 2 GB for a token that may only read;
`select $1 as x` of 1 MB over 2 000 rows one of 512 MB; `set t {s: s + s}`
20 times over 200 rows of 16 bytes, 0.6 KB, one of 2 GB, each row at 16 MiB
and none past it. Counted is what stays in memory, as it stands there:

- the tags around a text's marks, or the 96 bytes of a mark given as its two
  offsets;
- of a column, an `order` key, a group's key and folds, the memory that can
  have come of the statement's own literals and parameters (`Expr::given`),
  never more than the value takes. What answers a number or a bool holds
  none of what it was given: counted as the parameter it was worked out of,
  `min(cosine(embed, $1)) group doc` over 768 dimensions was refused from
  some 44 000 documents on, where 50 000 take 41 MB to answer;
- of a value `count(distinct ...)` keeps, its encoding, which is what it is
  kept in;
- what a `set`'s rows grow by, in the store's own bytes: a row stays there
  as the record it is written in, and as values only while it is written.
  Where a statement is bound to the write its rows are kept as values to the
  end, and what they grew by is counted so (`Woken::keep`).

What the statement was given is its own once: a parameter as long as a body
may be goes into one row, and an upsert writes the documents of its request
over the rows it finds. The rows' own values are not counted, nor 256 bytes
of each row, about what a row of an answer takes itself (`MADE_FREE`):
`slug + '.html'` counts nothing, and a list gives its rows nothing to count
while its literals and parameters are 256 bytes together. Past the bound the
statement is refused, saying to ask for fewer rows, and its block put back.

The bound is the default of `--http-max-answer-bytes`. At 32 MiB, where it
first stood, `set t {b: a}` and `set t {full: first + ' ' + last}` over a
table of text were refused from 32 MB on, statements anyone coming from SQL
writes, in the shell, an app and a migration alike. At 256 what holds the
memory is not the bound but how it is come to:

- A `set` spills its rows as it writes them, as an upsert does
  ([storage.md](storage.md#spills)). Held to the statement's end they were
  in the store, in the block and twice more as the block was written: some
  8 times what the rows grew by, 1.05 GB for a backfill of 128 MB, a server of
  1 GB gone, and 2.0 for 250 MB. Now 0.19 GB for either, in 1.5 s for the
  second against 2.8, and 0.3 to 0.4 for as much in a million rows, whose
  notes of what to put back stay.
- A read past an eighth of the bound counts what the rows left would add
  before it keeps one more (`Made::rest_due`, `count_rest`), once, a row's
  values at a time: a refused one holds 23 to 48 MB of text, or 43 to 106 of
  values of no length with the parameter's own beside them, where it held
  the 256 MiB, and four of them at once a server's gigabyte. A group or a
  distinct value not met yet is told from the others by its key's hash
  there, so the count is never above the rows' own. What is answered past the eighth works
  the rows left out twice; below it nothing is counted ahead, nor in the
  browser module. A `lookup`'s fold without a `group` is one row a parent,
  known before the first (`fold_level`); its groups are not counted ahead,
  their parents' children read once, and hold the bound as they are refused.

The bound is memory and did not move for it. Of a million rows a page with
two columns worked out takes 0.40 GB, one with a default of eight tags in
half its rows 0.48, an `order` by such a default 0.36, a group a row by it
0.77 and a backfill of it 0.14, all answered: the 256 bytes a row of each
are what leaves them room. What it refuses, main answered in half a
gigabyte or more: a text of 1 MB in each of 258 rows, 0.53 GB with its JSON,
a default of forty tags in each of 200 000, as much. Only copies of values
of no length, whose JSON is a tenth of them, are refused from 0.3 GB on, 420
of a list of 20 000 empty texts.

Every request above is refused with a server of 1 GB alive, and of 512 MB,
alone and four at once; what 512 MB does not hold is four backfills at once,
or one of a million rows, 0.27 GB of memory beside as much page cache the
kernel had yet to write. What holds the bound to its end -- an answer just
under it, 0.27 GB of values of no length and 0.45 of text with its JSON, or
a refused group under each parent of a `lookup`, 0.27 -- ends a server of
1 GB four at once. A `set` is held to the bound whatever its spills
save, for the block is held whole elsewhere: a primary's feed makes it one
record and keeps it (`Tee::land`: 1.35 GB for that backfill of 250 MB, 2.1
before it spilled), and a replica applies it whole (1.5 GB); a database in
memory and the browser module spill nothing, and a statement bound to the
write keeps its rows. So a `set` past the bound goes a `limit` of its rows
at a time. Nor is the bound a server's: a plain `get`'s four answers of 250
MB at once end one of 1 GB too, which `--http-max-answer-bytes` holds.

What a `select` lists over and over (`s as a, s as b, ...`) and one
parameter written many times in a `put` grow with the statement's own text,
a row's bytes or the parameter's for each time it names them, and are not
held: the answer's ceiling refuses the first once made
([http.md](http.md#an-answers-ceiling)). So do a `lookup`'s children beside
each parent that leads to them, by the rows.

*An expression tree is at most 512 levels deep, however it was made*
(`query::MAX_EXPR_DEPTH`, `Expr::depth`): the nodes on its longest path
from its root, a field, a value and a parameter none, an inner `get`'s
trees standing under its `in`. Every reader of a tree recurses down it --
the parser, `eval`, a filter's binding, `Statement::clone`, `Drop`, every
walk -- and a stack overflow is no panic a connection unwinds from but
"fatal runtime error: stack overflow, aborting", the server gone on one
request. So the limit is on the tree, not on a reader's recursion, and is
known as the tree is made, refused past it in one set of words, "expression
too deep: at most 512 levels", a text's with the position where the parser
stood. The parser counts a node's level as it builds it: a node is a level
under its parent, and an operator read after its left operand -- `or`,
`and`, `+`, a comparison, `x is not null`'s two nodes -- is stacked over
what was read before it (`Parser::sink`), what follows it read under it
(`Parser::under`), each scope beginning where an operand does, so what was
read since is that operand alone. A `(` is no node, and what it holds
stands where it stands (`Parser::parenthesized`); it is a frame of the
parser's own recursion, which the levels and the `(`s open are held to
together (`Parser::deepen`), as the base held them: 511 `(` inside one
another at most, fewer inside calls and `not`s. Rejected: a walk of each finished tree, the one way that
needs nothing of every place a node is built, an O(n) pass more over every
statement a request reads; the parser walks a tree only where a clause
rebuilds what it read (`filter (where ...)`, `exists`, a join). What joins
terms that were apart counts them as it joins them (`AndChain`, refused
before a node past the room is made, so none is dropped a frame a level):
`using`'s names, a disjunctive facet's (`Select::split_facets`), the query
string's pairs and `not.`s, read in a loop (`api::condition`,
`api::conditions` -- the same 512, a pair and a `not.` each the level it
makes, so no limit of its own), and a token's rules ANDed over a caller's
filter (`access::and_held`, a withheld field's terms checked after
`fields::guard`), measured where rules filter rows, and the tree around an
inner `get` whose rules were ANDed in measured again where it stands
(`Scope::inner`). A join's and an `exists`' terms laid out again by table
(`join::joined`) are held to the room left under where their `get` stands
-- an inner `get`'s under its `in` -- and counted there
(`Parser::laid_out`): a chain, as they always were, where it fits, and
else the terms paired level by level, a balanced tree of the same terms in
the same order, which the engine tests as it tests the chain; refused only
where a term is as deep as the room itself. A chain is as deep as it has
terms, however few levels they were written in: 257 pairs in a join's
`where`, 258 levels as written, are a chain of 514 and a balanced tree of
11. What the server ANDs over a tree it checked --
`@ttl`'s `alive`, a stream's window, a seed page's `id > $1` -- is a fixed
term no caller grows, two levels at most over it. And the engine's layout of
an `and` (`engine::Chain`), a chain of tests as long as the `and` has terms
however few levels they were written in, lays out at most 512 and binds a
longer one as written.

What it took, found by the reader of #780 (a hunt of every recursion a text
can drive, its probes kept beside its report, each text through the entry
it goes in by on a thread of 8 MiB, release, macOS arm64), and a fifth found
here. The parser counted its own recursion, and gave a chain's count back
where the chain ended: parentheses around a chain around parentheses added
their chains, 511 + 510 + ... + 1 = 130 816 levels of `+`, and `get a where
<that> = 1` of 27 933 bytes was read and ended `Database::query` (16 187 with
an inner `get` beside it), the parser itself at 114 861 bytes in a `having`
and 196 921 in a join's `where`, and a 916 747-byte text of `+` and `or` was
read and its drop aborted; a `check` holding one was read in quadratic time
(30 688 levels in 7.4 s, its refusal walk asking `expired()` of every node
again, now once of the root) and a body holding one was stored, then
"statement `s` is broken" at every call. `using`'s names were folded into a
chain with no count: 150 000, 300 036 bytes, dropped a frame a level as a
refusal after them went out. The query string's `not.` was read a call
each and its pairs folded into a chain: in a request head under 64 KiB,
14 000 `not.`s ended the routing, 11 000 and 20 000 pairs the statement's
run -- a read-only caller's, no statement needed. Two limits multiplied: a
join of nine tables and 511 `and` terms a side laid out as one chain of
4 590 levels, accepted, `Statement::clone` taking 4 950 KiB of the 8 192;
laid out balanced it is 14 levels, and answered.
And the engine's layout: `(a and b) and (c and d)` nested 16 deep is 65 536
terms in 786 KB, 33 levels, which its chain of tests made 65 536 deep and
`Filter::test` ended 8 MiB on. Each is
now refused in the limit's words or answered, at the sizes that aborted and
at ten times them, up to 1 MiB of text and a 64 KiB head: the 1.5 MB tree
of 131 072 terms answers on 8 MiB.

What the change's review found, each over release and debug builds of its
head. A `(` counted a level of the tree refused trees of 512 levels and
fewer that the base took -- `(n is not null or ...)` of 511 terms, a tree
of 512, and a serializer's `((n = 1 or n = 2) or n = 2)`, each operator in
its own pair, at 256 nestings where the base took 510 -- so a `(` is no
level, and held with the levels as the base held it. A SQL join read as an
inner `get` was laid out again with 512 levels of its own under where it
stood, and counted by nobody: 511 terms under 492 `not`s and an `in` were
a tree of 1 005 levels in 9 179 bytes, answered on 1 095 KiB, and a debug
build's parser, the fuzzer's among them, panicked on 8 terms in pairs, "a
tree 10 deep counted 8"; now it is held to the room left and counted
there. Laid out as a chain alone, a join's terms refused 257 pairs in its
`where`, which the base took. A token's rules ANDed into an inner `get`
deepen the tree around it, which was measured only where its own
collection had a rule: `get logs where` 510 `not`s `n in (get notes ...)`,
512 levels, left the rewrite 516 deep. And no CI job built the release
the stack bound is of; CI's build job now runs the deepest-trees tests in
release.

The stack an accepted statement takes, the smallest thread it ends on to
8 KiB, release, macOS arm64, over a release build of the server's crates
(`minstack.sh` halving a thread's stack): the parser's deepest per shape --
511 `(` 1 079 KiB, 511 calls 1 495, 510 `case`s 1 271, 511 `n in (` 935,
511 objects in a `put` 1 255, 170 `n between coalesce(` (three levels a
nesting) 631 -- and the deepest statement, 8 `lookup`s and 4 inner `get`s
around 507 calls, 1 543 KiB read and answered, 19% of a connection's 8 MiB
and under the half this change holds it to (a join of nine tables around
4 inner `get`s and 506 calls, 1 527); `eval` alone 343 to 375,
`Statement::clone` 551 to 567, `Drop` and the walkers 23; the query
string's deepest, 511 `not.`s, 375. The comment had said 750 KiB, its worst
shape parentheses: the reader of #780 measured 1 061 for them and 1 940 for
the worst then accepted, 511 `n between f(`, which now takes three levels a
nesting. The parser's frames grew with the counting: 511 `(` took 1 063 KiB
on this change's base, measured the same way, and take 1 079, 511 calls
1 447 and 1 495. A comparison's right side is read out of line
(`Parser::compared`), and an operator's nodes and its right operand in one
call (`Parser::over`): held in `cmp_expr`, a frame every level of
parentheses holds, a comparison's was 384 bytes more a level in a debug
build, whose frames keep every temporary: 511 `(` took 7 382 KiB there to
be read, against the base's 6 982. Read and answered they now take 5 622
(the base 6 998), the deepest statement 8 086 (9 253), 511 calls 7 926
(9 109) -- about five times a release's. So the debug tests run the
deepest on 16 MiB, and the release's 4 MiB is held by CI's build job,
which runs them in release (`cargo test --release -p fennec-ql --lib --
deepest joins_terms`:
`tests::the_deepest_trees_are_answered_on_half_a_connections_stack`,
`tests::a_joins_terms_are_laid_out_in_the_room_left_under_it`). Measured
again after the review's fixes, the same way: 511 `(` 1 047 KiB read and
1 063 answered, 511 calls 1 463, the deepest statement 1 511 (18% of
8 MiB); the shapes a `(` no longer counts in, a `(` around each `or` of a
512-level tree and `((n = 1) = 1) = 1` 512 deep, 1 063, `(n is not null
or ...)` of 511 terms 375; 512 terms of an inner join under 492 `not`s,
laid out balanced, 551, and the nine tables' 4 590 terms 39; in a debug
build 511 `(` 5 558, the deepest statement 8 086 as before.

*A statement is one `explain` deep.* The word after `explain` is read by
the function that read it, so `explain explain ...` went a frame of the
stack down a word with no count held: 2 045 of them one after another --
2 046 in all, in the fuzzer's 16 384 bytes -- overflowed it under ASan
(fuzz-smoke, on the seeds #778's tests added), and on the 8 MiB a
connection's thread is given a release build read 2 000 of them and
refused, and ended at 3 000, 24 005 bytes of text: "stack overflow,
aborting" (macOS arm64, a thread of 8 MiB over the parser as it was). The
second `explain` is refused before the call -- in the words the call
refused it in, `` `explain` takes a `get` or `select` ``, where what
follows it read as a statement -- at its own position where it was the
text's end
(`parser::tests::an_explain_of_an_explain_is_refused_before_the_parser_calls_itself`,
the fuzzer's bytes among its texts; 2 000 000 of them, 16 MB, refused on
that stack). The one other way back into `Parser::statement` is a named
statement's body, through `create`: one level, `create_statement` refusing
a definition inside a body (`self.def.is_some()` at its top).

*A word read loosely is 255 characters at most.* The walk of the words near
a `fuzzy` or `prefix` word went a frame a character, as deep as the word,
which no limit held and #780's hunt did not drive: a word of 13 800 letters
a row held, queried as written, overflowed a connection's 8 MiB in a
release build. A word the walk reads past 255 characters refuses the query
before a row is read, and the walk is then 258 levels at most whatever the
index holds ([text.md](text.md#fuzzy-and-prefix)).

*The page is held to the code.* `crates/fennec-core/tests/limits_docs.rs`
reads the page's table of fixed limits and holds every row to one entry of
its list: the row's words, the numbers its value cell says -- read from
the constant the code holds it by (`codec::MAX_DEPTH`,
`engine::MAX_NEAR_ROWS`; a server's default or a private constant read
where it is defined) -- and the tests that hold it, found by file and
function: one driving it (the bound taken, one past it refused in the
page's words, a ranking or a list past it answering no row), one at the
type's level where the row cannot be driven at all (a stack, whose
overflow aborts), with why, or one showing the path either side of a
number that is no refusal (a batch, a threshold, the change ring). A bound
no test machine reaches -- a 4 GiB payload, a graph of 2^32 - 1 nodes -- is
driven all the same: where it is decided, at the bound and one past it,
and through every write at a bound the test's thread holds it to (*A
payload and a graph past a `u32`*, below). A named test is found as one CI
runs (`held_by`): `#[test]` right before its `fn`, outside the file's
comments and literals, neither `#[ignore]`d nor under a `cfg_attr`,
nothing around it but `mod`s, and every `cfg` on it, on those `mod`s, on
the file and on the `mod` items declaring the file and its parents up to
the crate's root (`declared`: `mod x;` in `src/a.rs` or `src/a/mod.rs`,
`lib.rs`, a test crate's `all.rs`), met by one of the builds CI's `make
test` makes (Linux on x86-64 and aarch64, macOS on aarch64, default
features), a predicate it cannot read refused, and a file of `src` no
`mod` declares refused. Found as `fn <name>(` alone, as `tools/security_md_check.py`
finds its tests, a helper of the name passed, as would a test commented
out, ignored or `cfg`'d out of every build
(`a_helper_or_a_test_ci_does_not_run_is_no_test`). A row added to the page
owes its entry and its test: a row with no entry, an entry whose row is
gone, a number the code does not hold and a test that is gone or does not
run each fail naming it, in every build (`tests/features.rs` takes the
file in, a row's own test `cfg`'d with the feature it needs). Written, it
found `facet ... ranges` refusing 10 001 bounds -- the 10 000 ranges the
page and the refusal's own words give -- held to the values' bound rather
than one past it; and two casts past a type's width where a refusal was
owed, a payload's length and a graph's node id. Every path that lands
either already returned a `Result`: only the check was missing.

*A payload and a graph past a `u32`.* A document's payload is found by a
location of three `u32`s (`store::Loc`, 12 bytes), its length one. Every
release from v0.1.0 through v0.2.0 kept a longer payload's length cut to
its low 32 bits (`Store::append`'s `payload.len() as u32`, later
`land_frame`'s `payload_len as u32`), and an open cut it again reading the
frame (`replay_mapped`'s `plen as u32`, the replay in memory's `len as
u32`): the row read back short, or as no document. A wasm32 build cannot
make one, its `Vec` stopping at 2 GiB; natively it is in reach -- two
`vector<1000000000>` fields, a `[vector<1000000000>]` of two, an import of
SQLite rows holding several values near 1 GB, and by the review's reading
a `set` over HTTP copying a 60 MiB field into 70 others. A write is now
refused past `store::MAX_PAYLOAD` (`u32::MAX` bytes), a query error naming
the bound as every limit's is ("a document is at most 4294967295 bytes
encoded, a u32's length, not 4294967296"), where it encodes the row and
before anything of it changes (`store::payload_fits`): a `put`, its
payload encoded above the row written over leaving its indexes, never
twice, its id handed back (`rewind`); a `put`'s documents prepared beside
the readers, one past the bound leaving the statement unprepared for the
`put` to encode and refuse, as one that fails to build is -- each asked
only where the statement's payloads together pass the bound; a `set` and an
upsert's `else set`, before the rows past their time a clash lets go of.
The statement's block is put back whole. An import, `put t $n`, a named
statement's write and a block's spill all land through these. A frame
read past the bound -- an open's replay, mapped or in memory, and a
replica's apply -- is damage (`store::frames_fit`, `Error::Corrupt`),
refused before any frame of its record lands. So a file v0.1.0 to v0.2.0
wrote holding such a document no longer opens at all, where those
releases opened it with that one row cut short or unread ([What 1.0
refuses that v0.2.0 took](compatibility.md#what-10-refuses-that-v020-took)).
It is asked once a record,
of one longer than a payload may be: a frame is held to what is left of
its record, so a shorter one's frames all fit, and a compare a frame would
be 100 000 instructions more an open of 100 000 rows. An image's index held
a length to a `u32` already (`index_entry`), and walks the frames
otherwise.

A graph's node id is a `u32` too, held one up where a document finds its
node (`by_doc`) and in the copies table, 0 for none: a graph holds
`vector::MAX_NODES` (2^32 - 1) nodes, its tombstones and the nodes waiting
to be linked among them -- a rolled back block leaves its vectors'
nodes tombstones, until a compact rebuilds the graph without them. Every
release from v0.1.0 through v0.2.0 cut the count to 32 bits
(`alloc_links`'s `doc_ids.len() as u32`): the 2^32 + 1st node took node
0's id and wrote its links over node 0's, and in v0.2.0, which holds an id
one up, the 2^32nd already took the one read as none. The refusal cannot
be where a vector's components are tested (`value::held`, `held_copy`),
which knows the field and not its graph. It is where a write encodes the
row, beside the payload's test (`Collection::crowded`): each graph's
count, with every document of the statement not yet placed added -- a
`put`'s `written`, a replica's batch -- held to the bound
(`vector::takes_node`), a compare a graph, a collection with none reading
its count of graphs. That filter counts a document of no vector as one, so
only where it says a graph may be full is the count made exactly, out of
line (`nodes_past`): of the documents waiting, those holding a vector in
the graph's field their row's node does not hold (`VectorIndex::holds`,
the test `place` asks), and the document's own vector none where the row
held it to the bit (`VectorIndex::retire` keeps the node), by its bits,
since `same` takes `-0.0` for `0.0`, and against the row read, since a row
the statement wrote has its node still to come. A vector past the bound is
refused naming its field, a query error, "field `v`: a vector index holds
at most 4294967295 nodes, its tombstones among them, which a compact
drops"; at one node left, a `put` of a document with no vector, one whose
row holds its vector and one new vector is taken. A vector the graph holds
for another row is counted as a node: at the bound a copy is refused
rather than looked for.

*A replica lands what its primary took.* The primary alone judges a
write's nodes. Counted on the copy, a write the primary took could be
refused: its batch holds every document of the collection, a `put {n:1}`
before a `put` of a vector counted as one, and its graph counts its own
tombstones -- a compact the primary made and it did not, a block the
primary rolled back that it never saw, a put-back of its own -- so a pair
at the bound broke, the follower connecting again for a full image, and
again near the bound. A replica asks the same compare a frame, and only
where it says a graph may be full (`Database::room_applied`, out of line)
puts its batch into the graph and counts what the graph holds: a vector
its row's node holds places none; a graph with no node for it that holds
tombstones is made again from the rows without them (`build_graph`, as a
compact makes it); and a graph whose live vectors still leave none is
damage, `Error::Corrupt`, a write no primary takes -- the record put back
whole, the follower taking an image. Over bit-coded vectors a graph made
again may code them apart from the primary's, whose centres it learned in
another order, so its live nodes may differ by the copies a code shared:
at 2^32 nodes, and named here rather than met.

*A put-back gives the row its node back.* A write over a row's vector,
or its delete, leaves the node of the vector it replaced a tombstone, which
no vector placed finds again (`find_copy` passes over tombstones). Put
back -- a block rolled back, a statement refused at its second row, a
write a panic stopped, a replica's record refused part way -- the row's
vector was placed again, a node more than the write took: at the bound,
past it, where `alloc_links`' assert stopped it under the write lock with
the block half put back (`set v = ... where tag = 'red'` over two rows with
one node left), or, in a write a panic stopped, a second panic that aborts.
So a put-back gives the row the node its write took (`VectorIndex::put_back`,
in `rewind` and `put_back_torn` natively): a graph keeps, in turn, the
nodes its writes made tombstones (`retired`, pushed where `detach` makes
one, let go of as a block is put back), and the row's vector, where
neither its node nor a live node holds it, makes live again the newest of
them that holds it for that row, as the write left it -- its vector, level
and its own links; a node with none (one waiting, which a block's linking
passed over) linked then. Taken off the end, it is the node the row held
before the write. The tombstones a put-back makes itself -- the block's
nodes, as it takes them out -- never go on the list (`take_back`, through
`Collection::vectors_back` in `rewind` and `put_back_torn`, whose
removals now leave the graphs to it): taken out as a write takes a row
out, a row written A, null, A in one block was given the node of its
second A, the newest holding A, and so was a row written A, B and A again
by a write a panic stopped; and every put-back after a block's inserts
were taken out looked past each of their nodes, under the write lock (the
review's 20 000 inserts taken out, then 5 000 nodes made live: 94 ms). The links into
a node made live, which a list chosen again while it was a tombstone
dropped (`select_heuristic` takes none), are made again from its own once
the put-back ends (`link_revived`, `link_back`): each node its lists reach
takes it back into its list at that level, as a node linked takes its
neighbours' links back, through the same pruning, no search made -- but
a node the pruning would let go of that no other list holds is kept, in
the place of the last chosen that another list holds, and the list left
as it was where none is (`link_back_into`, `held_elsewhere`: the lists
of the nodes the dropped one's own lists reach, read without a walk).
Made through the pruning alone, the links back left, over the review's
stress -- 300 rows at m = 4, 120 blocks a seed of every write, a vector
set, made null, given back and shared, rows deleted and added, a `put`
of hundreds as a batch, two in three rolled back -- 255 live nodes no
walk from the entry reached, summed over the rollbacks of 4 seeds, where
main left 98, and 559 over 16 seeds against main's 883; yet only 2 and 4
of them were new after a rollback: the links back took nodes' other ways
in, leaving each the one a later write's pruning took. Kept, 70 and 285
(at m = 16 none in either, as on main), the rows their own vector
missed at ef 16 3 610 and 14 474 against 3 749 and 14 876 (main: 17 313 and 62 841; at m = 16
2 014 and 5 440 against 2 023 and 5 395, main 32 933 and 133 533), and
over 2 000 x 16 and 4 000 x 32 the same misses and recall as without it.
The review would have the links back made into live nodes alone, a
tombstone's pruning wasted: made so, 145 and 491 unreached and 8 948 and
28 914 missed, a tombstone still routing the walks that reach the node
made live; with no link back made where the pruning would let go of such
a node, 17 and 315 unreached but 3 979 and 17 556 missed. Whether another
list holds a node reads the lists of the nodes its own lists reach, about
`m0` squared entries, asked of each node a list chose: about `m0` cubed a
link back, the most read by one 556 at m = 4, 23 995 at m = 16 and
157 494 at m = 32, and some 10^14 at `m`'s bound of 32 767, under the
write lock, where the pruning beside it measures about `m0` squared
distances. So a node is kept only up to an `m` of 16 (`KEEP_M`); past it
a link back is a link. At m = 32 the stress left no live node unreached
either way, the rows their own vector missed at ef 16 3 370 and 26 049
without the keep against 3 342 and 25 976 with it (4 and 16 seeds).
Measured over
4 000 x 32, m = 16, after a block writing every row's vector
again was rolled back (3 seeds; misses are rows their own vector does not
find, recall@10 at ef 100 over 500 other queries): left with no links in,
227 to 273 rows missed at ef 8 and 2 to 6 at ef 40 after a `set` of each,
recall 0.960 to 0.966, and after one `put` of them all, linked as a
batch, 3 899 to 3 968 of the 4 000, recall 0.017 at best; the graph of
the rollback placing every vector again, as before the bound, 5 and none
(after the `put`, 12 to 52 and up to 7), recall 0.960 to 0.964 (0.987 to
0.988); links made again, 0 to 3 and none, recall 0.995 to 0.997, the
rollback taking 12 to 21 ms against 360 to 470. Made as each node was
made live, as the review first put it, a list chosen again let go of
neighbours the put-back had not made live yet: 4 to 7 missed at ef 8
after the `set`, 62 to 71 and 6 to 10 at ef 40 after the `put`. A `put`
over fewer rows than a link batch (512) leaves them waiting, never
linked, and its rollback gives the graph back as it was. One shape still
left rows hard to reach by their own vector at a small ef: over 2 000 x 16
after the `put`, 372 to 444 missed at ef 8 and 44 to 72 at ef 40, where
placing them again missed 0 to 1 and none, recall@10 0.9996 to 0.9998
against 1.0 -- for two reasons, either enough to leave rows unfound. The
batch's first nodes, finding nothing live, were linked through the nearest
tombstones, the rows' nodes, whose full lists, chosen again, took no
tombstone (`select_heuristic`): the rows' nodes came back with lists
holding the block's nodes alone. And the batch's top node, placed above
the graph's top level, stayed the entry, a tombstone whose links reach the
block's tombstones. Neither main nor the branch moves an entry off a
tombstone -- a delete leaves it there, its links still walked -- and
main's rollback reached the rows only because it placed each vector again
by a search from that entry. So once the links into the nodes made live
are made again, each of their lists holding a node the put-back made a
tombstone -- the block's, kept in turn as it takes them out (`taken`) --
is chosen again from its live nodes and the live nodes its tombstones'
lists hold at that level, through the same pruning, no search made, and
its links back made (`mend`); and an entry the put-back left a tombstone
moves to a live node, none waiting to be linked, of the highest level a
walk from it meets, the top level falling to it (`enter_live`): in a
graph linked in node order, the block's start's entry and top level where
the walk meets it. The
entry moved alone left 118 to 159 and 12 to 20; the lists chosen again
alone, 342 to 427 and 39 to 70; both, none and none in every shape and
seed, recall@10 1.0 over 2 000 x 16 after the `put` and the `set`, and
over 4 000 x 32 0.998 to 0.9996 after either, where the links back alone
gave 0.995 to 0.997 and placing the vectors again 0.960 to 0.988. Chosen
again wherever a list held any tombstone, the earlier writes' too, a
rollback of one row's `set` over 2 000 rows cost 34% more, its row's lists
holding the nodes of the blocks before it; held to the block's own, a
rollback of one row's `set` or `put` moved by under a thousand
instructions of 648 000 and 74 000; the nodes the links back keep cost
the `set`'s 679 more (0.10%, SE 135) and the `put`'s none past the
builds' spread (+53, SE 90). The entry is looked for where a
put-back that made a node live or a tombstone in the graph ends on a
tombstone entry -- a block that wrote no vector there puts nothing back,
its entry neither -- by a walk from it down its levels, reading 256
lists at most (`ENTER_STEPS`, `live_near`): the live, linked node of the
highest level it meets, the lowest id among equals, a node waiting to be
linked holding no list. Only where that meets none and the entry is a
node the put-back took, the block's, is every node walked
(`live_anywhere`); an entry a delete left, where the walk meets no live
node, stays where the delete left it. Walked over every node
with the nodes waiting copied and sorted wherever a rollback of the
collection ended on a tombstone entry, as the move was first made, the
rollback of a block writing no vector, after the entry's row was deleted,
walked every node, and every rollback did while each live node waited to
be linked, as a server's open leaves them: over a file of 2 000 such rows
and 2 000 deleted, opened as a server opens it, a block setting one row's
other field took 282 558 instructions to put back, where main took
32 258 and this takes 32 296. In the stress every walk from the entry
met a live node, within 37 lists at m = 4 and 85 at m = 16, and none
walked every node. Moved only where the put-back took the entry, the
stress missed 4 233 rows against 3 610 (16 seeds: 16 545 against 14 474;
at m = 16, 3 076 and 7 180 against 2 014 and 5 440). The walk finds the
highest live node it meets, not the highest the graph holds: at m = 2
over 16 seeds, 1 of 86 moves left the top level at 8 while a live node of
level 9 stood four lists from the entry, its ways in a level-7 list and
the level-9 lists of two tombstones the walk never met. Walking one level
past the first that meets a live node found it, and moved nothing at
m = 4, 16 or 32, but took the most lists a walk read from 59 to 109 at
m = 2 and from 85 to the bound of 256 at m = 16; reading the upper lists
of the nodes met below their top did not find it. Neither was taken: a
node above the top level is one like any other to a search, reached
through its lower lists, and at m = 4, 16 and 32 none was left so. The 4 000 rows'
rollback takes 28.5 to 29.8 ms, 26.2 to 28.2 with each link back pruned
as a link is (2 000 x 16: 12.7 to 13.2 against 11.7 to 12.4), 10 to 16
with the links back alone and 360 to 470 placing the vectors again. A
block put back whole, then,
has its rows' nodes back, each with its links both ways, its lists that
held the block's nodes chosen again from the live nodes those led to, and
the entry and top level of its start where the walk meets its node, the
highest live node the walk meets where it does not; the nodes it placed
stay in the
graph, tombstones, until it is made again (a compact, an open rebuilding
it); a put-back places a node only where none is
held, and only where the graph takes one. A node a tombstone once until a
put-back makes it live, the list holds no more than the graph's
tombstones, 4 bytes each beside a node's 150 or more, and a push where a
write makes one, which a write over a row's vector pays beside the
linking of its new one. A first cut made room instead, the graph made
again from the rows before the put-back placed the vector
(`make_room`): a graph's build under the write lock -- hours at 2^32
nodes, and the graph's memory twice -- on every put-back while any graph
of the collection was full, a graph whose answers to `near` were no longer
the block's start's, and it counted rows, not nodes, and failed on a row
that does not read, leaving the graph full for the assert. The rebuild
stays where no tombstone holds the vector: a replica's graph made again
in the middle of a record (`room_applied`, below), whose tombstones the
record's first writes took. There, where the graph has no node left, it is
made again from the rows as the put-back has them (`Collection::room_for`),
a state the writes passed through whose live vectors had their nodes --
a graph of new ids, levels and links, a bit index's centres learned again,
so `near`'s approximate answers may move there, as after a compact; and
where a row does not read, or the bound refuses the rows' vectors, the
vector is left out and the database failed as a storage error fails it,
the rest put back (`a_put_back_finding_no_node_makes_room_from_the_rows_or_fails`).
The browser module keeps placing the vector again: its graph never meets
the bound, and carries none of it.

A graph made from documents is held to the bound where it is made,
counted as the graph places them (`VectorIndex::insert_held`): rows
sharing a vector share a node ("A vector written again is one node"), so
a list the room left holds goes in whole, one compare, and past it a piece
the room holds at a time, then each vector asked first whether it places
a node. Counted by rows, a collection of more rows than the bound whose
vectors fit -- which a write takes, holding nodes exactly -- was refused by
`create index` and by the next open, an open refusing a file it wrote.
So: `create index` under the lock (`build_graph`), beside the database as
it is built (`IndexCopy::build`, the refusal carried to `finish_index`) and
as it catches up with the writes made during the build -- each round's
chunk before it links any, with no lock held (`graph_round`), and the last
round's under the write lock (`finish_index`), each write counted as a
node, where they were placed unchecked, a panic at the bound;
an open rebuilding one, a file holding more vectors in a field than the
bound's nodes hold, which a release before the bound wrapped, refused as
damage naming the field; a graph restored from its record that the writes after it may
take past the bound -- taken in id order, a delete can leave a node a
tombstone that a later write kept live, and the row written place one --
made from the rows instead; a replica's graph made again without its
tombstones (`room_applied`), its refusal damage, as a primary's graph held
the vectors; and a compact beside the database, whose graph is kept, as
where a document does not read, where the writes made during its build,
each taken out and put in again, would pass the bound -- asked where the
rounds and the write lock link them, as `create index` asks -- and said in
its log line (`KeptFor::Full`: ``graph `docs.v` kept, its writes would
pass 4294967295 nodes``). A graph record
counting more is rebuilt, and `alloc_links` asserts the bound it never
meets, counted as the engine counts. A replica's room and a put-back's
build are a graph's build under the write lock, reached only at the bound
with tombstones in the graph: hours at 2^32 nodes, and the graph's memory
twice while the old one is let go of. Both bounds are driven: at the
bound and one past it where they are decided (`store::tests`,
`vector::tests`: a record past the bound rebuilt, a node past it never
placed), and through every write at a bound the test's thread holds
payloads to, between two collections' rows, or graphs counted
at the bound (`PAYLOAD_MOST`, `NODES_BESIDE`, test builds alone, which
every count held to the bound adds) -- each write refused with nothing
changed, alone and in a block, the block put back whole, a write placing no
node taken, an open mapped and in memory refusing a frame past it
(`engine::unwinding`'s
`a_document_past_a_frames_length_is_refused_and_its_block_put_back` and
`a_vector_past_a_graphs_nodes_is_refused_and_its_block_put_back`); a
put-back at the bound -- a block rolled back, a `set` of two rows refused
at its second, a write a panic stopped -- over rows sharing a vector and
beside a row that does not read, each its state and its graph's nodes as
they were (`a_put_back_at_a_graphs_bound_revives_the_node_its_write_took`);
off it, a block writing 1 000 rows' vectors again rolled back, each row
its node, the block's nodes tombstones, and each found by its own vector
at ef 16 (`a_rollback_gives_each_row_its_node_and_the_links_into_it`, 13
rows not found where no links in were made), a block whose `put` of every
row and 3 000 more placed a node above the top level, rolled back, the
start's entry and top level given back and each row found at ef 8
(`a_rollback_gives_back_the_entry_and_the_lists_a_batch_took`), a block
writing no vector rolled back over a tombstone entry leaving it where it
is, every node unwalked, and one writing a vector moving it by the walk
from it (`a_rollback_writing_no_vector_leaves_the_entry_where_it_is`),
the stress's blocks at m = 4 on the seed where a rollback's pruning took
a node's last way in, each rollback leaving reachable every node its
block's start reached (`a_rollback_takes_no_node_its_last_way_in`), its
links back asking another list at m = 16 and none at 17
(`a_link_back_keeps_a_node_up_to_m_16_alone`), a
row written A, null, A and one written A, B, A by a write a panic
stopped, each given the node it began the block with
(`a_row_written_twice_in_a_block_gets_the_node_it_began_with`), and every
write a panic stops leaving each row the node it had
(`a_panic_anywhere_in_a_write_puts_its_block_back_whole`);
an open at the bound, rows sharing vectors taken and one past refused,
and a restored graph's catch-up
(`an_open_counts_a_graphs_nodes_as_the_graph_places_them`); a replica
landing the review's case, a tombstone its primary's compact dropped, and
refusing as damage what its live vectors leave no node for
(`a_replica_lands_every_vector_its_primary_took`); `create index` each
way, rows sharing vectors among them
(`maintenance::tests::create_index_refuses_a_graph_past_its_nodes`), and
a compact's catch-up
(`a_compact_whose_catch_up_would_pass_the_bound_keeps_its_graph`), each
written to before a round, which refuses its chunk linking none, and
during the last, which the write lock refuses, one past the bound and one
at it.

*What the two cost.* A write tests both bounds in one branch: its
payload's length against the bound and, in a collection with a graph, each
graph's count (`crowded`), what a refusal needs out of line (`nodes_past`,
`room_applied`, `put_back`, `frames_fit`, the error's words). Against main
before them (9351148f), in instructions an op on macOS
(`tools/instr/compare.py`: 8 binary identities a build, 7 runs each, the
load under 3), each inside two standard errors: a replica's apply of one
`put` 4 819 to 4 852 and of a record of 100 frames 295 573 to 297 991; a
`put` over `/query` 21 190 to 21 144, and of 100 documents prepared beside
the readers 1 006 203 to 1 009 542; a `set` by id over REST 28 549 to
28 631. Single-stepped (`tools/instr/trace.py`, which the allocator's draw
does not move), one call runs this many instructions of its own more: an
apply 16 a frame (`apply_frames`, 1 501 a record of 100), a `put` 17, its
encoded payload held past the unindex, a `set` 3 fewer, its encode
inlined, and a block's preparation of a `put` of 100 documents 14. A
replica landing what its primary took, an exact count and a put-back's
room moved none by more than an instruction: each is reached only where
the compare says a graph may be full. The put-back giving a row its node
back, the count of a graph made from documents and the list of
tombstones moved none of those traces either, measured again against the
same base (a replica's apply of one `put` 4 818 to 4 843, a record of 100
frames 298 218 to 297 978, a `put` 21 159 to 21 187, 100 prepared 1 006 712
to 1 007 368, a `set` 28 473 to 28 588, each inside two standard errors);
a replica's apply writing a row's vector again, a tombstone and a push
each, 630 452 to 630 450. The links made again into the nodes a put-back
makes live, and the put-back's own tombstones kept off the list, moved
none of them either, measured once more against the same base (an apply's
`put` 4 856.0 to 4 855.8, a record of 100 299 157 to 298 014, a vector
written again 630 820 to 631 104, a `put` 21 164 to 21 202, a record of
100 prepared 1 006 751 to 1 007 773, a `set` 28 537 to 28 606 -- +68.5,
SE 32.5, just past two standard errors, and again 28 567 to 28 535 -- each
inside two but that one). A rollback pays for them: a block writing one
row's vector again by a `put` and rolled back, over 2 000 rows of
`vector<16>`, 42 667 instructions before them and 74 247 to 74 317 now --
the links back, 31 651 more -- against 491 118 where the rollback placed
the vector again; by a `set`, which links its new vector as it writes it,
597 083, 648 324 to 648 650 and 975 447. The lists the block took chosen
again and the entry given back moved neither by a thousand: 74 252 to
74 607 (+356, SE 119, one binary identity a side reading -400 to +950)
and 648 426 to 647 447 (-980, SE 136); chosen again wherever a list held
any tombstone, the `set`'s was 871 092, 34% more. Two first shapes cost more and were
changed: the node test inline, reading the row written over, put an apply
1% and a record of 100 2.6% over, outside two standard errors; and the
payload's test asked of each prepared document was 5 instructions a
document, 501 a preparation of 100 and 0.7% of the block. The browser
module builds neither test -- a wasm32 `Vec` stops at 2 GiB, and its memory
long before 2^32 nodes -- and grew 17 bytes, 863 579 to 863 596 (12
gzipped).

*What the two weigh.* The binaries a release ships grew, as CI's build
job measures them (x86_64 musl, against main's merge group for #692):
`fennec-server` 8 547 024 to 8 575 696 bytes (+28 672, +0.34%), `make
small` 3 033 672 to 3 054 152 (+20 480, +0.68%), `fennec` 5 118 832 to
5 143 408 (+24 576, +0.48%); the native library (stripped) 3 600 160 to
3 624 704 on x86_64 Linux (+24 544), 3 134 096 to 3 150 656 on
aarch64-apple-darwin, and 560 bytes on armv7, a 32-bit target that builds
no put-back. Built with their symbols on macOS, `fennec-server`'s code
grew 21.8 KB: the put-back's graph code 14.3 KB -- `link_back` with
`link_back_into` and `held_elsewhere` 3.9, `live_near` and its set 3.0,
`mend` 1.6, `rewind` 1.2, `revive` 1.1, `put_back` 0.7, `put_back_torn`
and `room_for` 0.6 each -- the two bounds' checks 7.5 KB -- `room_applied`
1.1, `create index` and the compact beside the database 1.2, `nodes_past`
and the open's count 0.9 each, `holds` 0.6, the apply's 0.4, the
preparation's, `frames_fit` and the `put`'s 0.3 each -- and `place`'s
helpers out of line once the put-back called them, 0.6 net; the tables a
panic unwinds by 2.9 KB more. The shell without its default features:
13.9 and 3.7 KB. Two pieces were code no path needed: `live_near` kept the
nodes its walk met in a `HashSet<u32>`, the only one either binary built,
std's table and SipHash for it beside the walk, and marks them in the
search's own buffer now (`Scratch::see`); `nodes_past` collected each
vector's bits into a `Vec` to compare them, and compares them in place.
They took 1.8 and 0.2 KB of `fennec-server`'s code and 2.2 and 0.2 of the
shell's, a 4 KB page off each in CI and 2.6 to 3.1 KB off the native
library on Linux and Android. Neither is on a write's way: every other
function of the builds disassembles as before but for alignment and
addresses, and none of the rollbacks measured above calls `enter_live`,
`live_anywhere` or `nodes_past`: measured again against the build before
them, the `put`'s rollback read -86 instructions (SE 88), the `set`'s
+147 (SE 119) and the block writing no vector +71 (SE 70), each inside
two standard errors. The rest is what the two buy -- no node
id or payload length cut to 32 bits, and a rollback that gives each row
its node, its links and the entry back, at a sixth of main's
instructions after a `put` and two thirds after a `set`.

A number a statement writes is read as written or refused naming its
range, never fitted to it: `Parser::int_in(what, lo, hi)` reads every
dimension, beam and count of candidates or words, `hi` a `u32` so the
number fits every target's `usize`, refused "`k` is 0 to 1000000, not
99999999999" at the position of the clause it is in. Before it, `as usize`
kept a wasm32 build's low 32 bits -- `fuse candidates 4294967297` was 1 in
the browser module, past the 10 000 a native build refuses,
`snippet(body, 4294967297)` a snippet of one word and `vector<4294967297>`
a `vector<1>` that took `[0.5]` -- and clamps made `fuse k 99999999999`
4294967295, `@hnsw(m=1)` 2, `ef_construction=4` 8 and `ef 0` 1. The
ranges: a `vector<N>` and a `sparse<N>` 1 to `MAX_DIM` (10^9: pgvector's
`sparsevec`, and a round number whose `f32`s still fit a document's 4
GiB); `@hnsw`'s `m` 2 to `MAX_M` (32 767: level 0 keeps `2m` links,
counted in a `u16`, which `m` past it cut), `ef_search` and `near`'s `ef`
from 1 -- the floors the clamps lifted to, refused under them -- and
`ef_construction` from 4, pgvector's floor, each at most `u32::MAX` (a
graph's node ids are `u32`s); `fuse k` 0 to `MAX_FUSE_K`
([text.md](text.md#fuse)); `fuse` and `rerank` `candidates` 1 to 10 000,
refused as they are read; a snippet's words 1 to `u32::MAX`. `fuse k` is
held in `Select::check` too, the one place every `Select` meets -- the
parser's, `/near`'s `fuse_k` and one built in Rust (`Fuse::k` a `usize`,
so `/near` hands it as written and is refused naming it) -- and `/near`
keeps no copy; natively, as in the browser module every `Select` is the
parser's (asked there too, 98 bytes of it). A declared schema is held to
the same ranges (`declared::index`, and `declared::type_named`, whose
`dimension` reads the digits in a `u32`, checked at each: folded in a
32-bit build's `usize` -- the native library's on a 32-bit device --
`vector<4294967297>` wrapped to 1). What no parser reads -- SQL's
`vector(n)` and its arrays (`vector(n)[]`, `[3]`, `array`), `fennec import
--vector` and `--cast`, a schema built in code -- meets `IndexKind::check`,
which holds a dimension at any depth of lists and an `@hnsw`'s `m` by the
test a file's schema is read with (`schema::out_of_range`, *A file's schema
is held to the same ranges*, below), in the browser module too; and,
natively, a beam built in code to `u32::MAX`, past which a 32-bit reader of
the file -- a page replicating it, the native library on a 32-bit device --
refuses the schema (`codec::get_usize`). A create asks `IndexKind::check`
again of every field of whatever schema it is handed (`Schema::readable`),
so a schema whose fields were pushed past `Schema::new` meets it too. SQL's `with (m = ..)` holds `m` to
pgvector's 2 to 100 and `ef_construction` to 4 to 1 000. A
dimension or a parameter a file's schema holds is read whole or the file
refused (`codec::get_usize`, through `get_within` at the target's width,
which its test runs at a wasm32 build's), and a dimension and an `m` within
these ranges, or the file refused as damage (*A file's schema is held to
the same ranges*, below); a graph record holds the same numbers and reads
them as it did (checked there too, 88 bytes of the module), its `m` held to
the field's range before it sizes a node's links. A beam wider than the walk found reserves no more than it found
(`VectorIndex::search`, `nearest_docs`): `ef 4294967295` asked for 64 GiB
for its answer, which macOS hands over unbacked and a wasm32 build cannot
count (`a_beam_past_the_graph_reserves_only_what_it_found`, by the
answer's capacity); `past_tombstones` widens such a beam by its
tombstones saturating (`wider`). The counts a parameter may hold
(`limit`, `offset`, `top`) saturate at `usize::MAX` instead
(`query::as_count`): no more rows than memory holds can be asked for, so
the answer is the one written. These are read once a parse, where a
clause is written, so parsing is as it was.

*One floor for `ef_construction`.* The parser's first floor was 8, the
clamp's, so that no FennecQL text read as another tree; but SQL's `create
index ... using hnsw ... with (m = 2, ef_construction = 4)` takes
pgvector's 4, and the `@hnsw(l2, m=2, ef_construction=4, ..)` its schema
is described as was refused by every reader of the description --
`fennec types --fennecql` read back, `fennec_abi::schema` and `follow`
over `describe`'s JSON and FennecQL, `GET /_schema` handed to
`/_schema/plan`. One floor, 4, for FennecQL, a declaration and SQL
(`pgvectors_floor_reads_back_as_it_was_made`, and the module's test). A
FennecQL `ef_construction=4` to `7`, built as 8 before, now builds what it
says: the one tree that moves (`make fennecql-corpus`), DDL, which no named
statement's definition holds.

*A file's schema is held to the same ranges.* A file holds its schema as
written, and an open reads it without `Schema::new`; so does a replica
applying its primary's records, and a page's replica in the browser
module its server's. Read as written, the numbers were a crafted file's to
choose: 77 bytes declaring `create collection w (v vector<2> @hnsw)` with
an `m` of 2^40 had the open's index keep `2m` links a node (`m0`, then
`l0`'s growth and `Read::new`'s count of nodes times `m0`) and the process
was killed at `Database::load`; a `vector<N>` past `MAX_DIM` reserved N
floats for each vector an open read (`fill_in_turn`). So `Schema::decode`
holds each field's dimension, wherever its type holds one (`[vector<N>]`
too), to 1 to `MAX_DIM`, and its `@hnsw`'s `m` to 2 to `MAX_M`, the
ranges `Parser::int_in` reads them in, and refuses the record as damage
naming the field and the range (`schema::out_of_range`: "`v`: @hnsw's
`m` is 2 to 32767, not 1099511627776"), in the browser module too. The
test is the one `IndexKind::check` asks of every schema a write makes,
and a create asks again of whatever schema it is handed
(`Schema::readable`), so no open refuses what a write took. An index
over several fields is read so too, 2 to 8 parts or the record refused
(`Schema::decode`; the fuzzer's `image` target found one of none), the
bound `check_composite` holds every one a statement or a declaration
makes to (`add_composite`), and a create asks it again of each the
schema it is handed holds, its answer that one over the same fields is
there aside, the index itself: one of one part pushed into a schema in
code was written and the file refused at its next open, until the fuzz
fix's third review's check. With a test
each, the check held a field's own vector alone: SQL's `create table t (e vector(1000000001)[])`
and `Schema::new`'s `[vector<0>]` were taken and written, and at the next
open the file was refused as damage, by every replica and every page
replicating it -- a server's file one DDL statement from not opening at its
restart (the review's finding). `whatever_a_write_takes_an_open_reads_back`
makes a schema at each edge of the ranges, a field's own vector and a
list's at every depth, every way one is made -- `Schema::new`, FennecQL's
`create` and `alter`, SQL's arrays, a declaration -- and reads each one
taken back from the image as it was made; in code the write and the read
take exactly the same fields. One test for both took 79 bytes off the
browser module (855 790 to 855 711; gzip 78, brotli 113): the check's own
refusal of a dimension went, and `m` is asked there for nothing. A graph
record carries its own `m`, which sized its node's links before the open
held its spec to the field's: it is held to the same range, the graph
rebuilt from the documents otherwise. `tests/damage.rs` makes such files
by hand -- `m` of 2^40, 32 768 and 1, a dimension of 2^40, 10^9 + 1 and 0,
a sparse one and one inside a list -- each refused read into memory,
mapped and applied by a replica, and the first killing the test binary
with the bound taken out.

That takes back a promise. A collection main made with an `m` past
32 767 -- a graph whose nodes' counts of links were already cut to 16 bits
-- or a `vector<N>` past 10^9 opened, read and wrote as it did, and every
`alter collection` of it was refused saying so and the way out
(`held_over`: drop the field and add it again within the range). Such a
file is now refused at the open as any other file holding those numbers:
told apart from a crafted one it cannot be, the check being the bytes', and
fennecdb is alpha, with no file of a user's to keep
(`a_field_made_out_of_range_before_is_refused_at_the_open`). So is a list
of vectors past the range that a version before made -- v0.2.0's check
held none below the list, and took SQL's `vector(1000000001)[]`, `fennec
import --cast e=[vector<1000000001>]` and `Schema::new`'s `[vector<0>]`.
So is a field declaring a point under 64 lists, a type of 65 levels that
v0.2.0 took ([how deep a value nests](#how-deep-a-value-nests)).
An alter refuses only the field it changes: every field it holds was read
within the ranges.

*A vector's components.* A vector holds `f32`s, and a number within an
`f64`'s range but past an `f32`'s -- `1e39`, `-1e39`, `3.5e38`: everything
from 2^128 - 2^103 (3.4028235677973366e38) on, the tie between the largest
`f32` and the next power of two going to the even one -- was read as the
`f32`'s infinity, as a `NaN` or an infinity handed over as bits (the native
library's and the browser module's vectors, `fennec_abi::with_vectors`) was
kept. Stored, JSON wrote the component as `null`, and every distance from
it was an infinity or a `NaN`. A vector field now refuses each where a
write takes it, naming the field and the element counted from 0 -- "field
`v`, element 3: a vector's component is a number at most 3.4028235e38
either side of 0" -- in `Value::coerce`, which every write meets: a
statement's literal, a parameter read from JSON or handed over as `f32`s, a
document's object (`put t $1`), a `set`, an upsert, a named statement's
argument, an import (which names the row and the component first,
`fennec_import::load`); and `near` and `rerank` refuse their query vector
so, naming its field, from a literal, a parameter or pgvector's text
(`engine::near_vector`). A `vector<N, f16>` keeps each component as the
nearest `f16`, and from 65 520 either side that is the `f16`'s infinity --
65 504, the largest, is odd, so the tie halfway to the next goes up:
refused there in its own words, where it was stored as the infinity and
read back as `null`, as `limits.html` said. A sparse vector's weights were
refused already (`sparse::normalise`), and are named by their index now. A
number too small for an `f32` is the nearest one -- 0, its sign kept, at or
under half the smallest subnormal (7×10^-46) -- as pgvector's `strtof`
reads a vector's text, refusing an infinity ("out of range for type
vector") and a `NaN` alone; in an `f16` field, 0 at or under about 3×10^-8,
half its smallest subnormal.

*Where the check is.* Once a vector, where the engine takes it:
`value::held`, one pass and no branch a component. The exact pass
(`each_held`) reads each component's bits: those under the sign order as
the magnitudes do, a `NaN`'s above an infinity's, so taken from the bound's
bits less one they borrow into the top bit exactly where they reach it,
and the pass ORs them. LLVM makes the loop four lanes at a time on
aarch64, 16 instructions for 16 components; on x86-64, inlined where a
write and `near` call it, it left it scalar, 8 instructions a component
(the release build's assembly). The browser module, built for size,
vectorises nothing on its own, and the loop ran there scalar, 18 wasm
instructions a component; written out in lanes it is 21 for four -- one
`v128.load` each, where lanes built from the elements, as `vector::simd`
builds them, took a load a lane. On aarch64 a pass over the components'
top bytes comes first (`value::tops`): a top byte is the sign and the top
seven bits of the exponent, a de-interleaving load (`ld4`) puts sixteen
components' in a register, and a signed and an unsigned maximum keep the
largest of a positive's and of a negative's -- 18 instructions for 64
components, four blocks a turn, where a block a turn took 20. On x86-64
the pass is over each component's top half (`value::halves`), in SSE2,
which every x86-64 has and the release builds ask no more than: one AND
clears the sign and the lower 16 bits, and a signed maximum of 16-bit
lanes keeps the largest -- 15 instructions for 16 components, loads and
all. Only where one reaches the bound's -- on aarch64 an `f32` from 2^127
(1.7×10^38), every infinity and `NaN` among them, an `f16` from 2^15; on
x86-64 an infinity or a `NaN`, exactly, and an `f16` from 65 280 -- does
the exact pass read the whole vector; otherwise it reads the few
components past the last sixteen.
`held_and_its_copy_answer_as_each_component_does` holds each pass to each
component's own answer, at every place of every length to 70 and at each
block's ends past it.

A `put` tests a vector it is given in its copy into the document
(`engine::held_member`, `value::held_copy`): a literal's or a parameter's
value that a vector field of its length takes (`build_docs`), and a member
of a page of documents (`document_of`). `eval` cloned it there, a
`memmove`, and `coerce` read it again. On aarch64 and x86-64 the copy is
the test's pass. On aarch64 each block is loaded and stored as it came, and
its top bytes gathered by one table lookup over its four registers (`tbl`),
31 instructions for 64 components; loaded de-interleaved and stored so,
LLVM made the pair a plain copy and gathered the top bytes in three
shuffles a block, 40. On x86-64 each register is stored as it was loaded,
19 instructions for 16 components. Elsewhere the test runs, then the copy.
A vector the copy does not pass goes the way every value goes, which
refuses it naming the element, and a literal or a parameter a `put`'s
document names is read where it is, `eval`'s call spared. The browser
module keeps the one way, `eval` and `coerce`: its bytes are what it is
held to. A `set`, an upsert's `else set`, a named statement's argument, an
expression's vector, an import and `near`'s and `rerank`'s query vector
(`engine::near_vector`) take the test alone: `near`'s is 243 instructions
on aarch64, of a request of 4.36 million, and its copy taking it would
spare some 400 more.

No pass the readers make could take it: they make a vector's `f32`s before
any field is known -- a list read the quick way is a vector until it binds,
a `[float]` or a json field keeps `1e39` as written and a typed array's
`NaN` as it came -- and a `Value::Vector` has no room to say it was
tested, so neither a parameter's bytes made `f32`s (`codec::f32s`) nor
JSON's narrowing spares the field its test. From the document to the
record nothing reads the components but the encoder, which cannot refuse:
a row written over has left its indexes by then. A key looked up by a
vector is not checked (`Value::key_as`): `=` finds a row an earlier build
stored with an infinity, as the scan does.

*What it costs.* By lldb's count of one call (`tools/instr/trace.py`,
aarch64, a 768-dimension vector), the exact pass alone was 801 instructions
where a write took it (`check_dim`, 21 on main, 822 with it) and 800 where
`near` did (`near_vector`, 32, then 832); with the top bytes first it is
249 and 243 (`check_dim` 270, `near_vector` 275). A `put` of the vector
handed over as `f32`s copies and tests it in 422 instructions (`held_copy`)
and no longer calls `eval`, `set_field`, `coerce_as` or `check_dim` for it,
nor `memmove`s it: the request's own code and the system's are 37 700
instructions, where main's are 38 122 and the exact pass's were 38 977 --
the allocator's share apart, which follows the binary's identity
(`benchmarks.md#instruction-counts`). A document of scalars is read where
it is too, `eval`'s calls spared: of a `put` of three parameters, the own
code is 114 instructions fewer. Counted a request over four identities a
build, five runs each, every run started and ended under a 1-minute load
between 1.9 and 2.6 (`tools/instr/compare.py`, a program running each as
the native library does -- `fennec_abi::prepare`, `exact`, `execute` or
`query`, `answer` -- over a database in memory): a `put` of one handed over
as `f32`s is 55 764 instructions, 321 fewer than main's 56 084 (-0.57%,
SE 50), where the exact pass made it 869 more (+1.55%); one read from JSON
231 162, 170 fewer than 231 332 (-0.07%, SE 65), where it made it 938 more
(+0.41%); a `put` of three scalars 27 388, 54 fewer than 27 442 (-0.20%,
SE 69); a `near` over 2 000 vectors under `@hnsw(cosine)`, ten rows
answered with their vectors, 4 363 599, 147 more than 4 363 452 (SE 96),
where it made it 860 more (+0.02%). Of a `near` the program's own code
moved by the test's 243 alone (lldb's count of one over 200 vectors, the
ids alone: `near_vector` +243, `run_near` +1); the allocator's share, which
four identities a build average but do not cancel, moves the rest either
way. In the module `held` is 217 bytes, out of line, the two refusals 280
(`unheld`, `query_unheld`) and their words 216 of data: 906 bytes raw, 0.3
to 0.5 KB under gzip and brotli, in each build (`make wasm`, `wasm-lite`,
`wasm-min`). The top bytes, the top halves and the copy are a native
build's: the module kept the exact pass, 8 bytes smaller in each build
since, its gzip and brotli moved by the layout alone (-132 to +120 bytes,
under the 0.3 KB `size_report.py` reads as that).

On x86-64 the release build's assembly counts it
(`x86_64-unknown-linux-musl`, `--emit asm`, each loop's instructions times
its turns, a 768-dimension vector). LLVM left the exact pass scalar where a
write and `near` inline it, 8 instructions a component: `check_dim` went
from 20 instructions on main to 6 178, and `near`'s test was 6 151. With
the top halves first `check_dim` is 773 and `near`'s test 735; a `put`'s
copy and test (`held_copy`) is 978, where main's clone copied the vector in
384 turns of musl's `rep movsq` and the exact pass then took 6 158 to test
it. The perf gate #619 proposes counts that build under callgrind: its
`core-near` and `core-near-filtered` meet `near`'s test over 64 dimensions
-- 4 turns of 15 instructions, where the exact pass took 512 -- and none of
its workloads writes a vector. AVX2 would take 32 bytes a register, half
the turns, behind a check of the CPU at the call; the release builds ask
for SSE2 alone.

*What a file holds.* A vector an earlier build stored with an infinity or a
`NaN` -- `1e39` read as an `f32`, a binding's bits, or a hook's, whose
changes no check reads again -- opens and reads as it did: JSON writes the
component as `null`, another field of its row is written as ever, `=` finds
it by a key holding it, and its vector written again puts it right
(`a_file_holding_a_component_no_f32_holds_opens_and_reads`). `near`
measures it as it is, which no distance pays for: its distance is what IEEE
arithmetic makes of the infinity or the `NaN`, ordered by `total_cmp`
(`Cand`), so the walk, the scan and a filtered search answer, the finite
rows come in the order they would without it, and the row comes after every
number -- a distance of `+inf`, a positive `NaN` -- or before it -- `-inf`,
a dot product's `+inf` negated, a negative `NaN` -- never among them
(`near_ranks_a_file_s_vector_holding_no_number_as_ieee_orders_it`). The
sign of a `NaN` the arithmetic makes is the platform's, negative on x86-64,
positive on aarch64; one a vector holds keeps its own through a sum and a
product. `_score` goes out as `null`, which finds the row to write again.
Ranking such a row last everywhere would test every distance the walk
measures, a compare and a select each, on every query, for a row no write
makes now. A function over vectors (`dot`, `l2_distance`) computes over
what it is handed, a row's vector as a literal's -- it cannot tell them
apart, and a read of a file holding one must not fail -- so `dot([1e39],
[0])` is a `NaN` still.

*In the page.* `vectorsApart` hands a JavaScript `1e39` over as the
`f32`'s infinity, as `Float32Array.set` makes it, and the module refuses
it as a server reading the digits does; it is not exact, so a list of
numbers asks for it as JSON and keeps it as written. A typed array goes
over whatever it holds, a `NaN` and an infinity among them, as a native
binding hands its `f32`s, and the module names the element: in the JSON a
`NaN` was `null` and the array an object, which no vector field takes. An
array's `NaN` or infinity stays in the JSON, `null` as a server is sent
it.

*Grammar epoch 3.* A named statement is stored as its text and read again
at every open ([named-statements.md](named-statements.md#what-is-built),
*Grammar epoch 3*):
a definition main stored holding a number these ranges refuse -- `fuse k
2000000` or `99999999999`, `near ... ef 0` (main read 1) and natively `ef
5000000000`, `rerank ... candidates 0`, a parameter's `vector<N>` past
10^9 -- no longer reads, and is marked broken, told to define it again; a
bound one refuses every write that would wake it. So `GRAMMAR_EPOCH` is 3
(`a_number_epoch_3_refuses_marks_a_stored_definition_broken`).

One helper and one message: the browser module grew 431 bytes, 373 gzip
and 388 brotli (`make size-report BASE=origin/main`) -- `int_in` 283,
`codec::get_usize` 155, `hnsw_args` 131 and 24 of strings, less
`data_type`'s two refusals of its own (110) and `IndexKind::check`'s one
message for both kinds of vector (29); `altered`, one copy of
`Schema::new`'s call for `add` and `rename`, is 160 bytes against the 155
it took out of `execute_inner`. The review took 103 bytes off the branch
as it was: the file's refusal in the varint's own words, one "a vector's
dimension" in the parser, plain `` `k` `` and `` `candidates` `` for `fuse`
and `rerank`, `fuse k` in `Select::check` and the alter's refusal natively
alone (98 bytes and 0.7 KB of the module). Reading `@hnsw(..)`'s number
once before its key was 33 bytes more, a function of its own for the
range's test, and is not done.

### How deep a value nests

**A value read off the bytes nests no deeper than JSON's limit.** A
document's field in a file, a primary's record a replica applies, a page's
image in the browser module: each value of it nests at most
`codec::MAX_DEPTH` lists and objects, `value::MAX_JSON_DEPTH`'s 64, the
most any write makes. A json field's value is held to it as it is written
(`json_value`), a typed list's by its type, which `Schema::new` holds to
the same 64 (`DataType::depth`: a list a level, a point -- `[lon, lat]`
once read -- one, a json value all 64, so a list of json is refused at any
depth, `[[json]]` as `[json]` was) and every reader of a type counts as it
reads, recursing into none: the parser (`Parser::data_type`, "a list type
nests at most 64 levels"), a declared schema's text (`declared::type_named`)
and a file's schema (`codec::decode_type`, refused past it as damage).
Past it the bytes are damage or a file made to hurt: `decode_value`, the
skip and a path's read refuse them, `Error::Corrupt` naming the limit --
"a value nests more than 64 levels deep" -- where the decoder recursed a
level at a time and a record of 100 000 nested lists, 200 KB, overflowed
the stack, which aborts the process: a server on a read of its file, a
replica on its primary's record, the browser module on a page's image
(`tests/damage.rs`: the open, the read and the apply, each refused with
the stack whole, and each aborting the test binary with the bound taken
out). An open reads no document ([indexes.md](indexes.md#lazy-indexes)),
so such a record is refused where something reads it or past it: a read,
an index's build, a vector index linked at the open -- which reads each
document's vector past the fields before it, and refuses the open.

*What it refuses that a version before opened.* Three kinds of file, all
pathological. A field declared `[[json]]`, which a version before took
(`[json]` alone was refused), holds a json value of up to 64 levels inside
its two lists, 66 in all: a row whose value nests past 64 so is refused
where it is read. A field whose type nests more than 64 lists, which
no version bounded: its schema's type is read past the limit
(`decode_type`), and the file is refused at the open. And a field
declaring a point under 64 lists, a type of 65 levels, which v0.2.0 took
(it bounded no type's depth): the point is a level of the type as it is
of the value it reads as, and the file is refused at the open alike --
read, as the fuzz fix's second review found, the schema opened and every
row's point was refused at each read. No write makes any of them now:
`Schema::new` refuses each type -- every statement's, FennecQL's and SQL's,
a declared schema's, an import's and an `alter`'s added field go through
it -- and a create holds whatever schema it is handed to the same tests
(`Schema::readable`: the depth `Schema::new` holds a type to, and
`IndexKind::check`, whose `schema::out_of_range` is the test the open
reads a schema with), at the one place every collection is made. A
schema's fields are public, and until the fuzz fix's third review a
create took one built in code past `Schema::new` as handed and wrote it,
the file refused at its next open; the damage tests now make such a
file's record by hand
(`a_point_past_the_depth_a_type_nests_is_refused_where_a_file_is_opened_and_applied`).
v0.2.0's fixture set holds one of each, written by its shell
(`deep.fennec`, `refused-lists.fennec`, `points-deep.fennec`, and
`refused-dims.fennec`, a list of vectors past a dimension's range), and
its compat test holds what this build does with each (`ON_PURPOSE`,
[compatibility.md](compatibility.md#fixture-sets)): the deep row's `get`,
`del` and `set`, and a `put` writing over it, refused in its words, and a
`compact` taken, copying the row as it is; dropped, its field is skipped
as a read skips it, depth-bound, so the row reads -- and its `del` works
-- only where no field is declared after the dropped one, a field added
after it refused in the same words; and a `compact` taken, keeping the
dropped place and copying the row as it is. Dropping the field never frees the file by itself: the way out
on 1.x is to drop the field where it is its collection's last and delete
the row (or write over it), and where a field follows it, to read out the
rows that read, drop the collection and make it again. The other three
are refused at the open.
The 1.x contract names all three, a schema's number past its range beside
them, as the exceptions to "1.x opens every file written from v0.2.0 on",
with what each still answers and the advice the first 1.x release's notes
give ([compatibility.md](compatibility.md#what-1x-does-not-read-of-020s-files));
`compat.yml` has 0.2.0's own server write the first two (a3, a3b).

*A point is a level, as its type is.* A point's bytes (`TAG_GEO`) read as
the list `[lon, lat]`, which `DataType::depth` counts as a level, but the
decoder counted none: 64 lists around a point read as a value 65 levels
deep, whose own bytes written back were refused -- the `codec` target's
finding, CI's `fuzz-smoke` red from the day the fuzzer landed. The point
is a function of its own now (`codec::decode_point`, `#[inline(never)]`,
as a list's and an object's read is, `decode_at` handing the depth on
untested) refused past the limit, and the skip tests it in its arm; a
file's schema is refused a point under 64 lists (`decode_type`), as
`Schema::new` refuses one. No file a write made reads otherwise: a write
puts a point's bytes only as a `geo` field's whole value
(`encode_value_as`; a `[geo]` field's points go as the lists of two
floats they read as), and every field's type counts the point as a level
(`DataType::depth`), so no value of a type `Schema::new` took nests past
64. A sparse vector's dimension and the steps
between its indexes are `u32`s, read whole or refused
(`codec::get_within`): `as u32` read a dimension of 2^32 + 16 as 16.

A length counting items of several bytes -- a vector's `f32`s, a
half-precision vector's halves, a sparse vector's weights -- is multiplied
saturating, and `take` refuses what passes `usize` as longer than the
bytes ("length overflow"): `n * 4` wrapped in a release build, so a vector
declaring 2^62 `f32`s took none of the bytes after it and read as empty,
and a half-precision one declaring 2^63 asked for its whole `Vec` before a
byte was looked for (capacity overflow, a panic). A function of its own
returning the refusal, checked, was 102 bytes of the module and a branch
at each of six sites, for what `take` already refuses. A
bool the bytes end before is refused by the skip as by the decoder:
stepped over unseen, it left the position past the end, and a compact's
copy of the bytes it skipped (`schema::reclaim`) sliced past them.

*What the bound costs.* Tested in the arms of the decoder's match, as the
first version of this change tested it, the depth was an argument live
across every value's read, and every value paid about two instructions,
not the list or object alone -- "some 11 to 14 instructions a list or
object", as that version read its trace, was the whole value's cost laid
on its three containers. So the decoder tests it where a list or an
object is read, functions of their own (`decode_list`, `decode_object`,
`#[inline(never)]`), `decode_at` handing it on and no more. Measured as
the retired instructions of a probe built release with LTO
(`/usr/bin/time -l`, 5 million loops, the start-up's taken off, three
runs each within half an instruction) at the base, at the first version
and here: a row of eight scalars decodes in 1 763.3, 1 779.1 and 1 763.3
instructions, and an object holding a list of three floats, a text, an
object of two and a 4-dimensional vector in 5 352.3, 5 394.5 and 5 359.0,
about two a container now, the calls they are. The skip keeps the depth
in its match: its eight skips of the row take 556.0 instructions at the
base and 570.0 so, the object's 906.0 and 934.0 (+2.5% and +3.1%). The
browser module grew by 1 977 bytes, 826 gzip, with every refusal the
fuzzer and its review brought ([conventions.md](conventions.md#fuzzing);
`make size-report BASE=f104d32e`): the codec 501 -- `decode_list` and
`decode_object` a function each, 97 more than the arms they were -- the
schema 632 (the ranges' refusal 274, written out rather than formatted,
where an `i32` literal had brought `i32`'s formatting, 307 bytes), the
store's two refusals 340 and the graph's 86.

### A SQLite file's lengths

**A SQLite file's lengths are held to the file before anything is
allocated, and its walk reaches a page once.** `fennec import`'s reader
(`crates/fennec-import/src/sqlite.rs`) reads a file it did not write: a
cell's payload length is a varint of the file's, and `Vec::with_capacity`
of one declaring 2^62 bytes ended the import -- capacity overflow, or the
allocator's abort -- before the length met the file; it is held to the
file's length now, as the cell's page is entered (`Walk::cells_apart`,
which refuses the page before a row of it is yielded) and again where the
payload is allocated (`Pager::payload`, `Pager::held_to_file`: no file
reaches this one, which reads the same length from the same bytes, and a
unit test holds it), as a wire message's is held to `proto::MAX_MESSAGE`
(`proto::zeroed`). A page's
usable part is held to SQLite's own floor of 480 bytes (`MIN_USABLE`),
which the overflow arithmetic (`local_len`) stands on. And a column's type
is read a character at a time (`take_type`): a space of two bytes, U+00A0,
read a byte at a time began a word that ended at once, and the reading
never moved on.

*A walk reaches a page once, whatever kind of page it is, and holds a
page and a row.* A page of a SQLite file is one node of one b-tree or one
page of one overflow chain, so a walk keeps a bit a page of the file
(`Reached::reach`) and marks a page as it is named -- a b-tree's child as
its parent is entered, an overflow page as its chain reaches it -- refusing
one reached twice by any path, naming it, and a page past the file's pages
before it is read. Before G14's review (finding C3) the bits covered b-tree
pages alone: an interior page naming itself or a page above it was
refused, but an overflow chain naming a page it held went round, reading
the one page as each next part of the payload, and a chain naming a b-tree
page read the page as the end of a row and then walked it as a node. A
chain is as long as its payload needs and no longer (`Pager::chain`): the
pages the bytes left need, the last naming no page after it, as SQLite
writes it and its `integrity_check` holds it ("overflow list length").
A page's cells are held apart as it is entered (`Walk::cells_apart`): each
begins past the header and the cell pointers and ends inside the usable
part, and no byte is two cells' (a bit a byte of the page), so a pointer
repeating another or pointing into it is refused. And a cell's payload is
read when the cell is yielded (`Walk::leaf_cell`), where every cell of a
leaf was read as the leaf was entered: the review's leaf, of 64 KiB pages,
whose 28 660 pointers named one cell whose payload was the file's length
over a chain naming itself, made a 192 KiB file ask for 28 660 copies of
itself, 5.2 GiB, and a 1 MiB file for 28 GiB, `--count` too -- 197 MB at
1 000 pointers, as `tests/sqlite.rs` counted it. What a walk holds at once
is a page (read into one buffer, `Walk::page`), a bit a byte of it, a bit
a page of the file, the pages named and not yet entered (4 bytes each, a
page at most once since a page is reached as it is named) and the row it
yields, whose payload is at most the file's length and is read from pages
no other row reads; the overflow pages are read through one more page
(`Pager::spare`). The test holds the review's leaf, at 1 000 pointers and
at 28 660, to under four of its pages, counting the bytes its thread
allocates (`tests/held.rs`, the test binary's allocator) rather than
timing it; and a leaf of ten rows of 20 301 bytes spilling over 40
overflow pages each to two pages and a payload counted, and the payload
and its row read (`a_walk_of_spilling_rows_holds_two_pages_and_a_payload`:
read as the leaf was entered, the walk held 204 682 bytes at once, where
the bound is 25 421).

*A row is as wide as SQLite lets a table be, and an import holds a batch
by its bytes.* A row holds a value for each column its table declares,
whatever its record holds -- a record of one byte too -- and each column
it lacks a copy of its default. A walk held a page and a row, but the row
was the file's to size: G14 F2b's review made a 384 KiB file of 64 KiB
pages whose `CREATE TABLE t("","",...)` declared 87 376 columns over 2 000
three-byte rows, 2.8 MB a row as read, and `load::run` held its `--batch`
of 2 000 rows at once, some 12.6 GB; `Schema::new`'s duplicate check, each
name against each before it, made 3.8e9 comparisons of it. A table is held
to SQLite's own ceiling, 32 767 columns -- `SQLITE_MAX_COLUMN`, 2 000
unless a build raises it, can be raised no further -- counted before a
column is read and refused naming the table (`MAX_COLUMNS`; the review's
file is refused holding its `CREATE TABLE` text three times over and two
of its pages, under three times its length,
`a_table_past_sqlites_column_ceiling_is_refused_as_it_is_opened`, the
body's pieces read one at a time where a vector of them was 2 MiB), and
`Schema::new` looks a name up in a set. A row is then a value a column, 32
bytes each, at most 1 MiB of them, its texts and blobs within its payload
and its defaults within the `CREATE TABLE` text, each at most the file's
length: as it is read a row holds its payload and its values, about twice
the file at most, more where a text is not UTF-8, each such byte U+FFFD's
three. And a batch is put once it holds `BATCH_BYTES`, 16 MiB, of its
rows, or `--batch` rows, whichever comes first: 16 MiB is the most the
engine holds of an open block before it spills it into the file
(`SPILL_AT`), and a batch is one `put`, one block, which the engine holds
again as its documents, and as their frames twice until the block lands
-- in its record and in the store, each less than the batch -- beside the
frames the store holds since its file was opened, up to `HANDOVER_AT` (16
MB). A batch holds under `BATCH_BYTES` and the row that reached it, which
the engine copies with the rest, so an import holds about five times
`BATCH_BYTES` and its largest row at most, whatever its source declares.
Rows under 8 KiB each, 2 000 of them, never reach it, so `--batch` alone
decides for them, as before. A file of 128 KiB whose 2 000 three-byte rows
read 46 KB each -- 199 columns named `""` with a default of 150 bytes --
held 339 MB at once in `load::run` before
(`an_import_holds_a_batch_by_its_bytes_not_its_rows`, counted as above),
and 74 MB now, under five times `BATCH_BYTES`.

*A row is counted once, from sizes known before its values are looked
at.* A row's count is its fields' pairs and names, once a plan
(`load::fields_bytes`), and what its source read (`Source::next_counted`): a
SQLite row its record's length, which holds its texts and blobs, what
decoding a text made it grow by (`decode_text`: bytes that are not UTF-8
become U+FFFD's three each, a UTF-16 unit up to three bytes, added as the
text is made, where valid UTF-8 is copied as it is), and the defaults of
the columns it lacks, summed once a table (`Table::absent`), each copy its
default's length; a PostgreSQL row and a change of `--follow` their
values counted one by one (`load::values_bytes`), since a cell's text a
`jsonb`, an array or a vector may make more of. Adapting a value to its
field makes one larger than it was read: a number made text, up to 20
bytes as an integer and 327 as a float, which Rust writes digit by digit
(`-5e-324` is `-0.` and 324 decimals), added by the capacity it got where
`adapt` allocates it (`load::built`) -- counted as the most a field could
make, each text field of a narrow row would count 327 bytes on every row.
A text read into a `json` field is passed on as text and kept so by the
engine, and bytes made a vector are as many bytes, so nothing else grows.
So a row holds nothing past its count but the allocator's rounding, and a
batch, put once its count reaches `BATCH_BYTES`, holds under it and the
row that reached it. The second round counted each value as its document
was built, on the premise that adapting a value -- a text read into a
`json` field, bytes made a vector -- makes it larger, which neither does:
some 75 instructions a row, 0.66% of a million-row import of an id and
three small columns (11.269 billion instructions against 11.343, four
runs each in turn, macOS's `time -l`), the narrowest rows the most.
Counted once a row, the same import, each build under six re-signed
UUIDs and run three times each ([benchmarks.md](benchmarks.md#instruction-counts),
the mean of the copies' medians, standard errors 1.8 to 4.6 million),
retires 10.474 billion instructions, the same tree with the count taken
out 10.450, the second round 10.511 and `train-d` 10.603: the count is
some 24 instructions a row (two standard errors 12), where the second
round's was some 60, and the branch retires 1.2% fewer than `train-d`:
the first round's walk, which reads its pages into one buffer where it
allocated one a page, took 175 a row off (`e7d6b6e7`, 10.427), and the
later rounds' reader, the count aside -- a lacking column's default read
for it, a text's decoding growth carried -- put 23 back. The count asked
for in a call of its own after the row (`row_bytes`) measured the same,
26 a row; it comes with its row (`Source::next_counted`).

*A table's columns are read where SQLite puts them.* A record holds a
value a column by position, so a column the reader misplaced took its
neighbour's values, silently, and the import went on (the review's finding
C7, each case a file SQLite 3.51 wrote, kept in `tests/sqlite-files/` with
the commands that made it). The `CREATE TABLE` text is SQLite's as written,
comments and all, and rewritten by `ALTER TABLE`: a comment is a space
(`strip_comments`), where a comma in one split a column in two and a quote
ran on over the columns after it; the body opens at the first parenthesis
outside a quote (`create_body`), not one in a quoted table name. A VIRTUAL
generated column is in no record -- SQLite computes it as the row is read
(`sqlite3TableColumnToStorage`) -- so it is left out of the rows and named
in the import's summary (`Source::left_out`) and in the refusal of a flag
that names it (`map::plan_of`), which said the source had no such column; and
a STORED one is in the
record where it is declared and imported as a plain field, its expression
not; the importer computes no expression. A column named `""` was dropped;
it keeps its place as `column<N>`, N its place from 1, SQLite's own name for
a result column with none (`sqlite3ColumnsFromExprList`), refused in words
where another column has that name. A row written before an `ALTER TABLE
ADD COLUMN` lacks the columns added after it, and SQLite reads each as its
default made a value of the column's affinity (`sqlite3ColumnDefault`,
`valueFromExpr`): `TEXT DEFAULT 5` is `'5'`, `NUMERIC DEFAULT '3.0e+5'`
300000, a bare name a string; they were read as `NULL`, a `NOT NULL
DEFAULT 7` column's too (`Absent`). Into a table holding rows `ADD
COLUMN` takes only a default `valueFromExpr` reads as a constant -- a
number, a string, a blob, `NULL`, `TRUE`, signs before any of them,
`CAST`, parentheses -- and the reader reads each with its rules
(`default_of`): a sign before a number taken with it but for a hexadecimal
one past 32 bits, any other `-` the value made a number
(`sqlite3VdbeMemNumerify`, a real equal to an integer within 2^51 an
integer) and negated, `+` passed over, `CAST` the value read with the
type's affinity and made one of it (`sqlite3VdbeMemCast`), a hexadecimal
number of up to sixteen digits an i64's bits, a real token under no
affinity a real. Read as one literal before, `(-(-5))`, `+'x'`, `-'5'` and
`(CAST(5 AS TEXT))` refused the row that needed them (G14 F2b's review),
`0x100000000` read as its text where SQLite reads 4294967296, `DEFAULT
1.0` as 1 where SQLite reads 1.0, and `TEXT DEFAULT 012345678901` as
written where SQLite reads `'12345678901'` (`tests/sqlite-files/
constants.sqlite`, 23 defaults as SQLite 3.51 read them in the older row).
SQLite reads such a default one way in a row written before its column
and stores another in a row written after: `CAST('1e5' AS INTEGER)` is
100000 in the first and 1 in the second, its cast's affinity applied to
`'1e5'` first in one and not in the other; the reader reads the older
row as SQLite does, and the newer holds what SQLite stored. A default the
reader does not read so refuses the row that needs it, naming the table,
the column and the default: what SQLite reads as no constant --
`CURRENT_TIMESTAMP`, an expression -- which `ADD COLUMN` takes only into
a table holding no row, so that no row SQLite wrote lacks it; and the
constants SQLite reads by its own formatting of a real as text, which its
versions changed (3.51 writes `9.22337203685477581e+18`), by a text's
numeric prefix (`-'5 apples'` is -5), or by taking a blob's bytes as text
or a text's as a blob, in the file's encoding (`(-(-1.5))` in a TEXT
column, `(CAST(x'41' AS TEXT))`, `(CAST(7 AS BLOB))`), and one nested
past eight parentheses (`DEFAULT_DEPTH`, the bound on the reading's
recursion), which SQLite reads. A
constraint is read as tokens (`tokens`, `constraints`): `PRIMARY KEY` in a
default's string made a rowid alias, whose values the rowid replaced. The
rowid alias is SQLite's: an `INTEGER` column that is the primary key,
named by a column's constraint or the table's `PRIMARY KEY(..)` in any
case, with `ASC`, `DESC` or `COLLATE` and after a `CONSTRAINT`'s name --
each of which the reader missed, reading the column as `NULL` -- but not
one declared `INTEGER PRIMARY KEY DESC`, SQLite's own exception, which
keeps its value in the record and was replaced by the rowid. A WITHOUT
ROWID table is refused as it is found (`find_table`), by its name, so
`--dry-run` and `--count` say so too; a STRICT table's records are any
table's.

*A file is read only where it holds what its side files do not.* SQLite
keeps two beside a database it writes, named by the file's name and a
suffix: a non-empty `-wal` holds changes not yet checkpointed into the
file, and a `-journal` whose first byte is not zero is hot (SQLite's
`hasHotJournal`), left by a writer stopped inside a transaction whose pages
it may have spilled into the file. Only `-wal` was looked for: a file
beside a hot journal was read torn, what was never committed imported. Both
are refused (`check_side_files`), each saying what to do -- a checkpoint,
or one read with SQLite, which rolls the journal back. A journal whose
header PERSIST mode zeroed, or one never synced, is not hot, as SQLite
holds. They are looked for where SQLite keeps them: on Unix beside the
file a symbolic link leads to, its VFS resolving the database's path
(`unixFullPathname`) -- looked for beside the link, a hot journal beside
the file it leads to was missed and the file read torn
(`a_hot_journal_beside_a_linked_files_target_is_refused`); on Windows
beside the path as named, as its VFS keeps them. The path is resolved once
an import (`resolved`), and the file read is opened by it as its side
files are looked for beside it: resolved to look and opened by the path
as given, a link moved between the two had its side files checked for
another file than the one read. Each is looked at before it is opened,
and one that is no file -- a FIFO, a device, a socket, a directory -- is
refused by its kind, where a FIFO named `-journal` held the import in its
open for ever, waiting for a writer
(`a_side_file_that_is_no_file_is_refused_not_waited_on`, its wait bounded:
before, it met its 60 s bound). The journal, the side file read, is opened
with `O_NONBLOCK` -- each target's number, as fennec-server's hand-over
takes its flags, none where it was not read -- and refused again by the
kind of what was opened (`side_opened`, `fstat`): a FIFO swapped in
between the look and the open, by whoever writes the directory, is
opened without waiting for a writer and refused, where `File::open`
waited on it (`a_side_file_swapped_for_a_fifo_is_refused_not_waited_on`,
which calls the open itself: opened as before, it met its 60 s bound). A
non-empty journal that cannot be read is refused, where it was taken as
not hot.

*A file's text reaches a terminal escaped.* A table's or a column's name
and a default's text are the file writer's, and the summary's warning
lines and an import's errors carried them as they were: a column named
`ESC ] 0 ;` retitled the terminal. Each is shown with its control
characters and the characters that reorder a line escaped as Rust writes
them, and at most 512 bytes (`shown`, which is
`fennec_wire::client::peer_text`, the function a PostgreSQL server's words
go through, G14 F2a: one escape for both sources), held by
`a_files_names_reach_the_terminal_escaped` and, through `fennec import`,
fennec-cli's `a_sqlite_files_names_reach_the_terminal_escaped`.

Each is a test of `tests/sqlite.rs`, on a file made by hand or one SQLite
wrote, and the fuzzer's `sqlite` target runs the reader over every seed's
mutations ([conventions.md](conventions.md#fuzzing)): its inputs reach
256 KiB, four pages of SQLite's largest, 64 KiB -- at 64 KiB a file of 64
KiB pages held page 1 alone, and the paths of large pages were never
fuzzed -- and its seeds are the tests' files, hand-made and SQLite's. Each
run writes its input as a file, now up to four times as long: 80 000 runs
took 65 s on an M-series Mac where 64 KiB inputs took 36, run back to
back, so the smoke gives it 45 000, about 37 s at that rate, which reach
some 3 570 edges where the 64 KiB inputs' 80 000 reached 2 431.

## Profiles

**Profiles differ on purpose.** `fennec-cli` uses the `cli` profile (`panic =
abort`, single process, nothing to recover). `fennec-server` stays on `release`: a
panicking connection thread unwinds and drops only its own request. A cold
crate is built for size in the profile it is cold in: in `cli`, `fennec-http`, which the shell reaches only for
`backup`, `archive` and `restore`, waiting on the network and the disk,
and for `fennec mcp`, waiting on a model (16.3 KB of the released binary,
measured before `mcp`); in `release` and `cli` alike, the S3 client and the archive
([fennec-bucket](#the-bucket-client), [fennec-archive](#the-archive-crate)),
which no request or write runs but a bucket home's fence, as fast at either level. Not the importer, whose SQLite import of
200 000 rows took 285 ms against 251 for 32.6 KB, nor the root crate, which
built for size made the binary 129 KB larger (`make size-report BIN=fennec`).
In `ffi` no crate is: the parser and fennec-abi, built for size, took 128
and 96 KB off the native library and cost a put 16-21% and a replica's
change of one row 17-29%
([native-and-sync.md](native-and-sync.md#where-the-librarys-bytes-went)).
Both binaries hold 72 KB of the standard library's backtrace symbolizer
(`gimli`, `addr2line`, `rustc_demangle`, `object`), which only a nightly
`build-std` leaves out. No profile a release builds checks its
arithmetic; `fuzz` and the test profiles do. `overflow-checks` in
`release` cost the gate's open 6.87% on arm64 and the server 102 400
bytes ([conventions.md](conventions.md#arithmetic)).

### Where the binaries' bytes went

Between v0.1.12 (2026-10-25) and v0.2.0 (2026-11-11) the x86_64 musl
tarball's `fennec-server` grew from 5 168 544 bytes to 8 174 128 and
`fennec` from 3 168 800 to 4 852 496; aarch64-apple-darwin's from 4 424 944
to 6 891 744 and from 2 457 696 to 3 702 400. TLS came in between them, and
no pull request measured the rest: the size job of every pull request read
the browser module alone then (the binaries too since,
[benchmarks.md](benchmarks.md#a-pull-requests-bytes)), and the binaries' budgets
([benchmarks.md](benchmarks.md#binary-sizes)) took the sizes of their day as
their baseline. Here is that growth, and what came after it to this tree
(train-h, #746, at `05e77fdb`), by crate: `make size-report
BIN=fennec-server BASE=v0.1.12`, then `BASE=v0.2.0`, and the same two for
`BIN=fennec`, with `FEATURES=none` (the server) and `FEATURES="import backup
mcp"` (the shell) for the same tree without TLS. The report goes two path
levels deep and names ten functions; a module a level deeper
(`engine::maintenance`) and a sum over many functions (the sorts,
`Debug::fmt`, drop glue) below are the same builds' functions as its
`measure_native` reads them, grouped further by hand.

The figures are aarch64-apple-darwin's, the machine the reports ran on: each
build keeps its symbols and is then stripped by `strip -x`, within a
fraction of a KB of what the profile's own strip writes. One compiler built
every side -- rustc 1.100.0, the head's pinned release, which the report
names for a base whose `rust-toolchain.toml` says `stable`, as both
releases' do -- so a difference is the code's. The tarballs were built by
the compiler of their day, which puts the same code within 0.7% of them:

| bytes | v0.1.12 | v0.2.0 | this tree | v0.1.12's tarball | v0.2.0's |
| --- | ---: | ---: | ---: | ---: | ---: |
| `fennec-server` | 4 441 624 | 6 924 936 | 7 388 936 | 4 424 944 | 6 891 744 |
| `fennec` | 2 474 344 | 3 702 536 | 3 918 424 | 2 457 696 | 3 702 400 |

No x86_64 musl table was made: Docker on this Mac is an arm64 machine, and
six fat-LTO builds under x86_64 emulation would have taken past the hour
they were given. The x86_64 musl tarball's server grew more, +3 005 584
bytes against aarch64-apple-darwin's +2 466 800, which no table here splits.

**`fennec-server`** grew 2 947 312 bytes, 2 483 312 of them by v0.2.0. Its
code by crate is 70.2% of that; with its unwind tables, TLS's constants and
the files it embeds, 92.6% is named below. TLS alone is 1 225 344 bytes of
it (41.6%): this tree's server is 6 163 592 bytes without it.

| KB | v0.1.12 | v0.2.0 | this tree | growth, bytes | what it gained |
| --- | ---: | ---: | ---: | ---: | --- |
| fennec_http | 832.5 | 1 292.2 | 1 396.7 | +577 724 | To 0.2.0: schedules (`schedule`, 52 KB, #484-#491), webhooks (`hooks` and `tenant_hooks`, 67 KB, #496-#514), named statements over HTTP (#430-#443), HTTPS served (`conn`, #465) and chunked bodies (#460), gzip answers (#556), the OpenAPI document (#537), ES256 tokens and their issuers (#406, #407), `--request-rate` (#554), `If-Match` (#542). Since: replication's streams and a seed in parts (`replication` +35 KB, `sse` +15 KB: #665, #667, G14 F1 in #678), G14's HTTP edge (#677) |
| fennec_core | 1 096.3 | 1 381.8 | 1 502.6 | +416 020 | To 0.2.0: named statements (`named` 57 KB, `engine::stored` and `engine::call` 60 KB: #423-#443), schedules' due times (`engine::due`, #485), webhooks' records (`engine::hooked`, #498), write-bound statements (`engine::bound`, #472), a block undone through a panic (`engine::rewind`, #475, #512), the accent fold (#488), Windows (#518, #521). Since: a compact in turns, beside the database, keeping its places (`engine::maintenance` +28 KB, `store` +25 KB: #684, #692, #698, #699, #702, #707), a copy's times of its primary's writes (`times`, 14 KB: #734), file modes and a stepped release (`fs`: #678, #709), a worn graph rebuilt (`vector`: #694, #697) |
| rustls | -- | 371.3 | 371.9 | +380 776 | TLS (#461, #465, #467): the handshakes (`client` 102 KB, `server` 58 KB) and their messages (`msgs` 98 KB) |
| core | 443.4 | 594.7 | 617.5 | +178 248 | The standard library's generics, for the new code's types: drop glue (`core::ptr` +105 KB; 1 599 copies, 318 KB, at this tree), formatting (`core::fmt` +40 KB), sorts (`core::slice` +23 KB) |
| ring | -- | 159.1 | 159.1 | +162 912 | TLS's cryptography: its C and assembly 96 KB, its Rust 63 KB |
| fennec_ql | 181.7 | 258.3 | 257.6 | +77 796 | The parser's named statements, hooks, schedules and webhooks (`parser` +68 KB: #423, #466, #484, #496) |
| fennec_server | 93.1 | 120.6 | 156.4 | +64 804 | To 0.2.0 its `main` (+28 KB): the flags and the start of TLS (#465, #467), schedules and webhooks (#487, #490, #506, #507), `--request-rate` (#554), gzip (#556), Windows (#518-#522). Since: a node's `serve_dir` and `main` (+26 KB, G14's edge in #677), the mirror's follower holding no lock (`mirror` +7 KB), a root start dropping to its user (`user`, #653) |
| alloc | 77.0 | 111.3 | 135.9 | +60 372 | Generics: collections, `Vec`, `Arc`; since 0.2.0, reads to the end (`alloc::io` +16 KB) |
| webpki | -- | 35.3 | 35.4 | +36 224 | TLS: a certificate's chain checked |
| fennec_wire | 21.2 | 29.0 | 54.4 | +34 068 | G14's PostgreSQL client since 0.2.0 (`client` +25 KB, #677): verify-full, SCRAM bound to TLS |
| fennec_tls | -- | 16.4 | 27.8 | +28 488 | The crate (#461); since, a channel binding's certificate hash (#677) |
| hashbrown | 34.8 | 46.8 | 49.2 | +14 748 | Generics: hash tables |
| std | 85.3 | 94.9 | 99.2 | +14 272 | Threads, files, the network |
| fennec_abi | 16.4 | 26.9 | 29.0 | +12 864 | Named statements' and hooks' answers |
| rustls_pki_types | -- | 11.3 | 11.3 | +11 556 | TLS |
| fennec_import | 78.5 | 83.3 | 77.3 | -1 176 | |
| the rest of the code | | | | +84 | |
| **code** (`__text`) | 3 038.3 | 4 711.8 | 5 059.5 | +2 069 780 | |
| unwind and exception tables | 478.5 | 722.2 | 781.7 | +310 476 | The code's own: `release` unwinds, a connection's panic dropping its request alone ([above](#profiles)); 115 248 bytes of them TLS's |
| TLS's constants and strings | -- | | 294.5 | +301 592 | ring's precomputed curve tables (P-256's 151 552 bytes, Curve25519's 24 576) and the root certificates, this tree against itself without `tls` |
| files embedded | 520.6 | 564.0 | 565.4 | +45 934 | studio's pages and the client they import (`web/builder.js` +12.4 KB, `studio/schema.js` +12.1 KB, `web/http.js` +10.4 KB, the statements' views +8.5 KB) |
| left | | | | +219 530 | |

Left (7.4%): the rest of the code's constants (`__TEXT,__const`, +102 742
beyond TLS's and the files), vtables and other relocated pointers
(`__DATA_CONST,__const`, +35 696), panic messages and other strings
(`__cstring`, +26 111), the file's own tables and page padding (+49 717,
the report's row of no section), data and stubs (+5 264). A constant
carries no name a crate can be read from -- the compiler emits most of them
anonymous -- so these are by section.

**`fennec`** grew 1 444 080 bytes, 1 228 192 of them by v0.2.0. Its code by
crate is 72.6%; with TLS's constants and the unwind tables 94.2% is named.
TLS is 764 160 bytes of it (52.9%), for `fennec import`'s `sslmode`, its
crates built for size ([above](#profiles)): this tree's shell is 3 154 264
bytes without it.

| KB | v0.1.12 | v0.2.0 | this tree | growth, bytes | what it gained |
| --- | ---: | ---: | ---: | ---: | --- |
| fennec_core | 865.3 | 1 083.1 | 1 151.8 | +293 340 | As the server's: to 0.2.0 named statements (`named` +57 KB, `engine` +126 KB); since, a compact in turns (`store` +17 KB), file modes (`fs` +11 KB), the graph (`vector` +9 KB) |
| rustls | -- | 164.1 | 160.7 | +164 588 | TLS to PostgreSQL (#467), at `opt-level = "z"` |
| ring | -- | 97.1 | 97.1 | +99 388 | TLS's cryptography |
| core | 274.9 | 354.6 | 363.7 | +90 948 | Generics: formatting (+33 KB), drop glue (+34 KB), sorts (+17 KB) |
| fennec_ql | 167.9 | 235.6 | 238.8 | +72 548 | The parser's named statements, hooks and schedules (`parser` +63 KB: #423, #466, #484) |
| fennec_http | 106.0 | 145.8 | 167.5 | +62 980 | To 0.2.0 `api` +16 KB, `fennec mcp` +7 KB, a dial over TLS +7 KB; since, the sealed format's version 3 (`archive` +16 KB, `seal` +3 KB: G14, #677) |
| fennec | 162.4 | 208.0 | 215.3 | +54 112 | `fennec types` for named statements (`types` +15 KB, `langs` +15 KB: #442, #443), `backup` +10 KB |
| fennec_wire | 18.9 | 25.0 | 53.5 | +35 416 | G14's PostgreSQL client (#677) |
| fennec_tls | -- | 19.2 | 32.4 | +33 180 | TLS |
| alloc | 59.0 | 84.3 | 90.4 | +32 200 | Generics |
| fennec_import | 93.4 | 96.5 | 124.2 | +31 504 | G14's SQLite reader (`sqlite` +26 KB, #677) |
| webpki | -- | 28.6 | 28.6 | +29 272 | TLS |
| (outlined by LLVM) | 11.4 | 31.8 | 34.3 | +23 468 | What LLVM's outliner made of the crates built for size: fennec-http's, and TLS's since 0.2.0 |
| std | 76.3 | 80.2 | 83.9 | +7 760 | |
| rustls_pki_types | -- | 7.0 | 7.0 | +7 140 | TLS |
| hashbrown | 10.7 | 12.8 | 15.1 | +4 468 | |
| the rest of the code | | | | +6 684 | ring's C outside its names +3 408, fennec_abi +2 572 |
| **code** (`__text`) | 1 924.3 | 2 758.0 | 2 948.7 | +1 048 996 | |
| TLS's constants and strings | -- | | 292.8 | +299 831 | As the server's |
| unwind and exception tables | 52.3 | 61.2 | 63.3 | +11 328 | `cli` aborts on a panic: only what a backtrace reads |
| left | | | | +83 925 | |

Left (5.8%): the rest of the constants (+37 084), vtables (+13 792),
strings (+19 995), the file's own tables and padding (+11 598), data and
stubs (+1 456). The files the shell embeds -- the collation tables and the
zones, 185.2 KB -- did not change.

`BIN=fennec-ffi` reads the native library the same way, the cdylib an app
links: [native-and-sync.md](native-and-sync.md#where-the-librarys-bytes-went)
attributes its growth from v0.1.8, whose size the docs quoted until
2026-11-13, 1 759 704 bytes to 3 183 848 at train-i (#754).

What could come out, from these tables -- candidates, none taken: a cut is a
pull request of its own, with its measurement.

- studio's files and the client it imports, embedded as they are written:
  389 377 bytes of the server, 139 302 gzipped file by file, so 250 075
  fewer (3.4%) were they embedded compressed and sent so -- plan item B52,
  the owner's, since a client that takes no gzip would need them inflated.
- A cold crate at `opt-level = 3`: the server's fennec-import and
  fennec-wire, which `--follow` and nothing else of a request runs, built
  for size took 48 704 bytes off the stripped server (their code 28 344 and
  23 904), measured here; at no cost only if `make mirror-bench` says so,
  as the shell's importer, at 251 ms to 285 for a SQLite import, did not.
- The sorts: 159 028 bytes of the server in 181 functions of
  `core::slice::sort` (129 896 of the shell), a copy per element type and
  comparator; the cold ones -- listings, an open, the admin's answers --
  could share one, sorting indices by a key, where a query's `order` keeps
  its own.
- `Debug`: 89 684 bytes of the server's code (71 520 of the shell's) are
  `Debug::fmt`, for the types errors and logs print with `{:?}`; one only a
  test prints could lose it.
- A table shipped twice: none. Each file embedded is held once
  (`latin.bin`, named twice in `collate/layout.rs`, is one copy), and
  fennec-core's case tables are its own, under 1.5 KB beside the standard
  library's.

Not candidates: drop glue (325 572 bytes of the server in 1 599 copies), a
type's own; and the backtrace symbolizer (75 176 bytes, `gimli`,
`addr2line`, `rustc_demangle`, `object`), which only a nightly `build-std`
leaves out.

## Stripping and debug info

**What ships is stripped, its symbols beside it.** Every executable,
library and module a release attaches or a registry is sent holds no
debug information and no symbol table past its interface -- an executable
none, a shared library its exports, a static library each object's own --
and the module no custom section (`tools/strip_check.py`: CI's build,
test, C library, mobile and Flutter jobs, the image's binary by
`tools/image-check.sh` in CI's Grafana job and `release.yml`'s `image`,
`release.yml`'s `sizes` before the draft, `packages.yml` and
`swift-binary.yml` before an upload). The binaries' symbols are a
release's assets, `fennec-vX.Y.Z-<target>-symbols.tar.xz`, from the build
that makes the binaries, kept by the target's flags (`-C strip=none`) --
never debug information, which moves the code, nor a profile, which
renames it (`tools/symbols.sh`) -- each tied to its binary by build id,
UUID or PDB GUID and age before its job ends; the image's `fennec-server`,
a link of its own, has none, its build id not theirs. What ships is the
profile's build, byte for byte but for a Linux binary's build id, which
CI's build job holds on every change (`--same`), and a Mac binary's
`LC_UUID` and signature, its link writing no debug map; and a release's
Linux and Mac binaries, their symbols and its archives are the same bytes
from any checkout under any `CARGO_HOME`: every release build `--locked`,
the binaries' under `tools/reproducible.py`'s rustflags for their target,
every archive that helper's packing, CI's build job building the
release's two again from another checkout (`--same --build-id`), and
every target built again on other runners and held to the first
(`reproducible.yml`; at a tag, `release.yml`'s `reproduced`,
[below](#reproducible-builds)).

Before this, every profile inherited `strip = true` and nothing said what
each artifact was built with, nothing checked that what shipped was
stripped, and no symbols were kept: a backtrace from a released binary
had addresses and no names (a panic's `file:line:col` survives the strip,
a string in the binary; the 72 KB of the standard library's symbolizer
each binary holds, [above](#profiles), finds no names to print).

### What each artifact is built with

`release` is `opt-level = 3`, `lto = true` (fat), `codegen-units = 1`,
`strip = true`; `cli` and `ffi` inherit it, `wasm` too at `opt-level =
"z"`. `strip = true` is `strip = "symbols"`: rustc hands it to the linker
on Linux (`--strip-all`), runs the toolchain's `rust-objcopy` after the
link on macOS (`--strip-all` on an executable, `--discard-all` on a
dylib), and on Windows ignores it -- `link.exe` is always given `/DEBUG`
and `/PDBALTPATH:%_PDB%` and writes a PDB beside every build.

| Artifact | Built by | Profile, `panic` | What strips it | What is left |
| --- | --- | --- | --- | --- |
| `fennec` in the four tarballs (`x86_64`/`aarch64-unknown-linux-musl`, `aarch64`/`x86_64-apple-darwin`) | `release.yml`'s `binaries` through `tools/symbols.sh` | `cli`, `abort` | Linux: `objcopy --strip-all` of the build that kept its symbols; macOS: `rust-objcopy --strip-all`, as rustc strips | ELF: the section headers, `.comment`, the build id, and x86_64's `.dynsym` (a static PIE); Mach-O: its imports and `__mh_execute_header`, `LC_UUID`; the panic messages' paths, the checkout and `CARGO_HOME` mapped to `/fennecdb` and `/cargo` ([below](#reproducible-builds)) |
| `fennec-server` in the four tarballs | the same | `release`, `unwind` | the same | the same, and the unwind tables a connection's panic needs |
| the `.deb` and `.rpm` (amd64, arm64) | `tools/linux-packages.sh`, from the musl tarballs | -- | nothing: the tarball's two files, unpacked, nothing rebuilt | as the tarball's |
| `fennec.exe`, `fennec-server.exe` in the two Windows zips | `tools/windows-zip.sh` through `tools/symbols.sh`, `+crt-static` | `cli`, `abort`; `release`, `unwind` | nothing to strip: the link writes the PDB apart | a CodeView record naming `fennec.pdb` or `fennec_server.pdb` by its name alone, with its GUID and age; no COFF symbol table |
| `libfennec_ffi.so` in the C library's two tarballs (`x86_64`/`aarch64-unknown-linux-gnu`) | `tools/linux-ffi.sh` | `ffi`, `unwind` | the linker (`--strip-all`) | `.dynsym`: its exports, which `tools/linux-ffi-check.sh` holds |
| `libfennec_ffi.a` in the same | `tools/linux-ffi.sh` | `ffi`, `unwind` | `strip --strip-debug`: rustc links no static library, so the profile's strip never reaches it | each object's symbol table, what a linker links it by |
| `libfennec_ffi.so` in the AAR, `arm64-v8a`, `armeabi-v7a`, `x86_64` | `integrations/kotlin/build-aar.sh`, the NDK's clang | `ffi`, `unwind` | the NDK's linker (`--strip-all`); Gradle packs the files | `.dynsym` |
| `libfennec_ffi.a` in `FennecFFI.xcframework.zip`, three slices | `integrations/swift/build-xcframework.sh` (`swift-binary.yml` before the tag) | `ffi`, `unwind` | `xcrun strip -S` after `lipo`, from this change | each object's symbol table |
| the framework binaries and `libfennec_ffi.dylib` in `FennecFFIDynamic.xcframework.zip` | the same, `--dynamic` | `ffi`, `unwind` | `rust-objcopy --discard-all`, as rustc strips a dylib; the dylib signed again after its install name | its external symbols: its exports |
| `fennec.wasm` in `fennec-web` and `@fennecdb/web` | `make wasm` | `wasm`, `abort` | `wasm-ld --strip-all`; no `wasm-opt` (the Makefile says why) | no custom section |
| the desktop app's `fennec-server` and `fennec` | at a release, the release's own tarball or zip (`scripts/get-server.sh`, by its line in `SHA256SUMS`) | -- | the release's | the release's; its symbols are that target's asset |
| `fennec-server` in the image `ghcr.io/fennec-db/fennec-server`, amd64 and arm64 | the root `Dockerfile` in `rust:1.100.0-alpine` (`tools/image-cargo.sh`), `release.yml`'s `image` on each architecture's runner | `release`, `unwind` | the linker (`--strip-all`), the profile's own | as the tarball's ELF, but its own link: other addresses, its own build id, no symbols asset ([below](#the-symbols)) |
| `fennecdb_flutter` on pub.dev: the AAR's three `libfennec_ffi.so`, `FennecFFIDynamic.xcframework.zip`'s frameworks and dylib | `packages.yml`'s `pub` (`integrations/dart/fennecdb_flutter/prepare.sh`) | -- | nothing: those files, copied | as theirs |

`fennec-lite.wasm` and `fennec-min.wasm` are test builds no package ships,
and are not held. No Windows DLL ships: no workflow builds
`fennec_ffi.dll`.

### The symbols

One archive a target, made in the same job, from the same build, as the
binaries it is of, never inside their tarball or zip:

| Family | In the archive | Tied by |
| --- | --- | --- |
| Linux (`*-linux-musl`) | `fennec.debug`, `fennec-server.debug`: `objcopy --only-keep-debug` of the build -- its symbol table, and the line tables of the standard library's and musl's objects | the build id (`.note.gnu.build-id`, 20 bytes), the same in the binary and its `.debug`; `readelf -n` shows both |
| macOS (`*-apple-darwin`) | `fennec.dSYM`, `fennec-server.dSYM`: `dsymutil` of the build -- its symbol table; the link writes no debug map (`-S`, [below](#reproducible-builds)), whose only objects still there once rustc had linked were compiler_builtins' (three compile units on arm64) | `LC_UUID`, the same in the binary and the dSYM; `dwarfdump --uuid` shows both |
| Windows (`*-pc-windows-msvc`) | `fennec.pdb`, `fennec_server.pdb`, the files the link wrote | the PDB's GUID and age, which the binary's CodeView record names |

Each archive also holds `binaries.sha256`, the SHA-256 of the binaries it
is of, for `sha256sum -c` in the folder that holds them.

No asset holds the image's `fennec-server`'s symbols. The Dockerfile
links it again, on Alpine, and its addresses are not the tarball's: 0.2.0's
amd64 image holds 8 178 208 bytes, build id `6f7d9f3e...`, `.text` 6 003 656
bytes, where the tarball's binary is 8 174 128, `77aa733e...`, 5 996 632. A
symbols asset read against the image's addresses names other functions
without an error, so the install page says to compare the build ids first
(`readelf -n`, or `--tie`, which refuses the pair). Symbols of its own would
be the Dockerfile building as `tools/symbols.sh` does, packed and tied in
`release.yml`'s `image`, two more assets; or the image packing the
tarball's binary, which its own symbols then fit: either is a change of
the image's, left to the owner.
`tools/strip_check.py --tie` holds each binary to its symbols before the
job that made them ends -- the build ids or the UUIDs equal, an ELF's
allocated sections the `.debug`'s by name, address and size, the PE's
GUID, age and PDB name the PDB's info stream's (read off the MSF file in
Python) -- and on Linux `addr2line` reads `fennec_server::main`'s address
in the shipped binary back to its name through the symbols, `??` without
them.

Names, not lines. **Debug information changes the code.** Built at
c0deb567 for `aarch64-unknown-linux-musl` in `rust:1.100.0-alpine`
(binutils 2.45.1) with `-C debuginfo=line-tables-only -C strip=none` by
the target's flags, the shell's `objcopy --strip-all` copy was 88 bytes
longer than the profile's build and 2 344 666 of its 3 161 936 bytes of
`.text` differed: of its 8 118 functions one, `main`, changed size, 0x44c
to 0x454 -- rustc loads the `.debug_gdb_scripts` section in `main` so the
linker keeps it -- and every function linked after it moved; the section
itself is 34 bytes, allocated, before `.eh_frame_hdr`. The server's
`.text` came out 4 096 bytes shorter. Line tables would be of a binary
that does not ship, or the binary that ships would move: neither. Kept by
`-C strip=none` alone, the copy is the profile's build. A profile
(`[profile.release-symbols]`, `CARGO_PROFILE_RELEASE_STRIP`) was not
tried for it: Cargo hashes a profile into every crate's symbols, which
order the functions, and the module built by another profile had 116 408
of its 872 411 bytes elsewhere (#766, crates/fennec-wasm/size_report.py).

### What moved: the measurements

`tools/strip_check.py --same` compares the profile's build with the copy
that ships, allowing an ELF's build id alone.

- **Linux.** At c0deb567, `aarch64-unknown-linux-musl` in
  `rust:1.100.0-alpine`: `fennec` 4 340 176 bytes and `fennec-server`
  7 235 840, each the same length both ways, and 20 bytes differ, the
  build id's -- GNU ld hashes its whole output into it, the symbol table
  that `--strip-all` at the link never wrote included. Nothing else.
  Every musl binary carries the note already (0.2.0's both
  architectures), so no byte is added; its value changes. CI's build job
  holds `x86_64-unknown-linux-musl` to the same on every change, built on
  ubuntu-24.04 as the release builds it (GNU ld of binutils 2.42): its
  first run, e08a08c9's (run 47683423266), found both binaries byte for
  byte but for those 20 bytes, and read `fennec_server::main` at 0x89600
  back through the symbols. The symbols build beside the profile's took
  the job from 128 s (c0deb567's run) to 305 s, its build step from 97 s
  to 236 s, the two builds of tools/symbols.sh one after the other
  (2 min 15 s and 1 min 37 s) the longest path. Built at once, the job
  took 206 s and the step 162 s (7d2df62a's run, 47691443985), the symbols
  the same 1 279 940 bytes; the Windows zip's step, whose two builds ran
  one after the other before this change too, went from 253 s to 139 s on
  x86_64. A PDB is not the same bytes twice (its GUID and its times): the
  x86_64 one packed to 1 017 180 bytes in one run and 1 011 964 in the
  next.
- **macOS.** At c0deb567, `aarch64-apple-darwin` on macOS 26: `fennec`
  3 918 320 bytes and `fennec-server` 7 157 792, byte for byte, built in
  the profile's own target directory, as a release builds both: rustc
  strips a Mac binary after its link, so both builds link the same file,
  and ld's UUID is the same. That UUID hashes the debug map's object
  paths with the rest: built in another target directory, 48 bytes
  differ, the UUID's 16 and the code signature's hash of the page holding
  it. Nothing in CI holds this one: `symbols (macOS)` builds once. The one byte that differed at first was
  the ad-hoc signature's identifier, which `rust-objcopy` takes from the
  name of the file it writes: rustc strips the file it linked, named for
  the crate (`fennec_server`), so `tools/symbols.sh` writes the copy under
  that name and renames it.
- **Windows.** Nothing moves: the build is the one it was, the PDBs it
  wrote are kept. 0.2.0's executables name them already (42 and 35
  bytes of CodeView record). CI's two zips at e08a08c9 are c0deb567's
  to the byte count -- 6 740 758 and 6 335 093, `fennec.exe` 4 683 264
  and 4 094 976, `fennec-server.exe` 9 699 840 and 8 476 160 -- each
  executable tied to its PDB by GUID and age.
- **The static XCFramework.** Rust links no static library, so no
  profile strips one, and 0.2.0's held the standard library's DWARF in
  every object (279 objects in an x86_64 slice, 374 in an arm64 one):
  `xcrun strip -S` takes its zip from 15 811 797 bytes to 10 864 315,
  31% less, each object's symbol table kept; CI's, built by
  `build-xcframework.sh` with the strip, went from 16 958 766 bytes
  (c0deb567's run) to 11 598 575 (e08a08c9's), its three libraries from
  21 429 328, 10 724 104 and 21 317 424 bytes to 13 816 992, 6 767 616 and
  13 577 992. The C library for Linux's `libfennec_ffi.a` was stripped so
  already.

The symbols assets, xz at level 9: `x86_64-unknown-linux-musl` 1 279 940
bytes (CI's build job), `aarch64-unknown-linux-musl` 1 171 388 (the alpine
build above), `aarch64-apple-darwin` 254 212 and `x86_64-apple-darwin`
198 776 (CI's `symbols (macOS)`, the Intel one cross-compiled as the
release builds it; 254 324 and 198 904 on this Mac, the dSYMs naming
another target directory):
a Linux binary's symbols carry the standard library's and musl's line
tables, a Mac's mostly the symbol table, most objects its debug map names
being gone once rustc linked. Windows' PDBs, `x86_64` 1 017 180 and
`aarch64` 1 050 932 (CI's `windows (release zip)`).

Rejected: the build id added where there is none (every musl binary has
it); a tie by the binary's SHA-256 alone, with no id a debugger reads (the
id costs nothing, and gdb finds a `.debug` by it); two builds, the
profile's shipped and the symbols' build's `.debug` rewritten to its id (a
second LTO link a target, for 20 bytes nobody reads).

### Where it is held, and what a release shows

`tools/strip_check.py` reads ELF, Mach-O (fat files too), PE and
WebAssembly, every length held to its file, and opens the archives a
release ships -- tarballs, zips, the AAR, a `.deb`'s data and an `.rpm`'s
payload -- and static libraries to their objects, in Python on every
runner. Nothing passes in silence: an archive holding no binary is a
`none` line, one whose members it cannot read (a `.deb`'s
`data.tar.zst`, a zip's encrypted entry) a refusal, and a PATH holding no
binary fails, so `release.yml`'s `sizes` passes each asset as a PATH of
its own. It runs in CI's `build` job (the profile's builds, and `--same`
against what ships), `test` (the module), `linux (C library)`, the two
mobile jobs (the AAR and both XCFrameworks), `mobile (the Flutter plugin
as pub.dev gets it)` (its archive), Grafana's (the image's binary, through
`tools/image-check.sh`), `release.yml`'s `image` (the same script, each
architecture's) and `sizes` over every asset before the draft,
`packages.yml`'s `build`, `maven` and `pub` before an upload, and
`swift-binary.yml`'s `build` before the XCFrameworks' checksum goes
anywhere. `tools/symbols.sh` runs in CI's `build`
(`x86_64-unknown-linux-musl`), `symbols (macOS)` (both Mac targets, a job
nothing waits for) and `windows (release zip)` (both, through
`tools/windows-zip.sh`), and in `release.yml`'s `binaries` and `windows`.
The archive each of those CI jobs packs is held to its ceiling in a step
of the same job, as `sizes` holds all six at a tag
([integrations.md](integrations.md#asset-ceilings)).
`tools/test_strip_check.py`, in the fmt job, holds each refusal on files
made by hand, each tie, and each of those places to running it.

A release candidate's run shows, in each `binaries` and `windows` job's
build step, a `tied to` line for each binary, the Linux one's
`fennec_server::main` read back through its symbols, and
`fennec-vX.Y.Z-<target>-symbols.tar.xz  N bytes`; each `image` job an
`ok` line for its `fennec-server`; `sizes` an `ok` line for every binary
its files hold (a `none` line for the AAR's `classes.jar`); and the draft
six symbols assets, each in `SHA256SUMS` and `tools/release-verify.sh
--assets`. A symbols file not tied to its binary fails that build step,
naming the binary and the two ids, and nothing is published.

## Reproducible builds

**A release's Linux and Mac binaries and archives are the same bytes
wherever the tag is built.** Its `fennec` and `fennec-server` for `x86_64`
and `aarch64-unknown-linux-musl` and for `aarch64` and
`x86_64-apple-darwin`, their tarballs and their symbols' archives come out
byte for byte the same from a checkout at any path under any `CARGO_HOME`
(and any `RUSTUP_HOME`), given the tag and the environment the release
builds in (below): a user rebuilds them and holds them to `SHA256SUMS`
(the install page's recipe, `site/content/docs/install.html#rebuilding`),
where before the checksums and the attestations said only who built what.
The Windows zips are the same bytes too (`/Brepro`, below), the PDBs
beside them not. Every release's targets are built again on other runners,
from another path under another `CARGO_HOME`, and held to the release's
own files before its draft (`reproducible.yml`, `release.yml`'s
`reproduced`). Every other archive a release builds is packed the same
way, and the C library and the module take the same flags or need none,
but no job compares two builds of those.

**What made them the builder's.** A panic's `file:line:col` is a string in
a stripped binary, and rustc writes the path it read the file at: the
workspace's crates relative to the checkout, which cargo runs rustc from,
and the registry's under `$CARGO_HOME/registry/src/`. v0.2.0's x86_64
`fennec` holds 89 strings naming `/home/runner/.cargo/registry/src/...`
(rustls, ring, rustls-webpki, rustls-pki-types, untrusted), its
`fennec-server` 78, and the Mac's `/Users/runner/...` (87 and 73, `strings
-a | grep -c`). No build was `--locked`. The tarballs were `tar -czf`: the
directory's order, the files' own times and the runner's owner, gzip's
name and time in its header; the Windows zip `bsdtar`, which writes a
file's time as the builder's time zone reads it, again in an extra field,
and its owner's ids.

**The paths, mapped.** `tools/reproducible.py rustflags` gives a release
build `--remap-path-prefix=<checkout>=/fennecdb` and
`--remap-path-prefix=<CARGO_HOME>=/cargo`, each as given and as it
resolves through a link, the longest last: rustc applies the last that
matches, and a `CARGO_HOME` may lie inside the checkout. A registry crate's
file then reads
`/cargo/registry/src/index.crates.io-1949cf8c6b5b557f/<crate>-<version>/...`
(the index's directory is a hash of its URL, the same for everyone), the
standard library's stay `/rustc/<commit>/library/...` as rustup ships them,
and its own registry crates (`addr2line`, `gimli`) were `/cargo/registry/...`
already. No `rust-src` is installed (`rust-toolchain.toml` names none), so
no local copy of the standard library's sources is named either. Cargo's own
`trim-paths` would say this in the profile, but Cargo 1.100.0 refuses it
("feature `trim-paths` is required ... not stabilized in this version"), and
a nightly is no release's compiler ([toolchain](#toolchain)); rustc's
`--remap-path-prefix` is stable. The flags reach the release's builds
alone, through `CARGO_ENCODED_RUSTFLAGS` -- not `.cargo/config.toml`, which
every developer's build and the perf gate's would take, and not
`RUSTFLAGS`, which splits a path with a space in it: `tools/symbols.sh`
(every target's binaries, Windows' through `tools/windows-zip.sh`),
`tools/linux-ffi.sh` and CI's build job's builds of the profile.
`CARGO_ENCODED_RUSTFLAGS` is read before any config's rustflags, and
`.cargo/config.toml` names some for wasm32 alone: the module takes none,
and needs none -- `strings` of v0.2.0's `fennec.wasm`, built with no
remap, names no path of the build machine's (its crates are the
workspace's, relative, and the standard library's, `/rustc/...` and
`/rust/deps/...`). The image's build stage has fixed paths of its own, `/work/src`
handed to rustc relative and the image's `/usr/local/cargo`, the same for
whoever builds it, and takes no remap. Cargo 1.100 hashes rustflags into a
unit's directory and not into `-C metadata`, so the symbols' names, and the
order of the functions they sort, are those of a build with none: the
profile's build under these flags is still what ships (`--same`, above).

**ring's C, mapped too.** ring compiles its C with debug information
(`-g3`; Apple's `-gfull`), which names its sources under `$CARGO_HOME`. The
binary that ships holds none of it, but the symbols the release keeps do,
and the linker hashes them into a Linux binary's build id: two builds of
the release's aarch64 binaries in `ubuntu:24.04`, from two checkouts under
two `CARGO_HOME`s and two `RUSTUP_HOME`s, were the same bytes but the 20 of
the build id, and their `fennec.debug` 93 strings apart (`strings -a |
sort -u`, `diff`), every one a path of ring's under one `CARGO_HOME` or the
other. So the C compiler takes the same maps, `-ffile-prefix-map`
(`tools/reproducible.py cflags`), handed to cc as `CFLAGS_<target>`, which
cc adds to any `CFLAGS` -- never to MSVC's `cl`, which has no such flag. GCC
13 leaves the map and `-I` out of `DW_AT_producer`: one C file compiled with
`-g3` under two paths, each mapped, gave one object. GCC names a C object's
`FILE` symbol by the source's base name alone, so the symbol table held no
path of its own.

**The Mac's UUID, and no debug map.** ld64 writes `LC_UUID` as a hash of
what it linked ("By default the linker generates the UUID of the output
file based on a hash of the output file's content", `man ld`, `-random_uuid`;
ld-1230.1 here), and the ad-hoc signature hashes the page that holds it:
two builds from two checkouts under the C maps were the same bytes but those
48, the UUID's 16 and the signature's hash of the page, so it was a path
the link hashed. It was the debug map's: an `N_OSO` stab for each object
with debug information, naming the object's path, which the strip takes
out of the binary and the UUID keeps -- not the path's bytes, which ld64
leaves out of the hash, but its length, which moves everything after it.
On a small binary of rustc's own linked here (`rustc -O -C strip=none`, the
same output name), an object with line tables at two paths of one length
gave one UUID, at a path three bytes longer another, and `-oso_prefix` of
each one; the same source by the same toolchain cloned to a path of another
length (`cp -c`) two UUIDs, `-reproducible` changing neither; and with `-S`
both toolchains one. A release build's map named 23 objects: the one
rustc's fat LTO made, in the target directory; 20 members of ring's rlib,
which rustc copies for the link into a folder it names at random
(`.../out/rustc3X6GhY/libring-<hash>.rlib(...)`), of one length, so a
rebuild in the same checkout is the first build's bytes (main's b530e60e
here, both binaries, though the folder was `rustcjOD4n9` then); and 2 of
compiler_builtins', in the toolchain's folder under `RUSTUP_HOME`.
`-oso_prefix` takes one prefix: the checkout's would leave the
toolchain's, whose length is its user's name's (`/Users/<name>/.rustup`);
`-no_uuid` leaves the dSYM nothing to be tied by, "binaries without UUIDs
may cause the debugger and crash reporting tools to be unable to track and
inspect the binary" (`man ld`). So a Mac release build's link takes `-S`,
"Do not put debug information (STABS or DWARF) in the output file"
(`tools/reproducible.py rustflags --target`,
`-Clink-arg=-Wl,-S`), and `tools/symbols.sh` fails a build whose binary
holds an `N_OSO`. What it costs is in the symbols alone: of the map's
objects, only compiler_builtins' were still there once rustc had linked
(its own are deleted: 21 `dsymutil` warnings a binary on arm64, 27 on
x86_64), so the dSYM
loses their three compile units of line tables and keeps the symbol table,
through which `atos` still names `fennec_server::main`'s address
(`0x100015bc0`, `_RNvCskFF6oLlf0d9_13fennec_server4main`; the stripped
binary alone, the address). The binaries that ship are the sizes they were,
their code the same: the stabs were in the symbol table the strip removes.
`dsymutil` runs from the binary's folder, so the dSYM's relocations name it
by its file name, not by a `CARGO_TARGET_DIR`. The linker and the SDK are
the environment's: `LC_BUILD_VERSION` records the SDK's version and ld's
(`sdk 26.2`, `version 1230.1` here), so a rebuild needs the Xcode the release
was built with, which `tools/symbols.sh` prints in its log.

**Windows' times.** rustc 1.100.0 gives `link.exe` `/DEBUG` and
`/PDBALTPATH:%_PDB%` for every MSVC build (`MsvcLinker::debuginfo` in
`compiler/rustc_codegen_ssa/src/back/linker.rs` at the tag `1.100.0`): a PDB
beside every build, named in the executable by its file name alone. It
gives no `/Brepro`, so `link.exe` writes the time of the link into the COFF
header: "Both link.exe and lld-link also write the current timestamp into
output .dll or .exe files. To make them instead write a hash of the binary
into this field, you can pass /Brepro to the linker as well" (LLVM's blog,
*Deterministic builds with clang and lld*, 2019); the field is then "a hash
of the resulting binary", there "to permit reproducible builds" (Raymond
Chen, *The Old New Thing*, 2024-08-15). Microsoft's own linker
reference documents no `/Brepro`: the flag is read from those, not from
Microsoft's documentation. A Windows release build's link takes it
(`-Clink-arg=/Brepro`, the same `--target`); the executables keep their
CodeView record, its GUID and age naming the PDB beside them. Built so
on two runners from two checkouts under two `CARGO_HOME`s (run
49003637919), each zip was one file, `x86_64` 6 754 022 bytes and `aarch64`
6 366 254: in `fennec-server.exe` the COFF header's time and every debug
entry's (CodeView, VC feature, POGO and the REPRO entry `/Brepro` adds) is
`0xcb0dd8c9`, no time of the link, and the CodeView GUID is the first 16
bytes of the REPRO entry's hash, age 1 -- the GUID a hash of the binary too,
no longer a new one each link. What it costs: the REPRO entry, 28 bytes of
directory and 36 of hash. x86_64's executables are the sizes of main's at
b530e60e (its merge group's `windows (release zip)`: 4 715 520 and
9 751 552 bytes), `aarch64`'s `fennec-server.exe` too (8 530 432), and its
`fennec.exe` one 512-byte file-alignment block longer (4 120 576 against
4 120 064); the zips are 114 and 70 bytes longer packed (156 and 112 less
the 42 bytes this change's README.md adds to each). The PDBs are
not held the same: they hold the objects' absolute paths and those of
the NATVIS files rustc names in the sysroot, and the GUID was a new one at
every link before this ([above](#what-moved-the-measurements)).

**Windows' toolset.** As a Mac binary records its linker and SDK, a
Windows executable records its MSVC: the optional header the linker's
version (`MajorLinkerVersion`, `MinorLinkerVersion`: Microsoft's *PE
Format*), and the Rich header, which `link.exe` writes between the MS-DOS
stub and the PE header, the build of each Microsoft tool behind it --
the linker's own, the C compiler's, the static C runtime's objects' --
an entry each, XORed with a key (Daniel Pistelli, *Microsoft's Rich
Signature (undocumented)*; Microsoft documents none of it). Run
49005897349's executables, on the `windows-2025-vs2026` image
20261207.335.1: `link.exe` 14.52 and builds 30729, 33145, 36815 and 37029
on x86_64, the same less 30729 on aarch64, whose ring compiles its C with
clang (ring's `build.rs`), which writes no entry: its version is the
image's alone. v0.2.0's, a month before: `link.exe` 14.51, builds 33145,
35721 and 36260. So a rebuild needs the release's Visual Studio, and
`tools/symbols.sh` prints each executable's (`tools/reproducible.py
msvc`), as it prints a Mac's linker and SDK.

**What a debugger needs.** The symbols a release ships hold no line
table of the workspace's crates or the registry's Rust crates, which the
profile builds with no debug information ([above](#the-symbols)), but
they keep those of the objects linked in already built: a Linux
`fennec.debug` of CI's build job (run 48060383659, at 352387b3) has 27
compile units of ring's C, under
`/cargo/registry/src/index.crates.io-1949cf8c6b5b557f/ring-0.17.14/`, 8 of
the standard library's, under `/rustc/<commit>/library/` (the commit
`rustc -vV` prints; rustup's `rust-src` component holds those files under
the sysroot's `lib/rustlib/src/rust/library/`), and 228 of rustup's musl
(`llvm-dwarfdump --debug-info`). A panic's message names `/cargo/...` for
a registry crate: the same file under your own `$CARGO_HOME/registry/src/`.
A debugger finds ring's C, and a build made with line tables under these
flags its own crates too, with `/cargo` mapped to your `CARGO_HOME` and
`/fennecdb` to your checkout, each an absolute path: neither debugger
expands `~` (gdb takes `~/.cargo` and finds no file, lldb refuses the
whole line, "the replacement path doesn't exist"), so the shell spells
them out --
`gdb -ex "set substitute-path /cargo ${CARGO_HOME:-$HOME/.cargo}" -ex "set substitute-path /fennecdb $PWD" ...`
or
`lldb -o "settings set target.source-map /cargo ${CARGO_HOME:-$HOME/.cargo} /fennecdb $PWD" ...`
from the checkout. Each listed line 61 of ring's `montgomery.c` from that
`fennec.debug` (gdb 15.1 in `ubuntu:24.04`, lldb-1703 on macOS), and with
`~/.cargo` neither did.

**`--locked`.** Every release build is: `tools/symbols.sh`,
`tools/linux-ffi.sh`, the image's (the root `Dockerfile` hands it to
`tools/image-cargo.sh`, which does not force it: `deploy/test/image_cargo.py`
builds workspaces of its own whose lock cargo writes), the AAR's
(`integrations/kotlin/build-aar.sh`, from `release.yml`'s `android` job and
`packages.yml`'s Maven), the XCFrameworks' (`integrations/swift/build-xcframework.sh`,
from `swift-binary.yml`), the module's (`make wasm CARGO="cargo --locked"`
in `release.yml` and in `packages.yml` for npm) and every build of CI's
build job, `make small` and the release test among them. A `Cargo.lock`
that does not match the manifests fails the build rather than being written
again, so what a release links is what the lock names at the tag.
`tools/test_reproducible.py` reads each of those scripts and jobs and
fails on a cargo or `make` build in them without it.

**The archives.** One helper packs every archive a release builds:
`tools/reproducible.py tar OUT DIR` (`.tar.gz`, `.tar.xz`) and `zip`, from
`release.yml` (the tarballs, the web bundle), `tools/symbols.sh` (the
symbols), `tools/linux-ffi.sh` (the C library) and `tools/windows-zip.sh`
(the zip). The folder is the one top entry; entries are sorted by name, a
folder before what it holds; owner and group 0 with no names; every time
`SOURCE_DATE_EPOCH`, or where that is not set the commit's (`git log -1
--format=%ct`, in a release's checkout the tag's commit); a folder, or a
file whose owner may run it, 0755, any other 0644; gzip at level 9 with no
name and a time of 0, xz at preset 9, a zip's files deflated at 9 under the
DOS clock's form of the same time, its attributes Unix modes. Nothing of the
files' own times, owners or umask, nor of the order a directory lists
them, reaches the bytes; a link is refused. The Windows zip left `bsdtar`
for it: `bsdtar` has no option for a time, and could agree only with each
file's time set by hand, `TZ` pinned and the names listed -- one helper
for every archive keeps nothing of that to get right; the zip's layout is
what it was, the folder of its name and the five files. Python's `tarfile`
and `zipfile` write the same headers on every runner; the compressed bytes
are zlib's and liblzma's as the runner's Python links them, which is part
of the environment a rebuild needs. Release asset names are unchanged.

**The environment.** The bytes are the tag's sources, `Cargo.lock`'s
crates and the compiler `rust-toolchain.toml` pins, and also what the
release's runner brings: Ubuntu 24.04's `musl-gcc` (GCC 13), which
compiles ring's C, binutils' `objcopy` and linker, and Python's zlib. A
rebuild on that image -- the recipe on the install page runs
`ubuntu:24.04` -- is the same bytes; another distribution's compiler may
compile ring's C otherwise. Where the toolchain lives does not reach the
bytes: the two builds above had two `RUSTUP_HOME`s.

**Two runners, at every release.** `reproducible.yml` builds each target
`release.yml` builds -- both Linux musl targets, the Mac's two on one Apple
silicon runner, both Windows targets -- once `here`, at the workspace under
`~/.cargo`, and once `elsewhere`, from a checkout at a longer path under a
`CARGO_HOME` of its own, each on a runner of its own, as `release.yml`
builds and packs them, and `compare` holds every file `elsewhere` made to
`here`'s (`tools/reproducible.py same`: the same name, the same SHA-256, a
line each; a file the first lacks, a folder, or nothing built at all
refused): the tarballs, their symbols' archives and the zips, not the
Windows PDBs. It runs on a pull request that changes what builds or packs
a release (the scripts, `release.yml`, itself, `rust-toolchain.toml`,
`Cargo.lock`), weekly, for what moves with no change of ours (a runner's
Xcode, MSVC or `musl-gcc`, which the bytes take), and by hand -- never on
the other pull requests, whose 30 jobs share the account's 20 slots with
it, nor in the merge queue. A release calls it with its tag (`again`):
there the release's own builds are `here`, so only `elsewhere` runs,
beside them, and `reproduced` holds its files to the release's
(`dist-*`) before `publish` drafts anything or `image-push` pushes an
image, as `sizes` and `audit` stop a release. Ten builds a run: its
first, on this change (run 49003637919), took 41 minutes of runners, each Linux and Windows build 113 to 205 s and
the Mac's, both targets in one job, 451 and 705 s; five at a release. A
tag from before the workflow is built again by none and held to nothing. A runner
image rolled out between the two builds with another Xcode or MSVC would
fail it: each build's `Set up job` names its image, and `tools/symbols.sh`
a Mac build's linker and SDK and a Windows build's `link.exe` and its
tools' builds, so the two logs say whether a difference is the runner's.

**CI holds Linux, on every change.** The build job builds the release's two
again from a worktree of the same commit at `$RUNNER_TEMP/elsewhere` with
a `CARGO_HOME` of its own, the crates fetched again into it, beside the
first build from the workspace under `~/.cargo`: `tools/strip_check.py
--same --build-id` holds each pair to one file, build id and all -- the
linker's hash of its whole output, symbol table included, so a path in
the symbols the release keeps fails it too -- their two symbols' archives
are compared with `cmp`, and so is the tarball `release.yml` packs, made
from each checkout's files and binaries at their own times. Where it fails,
the next step prints the strings each unstripped build holds alone.
`tools/test_reproducible.py` (fmt job) packs the same files from two trees
written in another order, an hour of mtimes apart, under other modes and
other owners, into one tarball, one xz tarball and one zip, holds every
entry to the rule, and holds each caller to the helper and `--locked`;
taking out the sorting, the epoch, gzip's time or name, the owner's or the
mode's normalisation, or the remaps' order, fails it. It holds each
target's linker flag after the maps and said once, `same` to a byte apart,
a file the first lacks, a folder and nothing built, and every target
`release.yml` builds to `reproducible.yml`'s, on the same runner label,
built by the same lines, with `publish` waiting for `reproduced`, and
`msvc` to a PE written as `link.exe` writes one; taking out either linker
flag, the flags' dedup, a `same` refusal, a target, a runner moved,
`publish`'s wait, `msvc`'s key or `symbols.sh`'s call fails it
(`tools/test_release_verify.py` holds `reproducible.yml`'s tag as
`audit.yml`'s, and every job of `release.yml` that writes to wait for
`reproduced` as for `audit`: `image-push`'s wait taken out fails it).

**Measured.** In `ubuntu:24.04` on an arm64 Mac's Docker, at 933542c2,
the release's aarch64 build (`tools/symbols.sh`, the two at once, then the
tarball as `release.yml` packs it) from `/src/fennecdb` under
`/root/.cargo` and `/root/.rustup`, and again from
`/build/a/much/longer/checkout/path/fennecdb` under
`/opt/another/cargo-home` and `/var/lib/another/rustup-home`: `fennec`
(4 405 704 bytes), `fennec-server` (7 301 368), the tarball (6 447 887) and
the symbols' archive (1 192 644) were one file each (`cmp`), and neither
binary held a string naming the checkout, the `CARGO_HOME` or the
`RUSTUP_HOME` it was built in; `symbols.sh` took 88 and 93 s. Before the C
maps, the same two builds were the same binaries but the build id, as
above.

In CI's build job (run 48058008782, at c38b5213) the second checkout's
`fennec` and `fennec-server` were the first's byte for byte, build id and
all, and so were the symbols' archive (1 280 704 bytes) and the tarball
`release.yml` packs (SHA-256 `de0accdc...`). The job took 349 s and its
build step 253 s, every cache cold -- the v3 key new, the second
checkout's target directory and `CARGO_HOME` new on every run by design,
as the first symbols build's directory already was -- against 240 to 263 s
and 159 to 164 s before, with the profile's builds warm (five runs on
12-08, main's 95a1c1d8 among them). Seven builds on four cores where there
were five, each is slower: the symbols build's `fennec-server` took 4 min
9 s against 2 min 42 s. The profile's builds are warm again once main has
saved the cache under v3; the second checkout's stay cold. Under the flags
`fennec` is 5 188 560 bytes, a page under 95a1c1d8's 5 192 656 (each
registry path 13 bytes shorter), `fennec-server` 8 547 152 as before (its
pages the same), the symbols 1 280 704 against 1 281 544. Packed at gzip
level 9 by the helper, the C library's tarballs are 4 543 562 and
4 322 757 bytes against `tar -czf`'s 4 588 890 and 4 351 497, and the
x86_64 Windows zip 6 751 047 against `bsdtar`'s 6 777 675.

The Mac's, on an M1 (macOS 26.7.3, ld-1230.1, SDK 26.2), at main's
b530e60e and at this change's 7b895924: the release's builds through
`tools/symbols.sh`, one at a time, from a checkout under `~/.cargo` and
`~/.rustup`, and from another at a longer path under a `CARGO_HOME` of its
own, the crates fetched again, and a `RUSTUP_HOME` of its own, the
toolchain cloned into it; then each tarball as `release.yml` packs it.
Before, `aarch64-apple-darwin`'s `fennec` (3 951 424 bytes) and
`fennec-server` (7 207 440) were 48 bytes apart each (`cmp -l`), their
UUIDs and CDHashes other, and so were the tarball (6 108 295 and
6 108 296 bytes) and the symbols' archive (256 032 and 256 132). After,
each of the four was one file (`cmp`), the UUIDs and the CDHashes one
(`dwarfdump --uuid`, `codesign -dvvv`): the binaries the sizes they were,
the tarball 6 108 302 bytes, the symbols' archive 254 072, 1 960 under the
one before; and `x86_64-apple-darwin`'s, cross-compiled as the release
builds it, the same -- `fennec` 4 594 480 bytes and `fennec-server` 7 925 656, the
sizes they were, the tarball 6 559 953, the symbols 201 632 (200 724
before: the dSYMs 6 860 bytes smaller unpacked, xz's 908 larger packed),
each one file, unsigned as ld64 leaves an Intel binary. The builds took
105 to 503 s each under other builds' load (5 to 71): no time is read from
them. On GitHub's runners (`macos-latest`, ld-1267, SDK 26.5) the two
runners' `here` and `elsewhere` were one file each too, other bytes than
this Mac's by the SDK and the linker the binaries record: the
`aarch64` tarball 6 108 511 bytes, its symbols 253 896, `x86_64`'s
6 565 789 and 199 144; and both Linux targets' tarballs and symbols
(6 911 840 and 1 280 708 bytes, 6 453 464 and 1 194 700) were one file
from two runners as from two checkouts.

**What is not yet.** The Windows PDBs, in the zips' symbols' archives:
the link writes paths and its command line into them (above). The image:
its layers' times, Alpine's packages unpinned. `SHA256SUMS`: it lists
every asset, the AAR, the XCFrameworks, the packages and the app among
them, and no job builds those twice. A signed Windows build, once signing
comes: an Authenticode signature holds the signing time and the
certificate, which no rebuild has; what would be held then is the
executable with its signature taken out. Linux's tarballs need the
release's Ubuntu 24.04, the Mac's its Xcode and the Windows zips its
Visual Studio, as above. These are after 1.0.

## Toolchain

**The compiler CI tests with is the one that ships.** `rust-toolchain.toml`
names an exact release, X.Y.Z, and the wasm32 target. rustup reads it in
every checkout -- a developer's, each CI job's, each release job's -- so CI,
a release's binaries and its image are built by one compiler, and a new one
comes in only by a pull request of its own.

The file named `stable` until 1.100.0 came out on 2026-11-12, after main's
last CI run had built with 1.99.1 (`rustc 1.99.1 (58cf8f9c3 2026-10-13)`).
From the next pull request on, CI built with 1.100.0, whose Unicode tables
are not the ones fennec-core's case fold is held to
(`case::tests::the_tables_are_the_standard_library_s` and
`the_unlike_runs_are_the_standard_library_s`), and the macOS test job
failed on every pull request with no change of ours. A release tagged that day would have built its binaries with a
compiler no CI run of its commit had used, and its image with whichever
release `rust:alpine` named that day: the Dockerfiles removed
`rust-toolchain.toml` from their build, since with `stable` no pin was lost
and the wasm32 target made rustup download a toolchain of its own.

The images build on the rust image of the file's release, by its index
digest (`FROM rust:1.99.1-alpine@sha256:...`, amd64 and arm64 alike), and
keep the file: the image's own toolchain is the one it names, so rustup
takes it and adds only the wasm32 target, in a layer of its own --
`rustup toolchain install --no-self-update --profile minimal` after
`COPY rust-toolchain.toml` and before the sources. That is 99 MB of the
build stage and none of the image, which is `scratch` and the binary; added
at the build's first cargo call instead, it was downloaded again at every
build whose sources changed, and without the minimal profile a release the
image lacks would bring its docs, clippy and rustfmt. Every other FROM of
the two images (`Dockerfile`, `deploy/Dockerfile`) names a digest too, the
tag beside it saying which (`alpine:3.24.4`, `python:3.13.18-slim-trixie`),
so a tag moved under it changes no build; what `apk` and `apt-get` install
is still that day's. The Kotlin harnesses' containers
(`integrations/kotlin/run-tests.sh`, `examples/kotlin-android/run-smoke.sh`)
run the rust image of the same release, by digest, and take its own
toolchain by name (`RUSTUP_TOOLCHAIN`): it is the file's release, and under
the file rustup added the wasm32 target at every run.

`tools/toolchain_check.py`, in CI's fmt job, holds all of it: the channel
is X.Y.Z -- not `stable`, `beta`, a nightly, nor X.Y, which follows its
newest patch; every rust image a Dockerfile or a script names (a shell
script, a Makefile, a workflow, a Python script, outside comments) is
`rust:X.Y.Z-...@sha256:...` of that release; every toolchain a script
names to rustup -- `RUSTUP_TOOLCHAIN` in a workflow's env or before a
command, `rustup toolchain install`, `rustup install`, `rustup default` -- is
that release or a nightly pinned to a date, each other one named by file and
line (perf-holdout.yml names its release three times, and the bump to
1.100.0 first left them at 1.99.1, nothing holding them; a variable, such as
the perf gate's base toolchain, is the script's to answer for); no
Dockerfile removes the file or sets `RUSTUP_TOOLCHAIN`; every FROM of the two images names a digest,
but `scratch` and a stage of the file's own. `release.yml`'s `binaries` job
holds each entry's `rustc -V` to the file's release and, on Linux, to the
`rustc -V` that resolves in the Dockerfile's rust image over the tag's tree,
as the image job's build stage resolves it: a difference stops the release
before its draft, whose notes open with the compiler. The size job's summary
names the compiler each side was built by (`size_report.py --all`, the base by
its own toolchain file, its native builds too; `make size-report BIN=...
BASE=...` builds a base by the head's release, [one
compiler for both sides](#where-the-binaries-bytes-went)), `site/build.py` names the one beside the sizes it
holds, in the test job, and the build job writes `rustc -V` before it
builds what a release ships: three logs of one pull request's run, one
line each to hold to the others.

Each stable release is taken, one pull request a bump, carrying in its
body `make wasm-sizes`, the size report, `make instr-compare` and `make
float-test` ([RELEASING.md](../../RELEASING.md#a-toolchain-bump) lists how),
and none in the two weeks before a release tag, so that the compiler a
release ships has run main's CI for two weeks. Taking a release only for
what it brings, at most every second one, was weighed and not adopted:
each moves the figures and the lints a little, some the Unicode version,
and two releases' moves at once are harder to read apart than one's. What a
compiler can move here is what fennec-core does for itself: it writes and
reads numbers with its own code (`num.rs`, `json.rs`), held to the standard
library's `{}` by three `#[ignore]`d tests over every `f32`, 10^8 random
`f64`s and every `f32` read back through an `f64` -- minutes of every core,
too long for every pull request: `float-tests.yml` runs them weekly, by
hand, and on a pull request changing `rust-toolchain.toml`, `num.rs` or
`json.rs`, so a bump's own pull request runs them. Its case fold and
Unicode tables are held to the standard library's by plain tests, which a
bump meets in its own CI, and one names the Unicode version the answers are
of, `case::tests::the_unicode_version_is_the_one_the_answers_are_of`
(18.0.0 under 1.100.0): a release that moves it fails that test by name,
its message listing what follows, and ships in a minor release whose notes
name the letters that moved ([compatibility.md](compatibility.md#unicode)).

Rejected: following `stable` and fixing what a release breaks once it has
landed -- main went red on every pull request with no change, and a
release could ship a compiler no CI run of its commit used; setting
`RUSTUP_TOOLCHAIN` in a Dockerfile to the image's own toolchain, which
leaves the file out of the image's build and two places naming the release
with nothing holding them alike; `X.Y`, which rustup follows to its newest
patch, moving as `stable` does if less often; a nightly, which only a
scheduled, sanitizer or Miri job takes, pinned to a date.
