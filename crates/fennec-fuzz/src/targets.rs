//! The targets: each a parser of bytes a process takes from outside, the
//! seeds it starts from and the tokens its inputs are spelled with. A new
//! parser of untrusted bytes gets its target here, in its pull request, and
//! `.github/workflows/fuzz.yml`'s matrix its name (`tests/all.rs` holds the
//! two to each other).

use crate::Target;
use fennec_core::prelude::*;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub static TARGETS: &[Target] = &[
    Target {
        name: "http",
        about: "fennec_http::http::read_request: a request's head, its body by length or chunked, pipelined, read whole or a few bytes at a time; each routed (api::route), its query string's tree held to the expression limit",
        max_len: 64 << 10,
        smoke: 120_000,
        seeds: http_seeds,
        dictionary: HTTP_TOKENS,
        run: http,
    },
    Target {
        name: "json",
        about: "fennec_core::json: parse_json, parse, a page's documents and a query's parameters; what parses is written back and read as itself, written with every character past ASCII escaped too, and each string it holds is the one the standard library decodes from its UTF-16 units, a lone surrogate U+FFFD",
        max_len: 64 << 10,
        smoke: 70_000,
        seeds: json_seeds,
        dictionary: JSON_TOKENS,
        run: json,
    },
    Target {
        name: "fennecql",
        about: "fennec_ql::parse and parse_exact, FennecQL and SQL's spellings, over the repository's corpus of texts; every tree a statement holds held to the expression limit, what its kinds are asked to one answer however often and by whatever is handed over (Database::kinds_settled), each value it holds beside a json field to no refusal, a query string's clause that compares to one that says so (api::compares), and the parameters counted off the tokens to the trees'",
        max_len: 16 << 10,
        smoke: 180_000,
        seeds: fennecql_seeds,
        dictionary: FENNECQL_TOKENS,
        run: fennecql,
    },
    Target {
        name: "codec",
        about: "fennec_core::codec: a value's and a type's encoding decoded, skipped, read by a path and as a document's fields",
        max_len: 64 << 10,
        smoke: 60_000,
        seeds: codec_seeds,
        dictionary: CODEC_TOKENS,
        run: codec,
    },
    Target {
        name: "image",
        about: "a .fennec file opened read into memory (Database::load) and mapped as a server opens it (load_mapped: an image's index of its frames adopted, in shares on threads, the rest replayed in place), each read whole, its indexes built and its vectors linked, its front alone read for the history it holds (engine::image_front), and its records applied as a replica applies a primary's",
        max_len: 256 << 10,
        smoke: 35_000,
        seeds: image_seeds,
        dictionary: IMAGE_TOKENS,
        run: image,
    },
    Target {
        name: "sqlite",
        about: "fennec_import::sqlite: a SQLite file's schema found, its table's rows read and counted",
        // Four pages of SQLite's largest, 64 KiB: page 1, a leaf and its
        // overflow pages. At 64 KiB a file of such pages held page 1
        // alone, and the reader's paths of large pages were never fuzzed.
        max_len: 256 << 10,
        // Each run writes its input as a file, now up to four times as
        // long: 80 000 runs took 65 s on an M-series Mac where 64 KiB
        // inputs took 36, run back to back. 45 000, about 37 s at that
        // rate, hold its time and reach some 3 570 edges where the 64 KiB
        // inputs' 80 000 reached 2 431.
        smoke: 45_000,
        seeds: sqlite_seeds,
        dictionary: SQLITE_TOKENS,
        run: sqlite,
    },
    Target {
        name: "certificate",
        about: "fennec-tls's DER walk of the certificate a PostgreSQL server shows, to its signature algorithm: the hash of a channel binding (tls-server-end-point)",
        max_len: 16 << 10,
        smoke: 300_000,
        seeds: certificate_seeds,
        dictionary: CERTIFICATE_TOKENS,
        run: certificate,
    },
    Target {
        name: "stream",
        about: "a primary's answer as a replica, an archiver and a backup read it, out of a proxy's chunks too (fennec_http::replication: past_head, read_message, Receiver::receive; http::answer::Body), an image it promised adopted by a copy mapped as a server's (loaded, Database::adopt: repoint, rebind), and a node's stream of every tenant as its archiver reads it (node_archive), read whole or a few bytes at a time",
        max_len: 64 << 10,
        smoke: 90_000,
        seeds: stream_seeds,
        dictionary: STREAM_TOKENS,
        run: stream,
    },
    Target {
        name: "tail",
        about: "fennec_core::engine::tail_find, tail_find_from and tail_read: a .fennec file's records after its image walked as a reopened primary walks them to send them, a land joined with the spills it names into the block record the feed held",
        max_len: 256 << 10,
        smoke: 60_000,
        seeds: tail_seeds,
        dictionary: IMAGE_TOKENS,
        run: tail,
    },
    Target {
        name: "times",
        about: "fennec_core::times: a <file>.times head and ring of entries read as a reopened primary reads them beside its file (Head::read, the newest entry from the hint, read_slot, each entry held to the file's bytes) and settled as its open settles them (every slot read, the newest entry held kept, the head to go on under), its head and checks made anew or as they came",
        max_len: 64 << 10,
        smoke: 120_000,
        seeds: times_seeds,
        dictionary: TIMES_TOKENS,
        run: times,
    },
    Target {
        name: "tz",
        about: "fennec_core::tz: the zone table the browser module is handed by the page (add_chunk) read, a zone found by its name, and asked at three times and both ends of an i64 what bucket and a schedule ask: its offset, the stretch of one offset around the time, the first instant reading it, and a quarter hour's, an hour's, a day's, a week's, a month's and a year's bucket",
        max_len: 64 << 10,
        // The median of the other ten's CPU time under ASan on a Mac in one
        // run, 16.7 s; 200 000 took 19.6 s there (docs/design/conventions.md).
        smoke: 200_000,
        seeds: tz_seeds,
        dictionary: TZ_TOKENS,
        run: tz,
    },
    Target {
        name: "collate",
        about: "fennec_core::collate: a chunk of collate und's tables the browser module is handed by the page (add_chunk) read, and asked what a comparison asks of it: for each character of a text its entry, the elements of one that expands and the entry of the characters after it sorting as one with it, and the entries of each range's first and last code point",
        max_len: 64 << 10,
        // As `tz`'s: 200 000 took 16.7 s of CPU under ASan on a Mac, where
        // `tz`'s took 16.0 in the same build (docs/design/conventions.md).
        smoke: 200_000,
        seeds: collate_seeds,
        dictionary: COLLATE_TOKENS,
        run: collate,
    },
    Target {
        name: "bucket_answer",
        about: "fennec_bucket::answer over fennec_http::http::answer: a store's answer as the S3 client reads it -- its head held to 16 KiB and 100 fields (read_head), its body by its length or its chunks held to the most the request takes (framing, read_body) -- answers one after another on a connection kept alive, read whole or a few bytes at a time",
        max_len: 64 << 10,
        // `tz`'s CPU time under ASan on a Mac: 200 000 took 19.6 s where
        // `tz`'s took 20.0 in the same build (docs/design/conventions.md).
        smoke: 200_000,
        seeds: bucket_answer_seeds,
        dictionary: BUCKET_ANSWER_TOKENS,
        run: bucket_answer,
    },
    Target {
        name: "bucket_xml",
        about: "fennec_bucket::xml: the XML a store answers with, read as the S3 client reads it -- a ListObjectsV2 page (list_page: its keys in order inside the prefix and after the key asked, their sizes, where the next page starts), an upload's id, a completed upload's 200 that may hold an <Error>, a ListMultipartUploads page, an error's code and message -- and text unescaped",
        max_len: 64 << 10,
        // As `bucket_answer`'s: 200 000 took 30.4 s of CPU under ASan on a
        // Mac, where `tz`'s took 20.0 in the same build; 130 000, 19.8.
        smoke: 130_000,
        seeds: bucket_xml_seeds,
        dictionary: BUCKET_XML_TOKENS,
        run: bucket_xml,
    },
    Target {
        name: "bucket_records",
        about: "fennec_archive::bucket_line: a line's records as a reader of a bucket takes them -- fennec-line and its kind, a generation's claim, a slot, a want, a start (its after) and an end, a node's root's line record, presence note and manifest (records::*::parse), a kilobyte, each key known and said once, each number in its range, each written back and read as itself -- and a segment or a rollup fetched from a bucket, held to its range as a restore holds it before placing it (read::checked: its seal opened and bound to the line and its first change, every record whole and summed, its last change the one its key says), and the head of one past a PUT's size held to one write accounting for it before the rest is read (read::one_write), plain and sealed",
        max_len: 16 << 10,
        smoke: BUCKET_RECORDS_SMOKE,
        seeds: bucket_records_seeds,
        dictionary: BUCKET_RECORDS_TOKENS,
        run: bucket_records,
    },
    Target {
        name: "bucket_names",
        about: "fennec_archive::bucket_line::names and root: a key a bucket lists, read as a line's or a node's root's (Name::parse, RootKey::parse: a label's tenant shaped, a later line's number six digits; each number all digits, as wide as written and in its range, checked; the generation's suffix exact; a rollup's first at or before its last; a slot's count-down number under 10^10), written back to the same key, and the name it takes in a scratch directory made from its numbers, no path out of it",
        max_len: 256,
        smoke: BUCKET_NAMES_SMOKE,
        seeds: bucket_names_seeds,
        dictionary: BUCKET_NAMES_TOKENS,
        run: bucket_names,
    },
    Target {
        name: "bucket_credentials",
        about: "fennec_bucket::container: the container's credentials endpoint's answer (ECS, Fargate) as the S3 client reads it -- a JSON object of 16 KiB at most, its AccessKeyId, SecretAccessKey, Token and Expiration each a string said once, escapes and surrogate pairs undone, every other member's value passed over within 32 levels of nesting, nothing after the object (parse) -- and an Expiration read as a time (expiration), each day held to its month",
        max_len: 20 << 10,
        smoke: BUCKET_CREDENTIALS_SMOKE,
        seeds: bucket_credentials_seeds,
        dictionary: BUCKET_CREDENTIALS_TOKENS,
        run: bucket_credentials,
    },
    Target {
        name: "jwt",
        about: "fennec_http::access: a bearer token checked as every request's is (Access::scope: its three parts, its header's alg, kid and crit, HS256's MAC, RS256's PKCS#1 v1.5 and ES256's P-256 signature verified, its claims read and held to exp, nbf, iss, aud and azp, and bound to a policy's rules), kept and found again, under keys of each algorithm and as raw text, as signed parts or as parts and a signature; and a JWKS file's text read (read_jwks: oct, RSA and EC keys, each held to its kind's bounds) with a token checked against the keys it holds",
        max_len: 16 << 10,
        smoke: JWT_SMOKE,
        seeds: jwt_seeds,
        dictionary: JWT_TOKENS,
        run: jwt,
    },
    Target {
        name: "sealed",
        about: "fennec_archive::seal: a sealed file's framing as an archive, a restore and `fennec restore` open it under a key -- its magic, id and head (is_sealed, cut_in_head, bound_in, vouched_in: the first frame vouching for the head), the file whole (open_whole: every frame opened, chained to the one before, bound to its place and last-ness, nothing after the last) and appended a frame at a time (open_appended, open_appended_to: whole frames up to one cut short or a zero tail), versions 1 to 3 -- each reader agreeing with the others, and a file cut at its frames' end gone on with as an archiver goes on",
        max_len: 64 << 10,
        smoke: SEALED_SMOKE,
        seeds: sealed_seeds,
        dictionary: SEALED_TOKENS,
        run: sealed,
    },
    Target {
        name: "sync_stream",
        about: "fennec_abi::sync: a replica's stream from the server it syncs with -- sse::Frames, then each event's JSON read (members, skip) and applied as a seed, its parts, a change or an error -- fed whole, or its first 64 pieces a few bytes each, to a sync started over a database in memory, its schemas answered and its stream opened; or, past a first byte of 0xFB, the schemas' answer or a refused stream's body (Sync::response, Sync::opened, said)",
        max_len: 64 << 10,
        smoke: SYNC_STREAM_SMOKE,
        seeds: sync_stream_seeds,
        dictionary: SYNC_STREAM_TOKENS,
        run: sync_stream,
    },
];

/// The repository, where the fixtures the seeds are read from are.
fn repo() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

/// A directory of this process's own for the files a target writes, made
/// at its first use.
fn work() -> &'static Path {
    static WORK: OnceLock<PathBuf> = OnceLock::new();
    WORK.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("fennec-fuzz-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("the fuzzer's work directory");
        d
    })
}

/// Removes this process's work directory, if one was made.
pub fn clean_work() {
    let d = std::env::temp_dir().join(format!("fennec-fuzz-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(d);
}

/// The seeds a make target wrote beside the build (`target/fuzz/seeds`), or
/// where `FENNEC_FUZZ_SEEDS` says: the FennecQL corpus of
/// `tools/fennecql_corpus.py --list`, a JSON object a line.
fn seeds_dir() -> PathBuf {
    match std::env::var_os("FENNEC_FUZZ_SEEDS") {
        Some(d) => PathBuf::from(d),
        None => repo().join("target/fuzz/seeds"),
    }
}

/// The inputs the repository keeps for target `name`, in
/// `crates/fennec-fuzz/seeds/<name>/`, in the order of their names: a
/// target's fixtures, and each finding's input once it was fixed, so every
/// run -- `cargo test` among them -- hands it the target again.
fn kept_seeds(name: &str) -> Vec<Vec<u8>> {
    let dir = repo().join("crates/fennec-fuzz/seeds").join(name);
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map(|d| d.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default();
    files.sort();
    files.iter().filter_map(|f| std::fs::read(f).ok()).collect()
}

/// `with` before each of `inputs`: a target whose first byte picks how it
/// reads the rest is seeded with each way.
fn each_way(inputs: &[Vec<u8>], ways: u8) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for i in inputs {
        for w in 0..ways {
            let mut s = vec![w];
            s.extend_from_slice(i);
            out.push(s);
        }
    }
    out
}

// ------------------------------------------------------------------ http

const HTTP_TOKENS: &[&[u8]] = &[
    b"GET ",
    b"POST ",
    b"PUT ",
    b"PATCH ",
    b"DELETE ",
    b"OPTIONS ",
    b"HEAD ",
    b" HTTP/1.1\r\n",
    b" HTTP/1.0\r\n",
    b"\r\n",
    b"\r\n\r\n",
    b"Content-Length: ",
    b"Transfer-Encoding: chunked\r\n",
    b"Transfer-Encoding: gzip, chunked\r\n",
    b"Connection: close\r\n",
    b"Connection: keep-alive\r\n",
    b"Host: localhost\r\n",
    b"Authorization: Bearer x\r\n",
    b"Connection: keep-alive, close\r\n",
    b" HTTP/2.0\r\n",
    b"Expect: 100-continue\r\n",
    b"0\r\n\r\n",
    b"ffffffffffffffff\r\n",
    b";ext=1",
    b"%00",
    b"%zz",
    b"%2F",
    b"%2f",
    b"%5F",
    b"?where=",
    b"&limit=",
    b"\t",
    b"\n",
    b"\r",
];

/// A request of `head` (its lines, CRLF-ended) and `body`, by length.
fn req(head: &str, body: &str) -> Vec<u8> {
    let mut r = head.to_string();
    if !body.is_empty() {
        r.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    r.push_str("\r\n");
    r.push_str(body);
    r.into_bytes()
}

fn http_seeds() -> Vec<Vec<u8>> {
    let mut s = vec![
        req("GET / HTTP/1.1\r\nHost: localhost\r\n", ""),
        req(
            "GET /docs?where=n%20%3E%201&limit=10&order=-n&select=a,b HTTP/1.1\r\nHost: a\r\nAuthorization: Bearer secret\r\nAccept-Encoding: gzip\r\nIf-None-Match: \"x\"\r\n",
            "",
        ),
        req(
            "POST /query HTTP/1.1\r\nHost: a\r\nContent-Type: application/json\r\nIdempotency-Key: k1\r\n",
            r#"{"q":"get docs where n > $1 limit 5","params":[1]}"#,
        ),
        req(
            "PUT /docs/7 HTTP/1.1\r\nHost: a\r\nIf-Match: \"abc\"\r\nConnection: close\r\n",
            r#"{"title":"x","n":1}"#,
        ),
        req("PATCH /docs/7 HTTP/1.1\r\nHost: a\r\n", r#"{"n":2}"#),
        req("DELETE /docs/7 HTTP/1.1\r\nHost: a\r\n", ""),
        req(
            "OPTIONS /query HTTP/1.1\r\nHost: a\r\nOrigin: http://localhost:3000\r\nAccess-Control-Request-Method: POST\r\n",
            "",
        ),
        req("HEAD /_health HTTP/1.0\r\nConnection: keep-alive\r\n", ""),
        req(
            "POST /batch HTTP/1.1\r\nHost: a\r\nFennec-Wait: 5\r\n",
            r#"[{"q":"put docs {a: 1}"},{"q":"get docs"}]"#,
        ),
        b"POST /docs HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6;ext=1\r\n world\r\n0\r\nTrailer-A: x\r\n\r\n".to_vec(),
        b"POST /docs HTTP/1.1\r\nHost: a\r\nTransfer-Encoding: chunked\r\n\r\n1a\r\n{\"title\":\"chunks and all\"}\r\n0\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n".to_vec(),
        b"GET /a HTTP/1.1\r\nHost: a\r\n\r\nGET /b?x=%41%2 HTTP/1.1\r\nHost: b\r\n\r\n".to_vec(),
        // Framings refused: a length beside a coding, a folded line, a bare
        // LF, a name with a space before its colon.
        b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 5\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_vec(),
        b"GET / HTTP/1.1\r\nHost: a\r\nX-A: 1\r\n folded\r\n\r\n".to_vec(),
        b"GET / HTTP/1.1\nHost: a\n\n".to_vec(),
        b"GET / HTTP/1.1\r\nHost : a\r\n\r\n".to_vec(),
        b"POST / HTTP/1.1\r\nHost: a\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd".to_vec(),
        // A head read one way: the request line's three parts and version,
        // one Host and one Authorization, every Connection token, no `%2F`
        // in a path.
        b"GET  / HTTP/1.1\r\nHost: a\r\n\r\n".to_vec(),
        b"GET /\tHTTP/1.1\r\nHost: a\r\n\r\n".to_vec(),
        b"GET / HTTP/9.9\r\nHost: a\r\n\r\n".to_vec(),
        b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n".to_vec(),
        b"GET / HTTP/1.1\r\nHost: a, b\r\n\r\n".to_vec(),
        b"GET / HTTP/1.1\r\nHost: a\r\nAuthorization: Bearer x\r\nAuthorization: Bearer y\r\n\r\n".to_vec(),
        b"GET / HTTP/1.1\r\nHost: a\r\nConnection: keep-alive, close\r\n\r\nGET / HTTP/1.1\r\nHost: a\r\n\r\n".to_vec(),
        b"GET /t/a%2Fb HTTP/1.1\r\nHost: a\r\n\r\n".to_vec(),
        b"GET /%5Fadmin/tenants HTTP/1.1\r\nHost: a\r\n\r\n".to_vec(),
    ];
    s.dedup();
    each_way(&s, 3)
}

/// A reader handing out at most `step` bytes a read, as a slow client's
/// socket does: a line's and a chunk's reads then end where a read does.
struct Trickle<'a> {
    bytes: &'a [u8],
    step: usize,
}

impl Read for Trickle<'_> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n = out.len().min(self.step).min(self.bytes.len());
        out[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

fn http(data: &[u8]) {
    let Some((&how, bytes)) = data.split_first() else {
        return;
    };
    let max_body = 64 << 10;
    match how % 3 {
        0 => requests(&mut std::io::Cursor::new(bytes), max_body),
        n => {
            let step = 1 + (how as usize / 3) % 7 * n as usize;
            let mut r = std::io::BufReader::with_capacity(step.max(1), Trickle { bytes, step });
            requests(&mut r, max_body)
        }
    }
}

/// Requests read off `r` until one is refused or the bytes end, as a
/// connection reads them, each looked at as a route would.
fn requests<R: BufRead>(r: &mut R, max_body: usize) {
    for _ in 0..256 {
        match fennec_http::http::read_request(r, max_body) {
            Ok(Some(req)) => {
                let _ = req.segments();
                let _ = req.header("content-type");
                if let Ok(r) = fennec_http::api::route(routed_over(), &req) {
                    trees_held(&r.statement);
                }
                if !req.keep_alive {
                    return;
                }
            }
            Ok(None) | Err(_) => return,
        }
    }
}

// ------------------------------------------------------------------ json

const JSON_TOKENS: &[&[u8]] = &[
    b"{",
    b"}",
    b"[",
    b"]",
    b":",
    b",",
    b"\"",
    b"\\",
    b"\\u",
    b"\\ud800",
    b"\\udc00",
    b"\\ud83d\\ude00",
    b"\\uDBFF\\uDFFF",
    b"\\u0000",
    b"\\u+",
    b"\\/",
    b"\\q",
    b"\x01",
    b"\x1f",
    b"null",
    b"true",
    b"false",
    b"-",
    b"e+",
    b"E-",
    b".",
    b"0",
    b"1e308",
    b"\"id\":",
    b"\"$vector\":",
    b"[[[[[[[[",
    b"]]]]]]]]",
];

fn json_seeds() -> Vec<Vec<u8>> {
    let mut s: Vec<Vec<u8>> = [
        "null",
        "true",
        "-0",
        "0.1",
        "1e400",
        "-1e-400",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775809",
        "123456789012345678901234567890",
        "[1, 2.5, -3e2, 16777217]",
        r#"{"a": {"b": [1, "x", null, true, {"c": []}]}, "z": "é😀\n\t"}"#,
        r#"[{"id": 1, "title": "a", "v": [0.1, 0.2]}, {"id": 2, "meta": {"lang": "tr"}}]"#,
        r#"{"q": "get docs", "params": [1, "two", [3, 4], {"five": 5}]}"#,
        r#""\ud800""#,
        r#"{"\ud83d\ude00": ["\u00e9\ud83d\ude00x", "\ude00\ud83d", "\ud83d\ud83d\ude00"]}"#,
        r#"{"a": 1, "a": 2}"#,
        r#"["\"\\\/\b\f\n\r\t", "\u0000\u001F\u007f\uFFFF"]"#,
        r#"["\q", "\u+041", "\u-041", "\u 041", "\U0041", "\é"]"#,
        "[\"a\tb\", \"\u{1}\", \"\\\n\"]",
    ]
    .iter()
    .map(|t| t.as_bytes().to_vec())
    .collect();
    let deep = |n: usize| ("[".repeat(n) + &"]".repeat(n)).into_bytes();
    s.push(deep(64));
    s.push(deep(65));
    // The repository's JSON fixtures, each member of their top value a seed.
    for dir in ["integrations", "integrations/openapi"] {
        let Ok(entries) = std::fs::read_dir(repo().join(dir)) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        files.sort();
        for f in files
            .iter()
            .filter(|f| f.extension().is_some_and(|e| e == "json"))
        {
            let Ok(text) = std::fs::read_to_string(f) else {
                continue;
            };
            match fennec_core::json::parse_json(&text) {
                Ok(Value::Object(members)) => {
                    for (_, v) in members.iter().take(64) {
                        s.push(fennec_core::json::to_string(v).into_bytes());
                    }
                }
                Ok(Value::List(items)) => {
                    for v in items.iter().take(64) {
                        s.push(fennec_core::json::to_string(v).into_bytes());
                    }
                }
                _ => s.push(text.into_bytes()),
            }
        }
    }
    s
}

fn json(data: &[u8]) {
    use fennec_core::json;
    let text = String::from_utf8_lossy(data);
    // The other readers are read below, under a budget and with none.
    let _ = json::parse(&text);
    let _ = json::parse_object(&text);
    // Under a server's budget of values (`Config::max_values`), small here,
    // a reader reads what it reads with none, or refuses as it refuses
    // with none, or in the budget's words: a quick list given up on and
    // read the general way is charged once, never twice, and a budget
    // changes no value read. What it read within the budget charged it
    // every value it holds (`json::charged`, the reading's own one at the
    // top beside): a reader making values it never charged -- a list of
    // documents' every document, once -- reads past any budget.
    type Reader = fn(&str) -> fennec_core::error::Result<fennec_core::value::Value>;
    let readers: [(u64, Reader); 3] = [
        (1, json::parse_json),
        (0, |t| {
            json::parse_params(t).map(fennec_core::value::Value::List)
        }),
        // A lone document is its members, a list of them a value each.
        (0, |t| {
            json::parse_documents(t).map(|mut docs| match t.trim().starts_with('{') {
                true => fennec_core::value::Value::Object(docs.pop().unwrap_or_default()),
                false => fennec_core::value::Value::List(
                    docs.into_iter()
                        .map(fennec_core::value::Value::Object)
                        .collect(),
                ),
            })
        }),
    ];
    let mut whole = None;
    for (top, read) in readers {
        let budgeted = {
            let _b = fennec_core::engine::Values::budget(16);
            read(&text)
        };
        if let Ok(v) = &budgeted {
            let n = top + json::charged(v);
            assert!(
                n <= 16,
                "{text:?} read into {n} values under a budget of 16"
            );
        }
        let plain = read(&text);
        match (&budgeted, &plain) {
            (Ok(a), Ok(b)) => assert!(
                a.cmp_value(b) == std::cmp::Ordering::Equal,
                "{text:?} read as {a:?} under a budget, {b:?} without"
            ),
            (Err(fennec_core::error::Error::Query(m)), _)
                if m.starts_with(fennec_core::engine::PAST_VALUES) => {}
            (Err(a), Err(b)) => assert_eq!(a, b, "{text:?}"),
            (a, b) => panic!("{text:?} read as {a:?} under a budget, {b:?} without"),
        }
        // `parse_json`'s, written back below: read once, each reader of a
        // long text being most of what a run costs.
        if top == 1 {
            whole = plain.ok();
        }
    }
    // What is read is written back and read as itself, as `=` compares,
    // every number among it: one past a double's range, which JSON cannot
    // say back, is refused by the reader (`num::past_range`), where it
    // read `1e400` as an infinity written back as `null`, and the round
    // trip was held to finite values alone.
    if let Some(v) = whole {
        let out = json::to_string(&v);
        let again =
            json::parse_json(&out).unwrap_or_else(|e| panic!("{out:?} written, then refused: {e}"));
        assert!(
            again.cmp_value(&v) == std::cmp::Ordering::Equal,
            "{text:?} read as {v:?}, written as {out:?}, read back as {again:?}"
        );
        // Written as Python's `json.dumps` and .NET's `Utf8JsonWriter`
        // write it, every character past ASCII an escape and one past the
        // BMP a pair, it reads as itself too: read a half at a time, every
        // such character came back as two U+FFFD, and the round trip above,
        // whose writer escapes none, never met a pair.
        let escaped = ascii_escaped(&out);
        let again = json::parse_json(&escaped)
            .unwrap_or_else(|e| panic!("{escaped:?} written, then refused: {e}"));
        assert!(
            again.cmp_value(&v) == std::cmp::Ordering::Equal,
            "{text:?} read as {v:?}, written as {escaped:?}, read back as {again:?}"
        );
        // Each string the text holds is the one the standard library
        // decodes from the UTF-16 units it says (`char::decode_utf16`), a
        // lone surrogate U+FFFD: a wrong decode reads the same both ways
        // round, and only a reader beside it sees it. Members are sorted
        // by key, so the strings are compared as a sorted list.
        let mut read = Vec::new();
        strings_in(&v, &mut read);
        let mut said = strings_said(&text);
        read.sort();
        said.sort();
        assert_eq!(read, said, "{text:?} read as {v:?}");
    }
}

/// `text` with every character past ASCII written as its `\u` escapes, a
/// pair for one past the BMP.
fn ascii_escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c.is_ascii() {
            true => out.push(c),
            false => {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    out
}

/// Every key and text in `v`.
fn strings_in(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Text(t) => out.push(t.clone()),
        Value::List(items) => items.iter().for_each(|v| strings_in(v, out)),
        Value::Object(members) => {
            for (k, v) in members {
                out.push(k.clone());
                strings_in(v, out);
            }
        }
        _ => {}
    }
}

/// Every string a JSON text the reader took says, decoded apart from it:
/// its characters' and its escapes' UTF-16 units, put together by the
/// standard library. Each is one RFC 8259 (section 7) writes, or the reader
/// took what it refuses (docs/design/http.md#escaped-characters): a
/// character under U+0020, an escape other than its eight, a `\u` and
/// anything but four hex digits -- `from_str_radix`, which the reader read
/// them with, takes a sign, and `\u+041` was an `A`.
fn strings_said(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut units: Vec<u16> = Vec::new();
        let unit = |units: &mut Vec<u16>, c: char| {
            units.extend_from_slice(c.encode_utf16(&mut [0; 2]));
        };
        loop {
            match chars.next().expect("a string the reader took ends") {
                '"' => break,
                '\\' => match chars.next().expect("an escape the reader took") {
                    'n' => unit(&mut units, '\n'),
                    't' => unit(&mut units, '\t'),
                    'r' => unit(&mut units, '\r'),
                    'b' => unit(&mut units, '\u{8}'),
                    'f' => unit(&mut units, '\u{c}'),
                    c @ ('"' | '\\' | '/') => unit(&mut units, c),
                    'u' => {
                        let hex: String = chars.by_ref().take(4).collect();
                        assert!(
                            hex.len() == 4 && hex.bytes().all(|d| d.is_ascii_hexdigit()),
                            "{text:?}: `\\u{hex}` taken"
                        );
                        units.push(u16::from_str_radix(&hex, 16).expect("four digits"));
                    }
                    other => panic!("{text:?}: the escape `\\{other}` taken"),
                },
                c if c < ' ' => panic!("{text:?}: U+{:04X} taken unescaped", c as u32),
                c => unit(&mut units, c),
            }
        }
        out.push(
            char::decode_utf16(units)
                .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect(),
        );
    }
    out
}

// ------------------------------------------------------------- fennecql

const FENNECQL_TOKENS: &[&[u8]] = &[
    b"get ",
    b"put ",
    b"insert ",
    b"set ",
    b"del ",
    b"create collection ",
    b"create index on ",
    b"create statement ",
    b"alter collection ",
    b"drop ",
    b"select ",
    b"where ",
    b"order ",
    b"limit ",
    b"offset ",
    b"group ",
    b"lookup ",
    b"near ",
    b"match ",
    b"fuse ",
    b"rerank ",
    b"facet ",
    b"returning ",
    b"require ",
    b"explain ",
    b"begin",
    b"commit",
    b" check ",
    b" end",
    b" after set ",
    b" on hook ",
    b"new.",
    b"call ",
    b"in (get ",
    b"$1",
    b"$name",
    b"@hash",
    b"@sorted",
    b"@unique",
    b"@text",
    b"@hnsw",
    b"@geo",
    b"@ttl(1h)",
    b"@inverted",
    b"vector<3>",
    b"sparse<8>",
    b"[[[[",
    b"]]]]",
    b"((((",
    b"))))",
    b"{a: ",
    b"}",
    b"'",
    b"\"",
    b"`",
    b"--",
    b"/*",
    b"*/",
    b";",
    b"#>>",
    b"\\ud83d\\ude00",
    b"\\u00",
    b"2026-01-01",
    b" order by 1",
    b" group by ",
    b" filter (where ",
    b"coalesce(",
    b"greatest(",
    b"case when ",
    b" then ",
    b" else ",
    b" end",
    b"'1970-01-01'",
    b" and ",
    b" or ",
    b" not ",
    b" = ",
    b" != ",
    b" like ",
    b" is null",
    b" json",
    b" nocase",
    b" collate tr",
    b"SELECT * FROM ",
    b" JOIN ",
    b" ON ",
    b"WITH ",
];

fn fennecql_seeds() -> Vec<Vec<u8>> {
    let mut s: Vec<Vec<u8>> = [
        "create collection docs (title text @text, n int @sorted, v vector<3> @hnsw, meta json, tags [text], at timestamp @ttl(1h))",
        "put docs {title: 'a b', n: 1, v: [0.1, 0.2, 0.3], meta: {lang: 'tr', rank: [1, 2.5]}, tags: ['x']}",
        "get docs where n > 1 and title match 'b' order n desc limit 10 offset 2",
        "get docs near v [0.1, 0.2, 0.3] limit 5 select id, _score",
        "get docs where id in (get docs where n = 1 select id) lookup tags on id = n required",
        "set docs {n: n + 1} where meta.lang = 'tr' order n limit 3 returning id, n",
        "del docs where at < now() - 86400000 require 2 else 'two rows'",
        "get docs select n, count(*) as c, approx_count_distinct(title) group n having c > 1 facet tags top 5",
        "create statement bump($by int) as set docs {n: n + $by} where n > 0",
        // A named statement's every place a tree sits, and a write's
        // `order` keys, each in a seed of its own (`roots`).
        "create statement move($from int, $to int, $k int) claims (sub text) check $k > 0 and $from != $to as begin set docs {n: n - $k} where id = $from and title = $jwt.sub order abs(n - 2) limit 1; set docs {n: n + $k} where id = $to; get docs where id in [$from, $to] order n select id, n end",
        "create statement noted after set docs where new.n > old.n as insert docs {title: new.title, n: new.n}",
        "create statement paid($id int from event.data.id) on hook stripe where event.type = 'paid' as set docs {n: 1} where id = $id",
        "call move {from: 1, to: 2, k: 3} as {sub: 'a'}",
        "CALL move(1, 2, k => 3)",
        "del docs where n > 1 order n * 2 desc limit 2 returning id",
        "begin",
        "commit",
        "SELECT a, b FROM t JOIN u ON t.id = u.t_id WHERE a > 1 ORDER BY 1 LIMIT 3",
        "create table t (a integer primary key, b text[], c jsonb, d vector(3))",
        "get docs where title like 'a%' or not (n between 1 and 5) and highlight(title) is not null",
        // Lists of lists beside what may hold them, and a filter left out.
        "get docs where meta = [['x', 1], [true]] or meta.a has [[[0, 0.5]], {k: [['x']]}]",
        "get docs where ($1 = '' or at >= $1) and case when $2 is null then true else n != $2 end",
        // What any row refuses, by a comparison of nothing.
        "get t where x in ()",
        // What answers one of several values, a time and a text among them,
        // beside a value, alone, as a key, and within one another.
        "get docs where coalesce(at, '1970-01-01') != $1 and case when $1 = '' then n else $1 end = 5 or coalesce(b, 'false')",
        "get docs select max(coalesce(at, $1)) as m, greatest(n, least(n, coalesce(n, $2)), 5) as g order coalesce(at, meta.a, '1970-01-01') desc",
        "delete from docs where id not in (select max(n) as k from t group by title) and not exists (select 1 from d where d.title = docs.title)",
        // A list's names beside its fields', a time and the text of one told apart.
        "select coalesce(at, '2026-01-05') as at, coalesce(max(n), '0') as n from docs group by 1 having max(n) > 5 and n != $1 order by 1",
        "select id, coalesce(coalesce(meta.a, n), $1) as n, count(distinct coalesce(at, n)) as c from docs order by coalesce(n, 0), n",
    ]
    .iter()
    .map(|t| t.as_bytes().to_vec())
    .collect();
    s.push(
        ("get d where n = ".to_string() + &"(".repeat(600) + "1" + &")".repeat(600)).into_bytes(),
    );
    s.push(
        ("create collection c (f ".to_string() + &"[".repeat(65) + "int" + &"]".repeat(65) + ")")
            .into_bytes(),
    );
    // The repository's texts: `tools/fennecql_corpus.py --list`, which the
    // make target writes beside the build, `{"text": ..., "from": ...}` a
    // line.
    if let Ok(lines) = std::fs::read_to_string(seeds_dir().join("fennecql.jsonl")) {
        for line in lines.lines() {
            if let Ok(Value::Object(members)) = fennec_core::json::parse_json(line) {
                for (k, v) in members {
                    if let ("text", Value::Text(t)) = (k.as_str(), v) {
                        s.push(t.into_bytes());
                    }
                }
            }
        }
    }
    s
}

fn fennecql(data: &[u8]) {
    let text = String::from_utf8_lossy(data);
    for read in [fennec_ql::parse(&text), fennec_ql::parse_exact(&text)] {
        read.iter().flatten().for_each(trees_held);
        read.iter().flatten().for_each(kinds_settled);
        read.iter().flatten().for_each(json_is_any);
    }
    // The tokens' count of the parameters is the trees', one past a `u32`
    // its end.
    if let Ok((read, named)) = fennec_ql::parse_naming(&text) {
        let walked = read.iter().map(Statement::max_param).max().unwrap_or(0);
        assert!(walked.min(u32::MAX as usize) <= named.highest as usize);
        assert!(named.run <= named.highest);
        // Those a server keeps beside the text are its tokens' too.
        let mut first = 0u32;
        for i in fennec_ql::places(&text, &read).expect("a text that parsed") {
            first |= u32::try_from(i).map_or(0, |i| 1u32.checked_shl(i).unwrap_or(0));
        }
        assert_eq!(first, named.first);
    }
    // A query string's lists, each read from its first token as no
    // statement is: a `>` there was read at the place before 0
    // (docs/design/conventions.md#arithmetic).
    //
    // A server asks the kinds of one that may compare alone: one that does and
    // passes for a list of names would run unasked.
    let list = fennec_ql::parse_select_list(&text).map(|l| Select {
        aggregate: l.aggregate,
        computed: l.computed,
        ..Select::default()
    });
    let group = fennec_ql::parse_group_list(&text).map(|group| Select {
        group,
        ..Select::default()
    });
    let facets = fennec_ql::parse_facet_list(&text).map(|facets| Select {
        facets,
        ..Select::default()
    });
    for s in [list, group, facets].into_iter().flatten() {
        let compares = fennec_core::engine::compares_kinds(&Statement::Select(s));
        assert!(!compares || fennec_http::api::compares(&text));
    }
}

/// What a server is told of `s`'s comparisons by what it keeps is what the
/// engine answers asked anew: of one that compares nothing, that no values
/// refuse it, and of any other the same whatever was let through before it, a
/// text beside a time naming one or none by what it holds.
fn kinds_settled(s: &Statement) {
    let db = compared_over();
    let texts = |t: &str| Value::Text(t.into());
    let time = "2026-01-01T00:00:00Z";
    let handed = |t: &str, n: i64| {
        vec![
            texts(t),
            Value::Int(n),
            Value::List(vec![texts(t), texts(time)]),
            Value::Vector(vec![n as f32]),
            texts(t),
        ]
    };
    let text = fennec_core::engine::Compares::kept(std::slice::from_ref(s));
    // An empty text leaves out a filter that begins with `$1 = ''`.
    let turns = [
        handed(time, 1),
        handed("soon", 2),
        handed("", 1),
        handed(time, 1),
        vec![],
    ];
    for params in turns {
        let held = db.kinds_held(s, &params);
        assert_eq!(db.kinds_settled(text, s, &params), held);
    }
}

/// A json field may hold any value written, however deep it nests, so that no
/// comparison with one is refused for what stands beside it: each literal of
/// `s`, beside one by each operator.
fn json_is_any(s: &Statement) {
    static ASKED: OnceLock<Vec<Statement>> = OnceLock::new();
    let asked = ASKED.get_or_init(|| {
        let sides = [
            "meta",
            "meta.a",
            "coalesce(meta, n)",
            "coalesce(meta.a, 'x')",
            "case when b then meta else at end",
        ];
        let conditions = [
            "{} = $1",
            "$1 != {}",
            "{} < $1",
            "$1 <= {}",
            "{} > $1",
            "{} >= $1",
            "{} in [$1]",
            "not {} in $2",
            "{} has $1",
            "not $2 has {}",
        ];
        (sides.iter())
            .flat_map(|side| conditions.map(|c| c.replace("{}", side)))
            .map(|c| fennec_ql::parse_one(&format!("get docs where {c}")).expect("a condition"))
            .collect()
    });
    let mut values = Vec::new();
    roots(s, &mut |e| literals_in(e, &mut values));
    // Those that nest first, and no more than a text's own length allows.
    values.sort_by_key(|v| !matches!(v, Value::List(_) | Value::Object(_)));
    for v in values.into_iter().take(4) {
        let params = [v.clone(), Value::List(vec![v.clone()])];
        for s in asked {
            let held = compared_over().kinds_held(s, &params);
            assert_eq!(held, Ok(()), "{s:?} {v:?}");
        }
    }
}

/// Every literal in `e`.
fn literals_in<'a>(e: &'a Expr, out: &mut Vec<&'a Value>) {
    if let Expr::Lit(v) = e {
        out.push(v);
    }
    e.each_child(&mut |c| literals_in(c, out));
}

/// The database a statement's comparisons are asked over: a field of each kind.
fn compared_over() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Database::new();
        for name in ["docs", "t", "d"] {
            let text = format!(
                "create collection {name} (title text, n int, v vector<3>, meta json, \
                 tags [text], at timestamp, b bool, xs [int], p geo, h bytes)"
            );
            db.execute(&fennec_ql::parse_one(&text).expect("a schema"))
                .expect("a collection");
        }
        db
    })
}

/// The database a request is routed over: a collection of each kind of
/// field a query string's condition reads.
fn routed_over() -> &'static Database {
    static DB: OnceLock<Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = Database::new();
        let text = "create collection a (n int @hash, t text, f float, b bool, at timestamp, \
                    xs [text], j json); create collection b (n int @hash, k int)";
        for s in fennec_ql::parse(text).expect("the collections") {
            db.execute(&s).expect("the collections");
        }
        db
    })
}

/// Every expression tree `s` holds is at most `MAX_EXPR_DEPTH` deep,
/// whoever made it -- the parser as it counts, a join's terms laid out
/// again, `using`, the query string -- measured by the walk of the
/// finished tree: a tree past it is the next reader's overflow, found here
/// rather than by one (docs/design/crates.md#limits). Every tree: each
/// place one can sit is [`roots`]'.
fn trees_held(s: &Statement) {
    use fennec_core::query::MAX_EXPR_DEPTH;
    roots(s, &mut |e| {
        let d = e.depth();
        assert!(d <= MAX_EXPR_DEPTH, "a tree {d} levels deep");
    });
}

/// Calls `f` on the root of every expression tree `s` holds, wherever it
/// sits: a write's values, filter and `order` keys, a select's clauses, a
/// named statement's `check`, its binding's or its hook's condition and its
/// body -- each of the body's statements walked as a statement, however
/// deep bodies nest, though the parser reads none inside another -- and a
/// call's arguments and claims. Each `match` has no `_` arm and each struct
/// is taken apart with no `..`, so a variant or a field the language gains
/// does not compile here until this walk says whether a tree sits in it.
/// What holds none is named `_`: a name, a number, a type, an index's
/// settings, and a literal's or a default's `Value`, which is held to a
/// limit of its own (docs/design/crates.md#how-deep-a-value-nests). The
/// walk meets each root once and a select's once more, by
/// `Select::each_tree`, the two lists sorted by address to be compared
/// ([`select_roots`]): linear in the statement but for that sort, `k log k`
/// in a select of `k` roots.
fn roots<'a>(s: &'a Statement, f: &mut dyn FnMut(&'a Expr)) {
    use fennec_core::named::{Binding, Call, Claim, Definition, Param, Place, Schedule, Webhook};
    use fennec_core::schema::Composite;
    match s {
        Statement::CreateCollection {
            schema,
            if_not_exists: _,
        } => schema_holds_none(schema),
        Statement::DropCollection {
            name: _,
            if_exists: _,
        }
        | Statement::DropComposite {
            collection: _,
            keys: _,
            if_exists: _,
        }
        | Statement::ListCollections
        | Statement::Describe(_)
        | Statement::Compact(_)
        | Statement::DropStatement {
            name: _,
            if_exists: _,
        }
        | Statement::ListStatements
        | Statement::DescribeStatement(_) => {}
        Statement::CreateIndex {
            collection: _,
            field: _,
            kind,
            if_not_exists: _,
        } => index_holds_none(kind),
        Statement::CreateComposite {
            collection: _,
            index: Composite { keys: _, unique: _ },
            if_not_exists: _,
        } => {}
        Statement::AlterCollection {
            collection: _,
            change,
        } => match change {
            Alter::AddField(field) => field_holds_none(field),
            Alter::DropField(_) | Alter::RenameField(_, _) | Alter::Ttl(_, _) => {}
        },
        Statement::Put {
            collection: _,
            docs,
            docs_param: _,
            insert: _,
            if_absent: _,
            else_set,
            require,
            pick,
        } => {
            for (_, e) in docs.iter().flatten() {
                f(e);
            }
            for (_, e) in else_set.iter().flatten() {
                f(e);
            }
            require_holds_none(require);
            pick_roots(pick, f);
        }
        Statement::Select(sel) | Statement::Explain(sel) => select_roots(sel, f),
        Statement::Update {
            collection: _,
            set,
            filter,
            require,
            pick,
        } => {
            for (_, e) in set {
                f(e);
            }
            if let Some(e) = filter {
                f(e);
            }
            require_holds_none(require);
            pick_roots(pick, f);
        }
        Statement::Delete {
            collection: _,
            filter,
            require,
            pick,
        } => {
            if let Some(e) = filter {
                f(e);
            }
            require_holds_none(require);
            pick_roots(pick, f);
        }
        Statement::CreateStatement(d) => {
            let Definition {
                name: _,
                replace: _,
                params,
                claims,
                public: _,
                scans: _,
                comment: _,
                check,
                body,
                block: _,
                text: _,
                after,
                schedule,
                hook,
            } = &**d;
            params.iter().for_each(
                |Param {
                     name: _,
                     ty: _,
                     default: _,
                 }| {},
            );
            claims.iter().for_each(
                |Claim {
                     name: _,
                     ty: _,
                     from: _,
                 }| {},
            );
            if let Some(e) = check {
                f(e);
            }
            if let Some(b) = after {
                let Binding {
                    collection: _,
                    events: _,
                    condition,
                    places,
                } = &**b;
                places.iter().for_each(|Place { old: _, field: _ }| {});
                if let Some(e) = condition {
                    f(e);
                }
            }
            if let Some(s) = schedule {
                let Schedule { when: _, zone: _ } = &**s;
            }
            if let Some(h) = hook {
                let Webhook {
                    name: _,
                    condition,
                    sources: _,
                } = &**h;
                if let Some(e) = condition {
                    f(e);
                }
            }
            for s in body {
                roots(s, f);
            }
        }
        Statement::Call(c) => {
            let Call {
                name: _,
                args,
                claims,
            } = &**c;
            args_roots(args, f);
            if let Some(claims) = claims {
                args_roots(claims, f);
            }
        }
    }
}

/// [`roots`] of a select: its clauses', a facet's filter's and each
/// `lookup` level's. Held to [`Select::each_tree`], which `Expr::depth`
/// measures an inner `get` by: a tree that walk left out would stand under
/// an `in` unmeasured, wherever this one finds it at the top.
fn select_roots<'a>(sel: &'a Select, f: &mut dyn FnMut(&'a Expr)) {
    use fennec_core::query::{Facet, Flat, Mark};
    let Select {
        collection: _,
        project: _,
        filter,
        near,
        matcher,
        rerank,
        order,
        limit: _,
        offset: _,
        count: _,
        lookup,
        aggregate,
        group,
        having,
        computed,
        fuse,
        marks,
        facets,
        require,
        flat,
        pairs: _,
    } = sel;
    let mut found: Vec<&'a Expr> = Vec::new();
    if let Some(Near {
        field: _,
        vector,
        ef: _,
        exact: _,
        metric: _,
    }) = near
    {
        found.push(vector);
    }
    if let Some(Match {
        field: _,
        query,
        within: _,
        fuzzy: _,
        prefix: _,
    }) = matcher
    {
        found.push(query);
    }
    if let Some(Rerank {
        field: _,
        vector,
        candidates: _,
    }) = rerank
    {
        found.push(vector);
    }
    for Mark {
        field: _,
        snippet: _,
        args,
    } in marks
    {
        found.extend(args);
    }
    for Facet {
        field: _,
        top: _,
        ranges: _,
        disjunctive: _,
        rest,
    } in facets
    {
        found.extend(rest.iter().flatten());
    }
    level_roots(filter, aggregate, group, having, order, &mut found);
    found.extend(computed.iter().map(|Column { expr, name: _ }| expr));
    let mut level = lookup.as_ref();
    while let Some(Lookup {
        collection: _,
        on: _,
        parent: _,
        project: _,
        aggregate,
        group,
        having,
        filter,
        order,
        limit: _,
        offset: _,
        required: _,
        next,
    }) = level
    {
        level_roots(filter, aggregate, group, having, order, &mut found);
        level = next.as_deref();
    }
    // `fuse`'s, `require`'s and a join's flat rows' are numbers and names.
    fuse.iter().for_each(
        |Fuse {
             k: _,
             candidates: _,
         }| {},
    );
    require_holds_none(require);
    flat.iter().for_each(|flat| {
        let Flat {
            columns: _,
            offset: _,
            limit: _,
            shown: _,
            names: _,
            probe: _,
        } = &**flat;
    });

    let mut measured = Vec::with_capacity(found.len());
    sel.each_tree(&mut |e| measured.push(e));
    let at = |e: &&Expr| std::ptr::from_ref::<Expr>(*e) as usize;
    found.sort_unstable_by_key(at);
    measured.sort_unstable_by_key(at);
    assert!(
        found.len() == measured.len() && found.iter().zip(&measured).all(|(a, b)| std::ptr::eq(*a, *b)),
        "Select::each_tree, which Expr::depth measures an inner `get` by, meets {} trees of a select holding {}, not the same",
        measured.len(),
        found.len()
    );
    for e in found {
        f(e);
    }
}

/// The roots of what a select or a `lookup` level evaluates over its rows.
fn level_roots<'a>(
    filter: &'a Option<Expr>,
    list: &'a [Column],
    group: &'a [Expr],
    having: &'a Option<Expr>,
    order: &'a [Sort],
    found: &mut Vec<&'a Expr>,
) {
    found.extend(filter.iter().chain(having).chain(group));
    found.extend(list.iter().map(|Column { expr, name: _ }| expr));
    found.extend(order.iter().filter_map(sort_root));
}

/// An `order` key's expression, where it is more than a field.
fn sort_root(s: &Sort) -> Option<&Expr> {
    let Sort {
        field: _,
        asc: _,
        collate: _,
        expr,
    } = s;
    expr.as_ref()
}

/// A write's `order` keys: `set` and `del` pick their rows by them, and a
/// `put`'s pick has none, which the type does not say.
fn pick_roots<'a>(pick: &'a Option<Box<fennec_core::query::Pick>>, f: &mut dyn FnMut(&'a Expr)) {
    if let Some(p) = pick {
        let fennec_core::query::Pick {
            order,
            limit: _,
            returning: _,
            conflict: _,
        } = &**p;
        for e in order.iter().filter_map(sort_root) {
            f(e);
        }
    }
}

/// A call's arguments or claims: by name, or by place and then by name.
fn args_roots<'a>(args: &'a fennec_core::named::Args, f: &mut dyn FnMut(&'a Expr)) {
    use fennec_core::named::Args;
    match args {
        Args::None | Args::Param(_) => {}
        Args::Named(named) => {
            for (_, e) in named {
                f(e);
            }
        }
        Args::Placed(placed, named) => {
            for e in placed {
                f(e);
            }
            for (_, e) in named {
                f(e);
            }
        }
    }
}

/// `require`'s count and reason.
fn require_holds_none(require: &Option<fennec_core::query::Require>) {
    require
        .iter()
        .for_each(|fennec_core::query::Require { n: _, reason: _ }| {});
}

/// A schema's fields, paths and composites: names, types and indexes.
fn schema_holds_none(schema: &Schema) {
    let Schema {
        name: _,
        fields,
        paths,
        dropped: _,
        composites,
    } = schema;
    fields.iter().chain(paths).for_each(field_holds_none);
    composites
        .iter()
        .for_each(|fennec_core::schema::Composite { keys: _, unique: _ }| {});
}

fn field_holds_none(field: &Field) {
    let Field {
        name: _,
        ty: _,
        index,
        beside: _,
        required: _,
        collate: _,
        nocase: _,
    } = field;
    index_holds_none(index);
}

/// An index's kind, its settings numbers: a partial index's condition
/// would be a tree here.
fn index_holds_none(kind: &IndexKind) {
    match kind {
        IndexKind::None
        | IndexKind::Hash { unique: _ }
        | IndexKind::Vector(_)
        | IndexKind::Text(_)
        | IndexKind::Sorted { ttl: _ }
        | IndexKind::Inverted
        | IndexKind::Geo => {}
    }
}

// ---------------------------------------------------------------- codec

const CODEC_TOKENS: &[&[u8]] = &[
    &[0],
    &[1, 1],
    &[
        2, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01,
    ],
    &[3, 0, 0, 0, 0, 0, 0, 0xf8, 0x7f],
    &[4, 3, b'a', b'b', b'c'],
    &[5, 2, 0xff, 0xfe],
    &[6, 2, 0, 0, 0x80, 0x3f, 0, 0, 0, 0x40],
    &[7, 1],
    &[7, 0xff, 0xff, 0xff, 0xff, 0x0f],
    &[8, 1, 0, 0x3c],
    &[9, 2],
    &[10, 8, 2, 1, 2, 0, 0, 0x80, 0x3f, 0, 0, 0x80, 0x3f],
    &[13, 1, 1, b'a'],
    &[15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
];

/// Values of every kind, each encoded: the codec's seeds.
fn codec_values() -> Vec<Value> {
    let obj =
        |m: Vec<(&str, Value)>| Value::Object(m.into_iter().map(|(k, v)| (k.into(), v)).collect());
    vec![
        Value::Null,
        Value::Bool(true),
        Value::Int(-9_000_000_000),
        Value::Float(-0.0),
        Value::Float(f64::NAN),
        Value::Timestamp(1_700_000_000_000),
        Value::Text("hello world".into()),
        Value::Bytes(vec![0, 1, 0xff]),
        Value::Vector(vec![0.1, -0.2, 0.3]),
        Value::Sparse(30_522, vec![(0, 0.5), (7, -1.25), (30_521, 3.0)]),
        Value::List(vec![
            Value::Int(1),
            Value::Text("a".into()),
            Value::List(vec![]),
        ]),
        obj(vec![
            ("a", Value::Int(1)),
            (
                "b",
                obj(vec![(
                    "c",
                    Value::List(vec![Value::Null, Value::Float(2.5)]),
                )]),
            ),
        ]),
    ]
}

fn codec_seeds() -> Vec<Vec<u8>> {
    let mut s = Vec::new();
    let values = codec_values();
    for v in &values {
        let mut b = Vec::new();
        fennec_core::codec::encode_value(&mut b, v);
        s.push(b);
    }
    // A document's fields, as a store holds them.
    let mut doc = Vec::new();
    for v in &values {
        fennec_core::codec::encode_value(&mut doc, v);
    }
    s.push(doc);
    let mut point = Vec::new();
    fennec_core::codec::encode_value_as(
        &mut point,
        &fennec_core::codec::geo_value((13.4, 52.5)),
        Some(&DataType::Geo),
    );
    s.push(point);
    let mut deep = Vec::new();
    for _ in 0..64 {
        deep.extend_from_slice(&[fennec_core::codec::TAG_LIST, 1]);
    }
    deep.push(0);
    s.push(deep);
    for ty in [
        DataType::List(Box::new(DataType::List(Box::new(DataType::Int)))),
        DataType::Vector(768, VecPrec::F16),
        DataType::Sparse(30_522),
    ] {
        let mut b = Vec::new();
        fennec_core::codec::encode_type(&mut b, &ty);
        s.push(b);
    }
    s.extend(kept_seeds("codec"));
    s
}

/// The schemas a document's bytes are read by: one of each type, and one
/// with a dropped place.
fn codec_schemas() -> &'static [fennec_core::schema::Schema] {
    static SCHEMAS: OnceLock<Vec<fennec_core::schema::Schema>> = OnceLock::new();
    SCHEMAS.get_or_init(|| {
        let mut out = Vec::new();
        for text in [
            "create collection a (n int, f float, t text, b bytes, at timestamp, ok bool)",
            "create collection b (v vector<3>, h vector<3, f16>, s sparse<16>, loc geo)",
            "create collection c (meta json, xs [int], tags [text], ys [[float]], at [timestamp])",
        ] {
            if let Ok(fennec_core::query::Statement::CreateCollection { schema, .. }) =
                fennec_ql::parse_one(text)
            {
                out.push(schema);
            }
        }
        if let Some(s) = out.first() {
            let mut dropped = s.clone();
            dropped.dropped = vec![1, 3];
            out.push(dropped);
        }
        out
    })
}

/// A document as the bytes of what it holds: its id, its fields' count,
/// and each field's name and value as `encode_value` writes them, a float
/// by its bits. What a reclaim keeps it copies as its bytes stood, so a
/// document read after it is this one bit for bit; `==` cannot say so of
/// one holding a `NaN`, which equals nothing -- the codec's own document
/// seed puts one at a kept place -- while these bytes find a `NaN` kept
/// equal and one with another payload, or a value moved, apart.
fn doc_bits(doc: &fennec_core::value::Document) -> Vec<u8> {
    use fennec_core::codec::{encode_str, encode_value, put_uvarint};
    let mut out = Vec::new();
    put_uvarint(&mut out, doc.id);
    put_uvarint(&mut out, doc.fields.len() as u64);
    for (name, v) in &doc.fields {
        encode_str(&mut out, name);
        encode_value(&mut out, v);
    }
    out
}

fn codec(data: &[u8]) {
    use fennec_core::codec::*;
    let mut read = 0;
    let decoded = decode_value(data, &mut read);
    let mut skipped = 0;
    let skip = skip_value(data, &mut skipped);
    // The skip passes over what the decode reads: the same bytes, never a
    // refusal of what the decode took.
    if decoded.is_ok() {
        assert!(skip.is_ok(), "decoded, and the skip refused it: {skip:?}");
        assert_eq!(read, skipped, "the decode and the skip end apart");
    }
    if let Ok(v) = &decoded {
        let mut once = Vec::new();
        encode_value(&mut once, v);
        let again = decode_value(&once, &mut 0)
            .unwrap_or_else(|e| panic!("{v:?} written, then refused: {e}"));
        let mut twice = Vec::new();
        encode_value(&mut twice, &again);
        assert_eq!(once, twice, "{v:?} written, read and written again");
    }
    let _ = skip_field(data, &mut 0);
    let _ = decode_type(data, &mut 0);
    for path in ["a", "b.c", "a.b.c.d"] {
        let _ = decode_path(data, 0, path);
    }
    let mut reclaimed = Vec::new();
    for schema in codec_schemas() {
        let read = schema.read_doc(1, data);
        // What a compact reclaims of a dropped place reads as the payload
        // did, and leaves nothing more to reclaim; the walk a compact makes
        // first says so of every payload it changes.
        let looked = fennec_core::schema::reclaims(&schema.dropped, data);
        if fennec_core::schema::reclaim(&schema.dropped, data, &mut reclaimed) {
            assert!(looked, "reclaimed, and the walk said nothing would be");
            if let Ok(doc) = &read {
                let again = schema.read_doc(1, &reclaimed);
                assert_eq!(
                    again.as_ref().ok().map(doc_bits),
                    Some(doc_bits(doc)),
                    "reclaimed, read otherwise: {again:?}, read before as {doc:?}"
                );
            }
            assert!(!fennec_core::schema::reclaim(
                &schema.dropped,
                &reclaimed,
                &mut Vec::new()
            ));
            assert!(!fennec_core::schema::reclaims(&schema.dropped, &reclaimed));
        }
    }
}

// ---------------------------------------------------------------- image

const IMAGE_TOKENS: &[&[u8]] = &[
    b"FENECDB\x01",
    &[0x83],
    &[0x81],
    &[0x89],
    &[0x8b],
    &[0x8d],
    &[3],
    &[1],
    &[9],
    &[6],
    &[4],
    &[13],
];

/// What each seed file is written by: a script of steps run against a file
/// a server's way (`fs::open`), a step of several statements one block --
/// one record -- and each file kept as written and summed anew.
const SCRIPTS: &[&[&[&str]]] = &[
    &[
        &["create collection docs (title text @text, body text, n int @sorted, price float @hash, tags [text], meta json, at timestamp, email text nocase @unique, loc geo @geo, v vector<4> @hnsw)"],
        &["put docs {id: 1, title: 'hello world', body: 'a b c', n: 1, price: 1.5, tags: ['a', 'b'], meta: {a: {b: [1, 2.5, 'x', null, true]}}, at: '2024-01-01T00:00:00Z', email: 'A@x.com', loc: [13.4, 52.5], v: [0.1, 0.2, 0.3, 0.4]}"],
        &["put docs {id: 2, title: 'second row', n: 2, price: 2.5, tags: [], meta: {lang: 'tr'}, email: 'b@x.com', loc: [-73.9, 40.7], v: [0.4, 0.3, 0.2, 0.1]}"],
        &["put docs {id: 3, title: 'third', n: 3, email: 'c@x.com', v: [1, 0, 0, 0]}"],
        &["set docs {n: n + 10, title: 'changed'} where id = 1"],
        &["del docs where id = 2"],
    ],
    &[
        &["create collection s (k text @hash, w sparse<16> @inverted, h vector<3, f16> @hnsw, b bytes, d int, e timestamp @ttl(1h), @sorted(d, e desc), @unique(k, d))"],
        &["put s {k: 'a', w: '{1:0.5,5:1.5}/16', h: [0.5, 0.25, 1], d: 1, e: '2030-01-01T00:00:00Z'}"],
        &["put s {k: 'b', h: [1, 1, 1], d: 2}"],
        &["put s {k: 'c', d: 3}", "set s {d: d * 2} where k = 'a'", "del s where k = 'b'"],
    ],
    &[
        &["create collection u (a int @hash, b text, c [float])"],
        &["put u {a: 1, b: 'x', c: [1.5, 2.5]}"],
        &["put u {a: 2, b: 'y'}"],
        &["alter collection u add field d text"],
        &["alter collection u drop field b"],
        &["create statement mark($n int) public as set u {d: 'marked'} where a = $n"],
        &["put u {a: 3, d: 'z'}"],
        &["compact u"],
        &["put u {a: 4, c: [0.5]}"],
    ],
];

fn image_seeds() -> Vec<Vec<u8>> {
    let mut files = Vec::new();
    for (i, script) in SCRIPTS.iter().enumerate() {
        let path = work().join(format!("seed-{i}.fennec"));
        let _ = std::fs::remove_file(&path);
        let mut db = fennec_core::fs::open(&path).expect("a seed's file");
        for step in script.iter() {
            let stmts: Vec<Statement> = step
                .iter()
                .map(|text| {
                    fennec_ql::parse_one_for(&db, text).unwrap_or_else(|e| panic!("{text}: {e}"))
                })
                .collect();
            match stmts.as_slice() {
                [one] => {
                    db.execute(one).unwrap_or_else(|e| panic!("{step:?}: {e}"));
                }
                many => {
                    let block: Vec<(&Statement, &[Value])> =
                        many.iter().map(|s| (s, &[][..])).collect();
                    db.execute_block(&block)
                        .unwrap_or_else(|(i, e)| panic!("{}: {e}", step[i]));
                }
            }
        }
        files.push(db.snapshot());
        drop(db);
        files.push(std::fs::read(&path).expect("a seed's file"));
        let _ = std::fs::remove_file(&path);
    }
    // An image whose index of its frames is read in two shares on threads
    // by a mapped open (`store::adopt_shares`, past 16 384 documents), its
    // documents as small as they come so it fits the target's inputs.
    let mut db = Database::new();
    db.execute(&fennec_ql::parse_one("create collection t (n int)").expect("a create"))
        .expect("a create");
    let docs: Vec<String> = (0..16_400).map(|i| format!("{{n: {}}}", i % 100)).collect();
    let put = format!("put t [{}]", docs.join(", "));
    db.execute(&fennec_ql::parse_one(&put).expect("a put"))
        .expect("a put");
    files.push(db.snapshot());
    for f in ["language.fennec", "statements.fennec"] {
        if let Ok(b) = std::fs::read(repo().join("crates/fennec-core/tests").join(f)) {
            files.push(b);
        }
    }
    // A finding's input carries the byte that says how it was read.
    let mut seeds = each_way(&files, 2);
    seeds.extend(kept_seeds("image"));
    seeds
}

/// The collections of `db` read whole -- every document decoded, every
/// index an open leaves for the first read built -- and a page of each as
/// a server writes it, JSON from the stored rows.
fn read_all(db: &Database) {
    for (c, f, k) in db.unbuilt_indexes(&[]) {
        let _ = db.warm_index(&c, &f, k);
    }
    for name in db.collection_names() {
        if let Ok(c) = db.collection(&name) {
            for id in c.store.iter_ids().take(10_000) {
                let _ = c.store.read(&c.schema, id);
            }
        }
        let plain =
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
        if let Ok(stmt) = fennec_ql::parse_one(&format!("get {name} limit 100")) {
            if plain {
                let _ = db.query(&stmt, &[]);
                let _ = db.query_json(&stmt, &[], &mut String::new());
            }
        }
    }
}

/// The time every database of the `image` target reads as now, in
/// milliseconds: 2026-01-01T00:00:00Z. A read of a collection whose rows
/// expire (`@ttl`, seed `s`'s `e`) asks the clock for its cutoff
/// (`Database::alive`), and the system's moves between runs and between
/// processes: a row alive in one run and expired in the next reached
/// other code, the corpus a process's own -- what a count of runs must
/// never be (docs/design/conventions.md#fuzzing). Before seed `s`'s
/// `2030-01-01` and after the epoch, so its row is read alive and a
/// mutated time on either side of it is met.
const CLOCK: i64 = 1_767_225_600_000;

fn image(data: &[u8]) {
    let Some((&how, bytes)) = data.split_first() else {
        return;
    };
    let mut file = bytes.to_vec();
    // Summed anew, the open reads what a record holds: as written, it stops
    // at the first record whose sum fails, the way damage is met.
    if how % 2 == 1 {
        fennec_core::engine::resum_all(&mut file);
    }
    let _ = fennec_core::engine::check_records(&file);
    let _ = fennec_core::engine::image_front(&file);
    let mut db = Database::new();
    db.set_clock(Some(CLOCK));
    if db.load(&file).is_ok() {
        read_all(&db);
    }
    // The open a server runs (`fs::open_serving`): mapped, the documents
    // read where they lie in the file -- an image's data record taken from
    // the index it wrote of its frames (`Store::adopt_index`), any other
    // replayed in place (`replay_mapped`) -- and the vectors it left out
    // of the graphs linked after, as a server links them beside its
    // queries.
    let mut served = Database::new();
    served.set_clock(Some(CLOCK));
    served.defer_linking();
    let base: fennec_core::store::Base = std::sync::Arc::new(file.clone());
    if served.load_mapped(base).is_ok() {
        served.link_pending(usize::MAX);
        read_all(&served);
    }
    let magic = fennec_core::engine::MAGIC.len();
    if file.len() > magic && file[..magic] == fennec_core::engine::MAGIC[..] {
        let mut replica = Database::new();
        replica.set_clock(Some(CLOCK));
        if replica.apply(&file[magic..]).is_ok() {
            read_all(&replica);
        }
    }
}

// --------------------------------------------------------------- sqlite

const SQLITE_TOKENS: &[&[u8]] = &[
    b"SQLite format 3\0",
    &[0x0d],
    &[0x05],
    &[0x0a],
    &[0x02],
    &[0x02, 0x00],
    &[0x00, 0x01],
    &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
    b"CREATE TABLE t (",
    b"INTEGER PRIMARY KEY",
    b" COLLATE NOCASE",
    b"\xc2\xa0",
    b"WITHOUT ROWID",
    b" AS (a * 2) VIRTUAL",
    b" GENERATED ALWAYS AS (a) STORED",
    b" DEFAULT ",
    b" PRIMARY KEY DESC",
    b"\"\"",
    b"-- ",
    b"/* ",
    b" */",
    b"x'00ff'",
    b" DEFAULT (CAST(",
    b" AS TEXT))",
    b" DEFAULT (-(-",
    b"0x100000000",
];

/// The tables the target opens: `t` and `u`, and those of the seeds SQLite
/// wrote for `fennec-import`'s tests (`tests/sqlite-files/`), so their
/// schemas are read and not only found.
const SQLITE_TABLES: &[&str] = &[
    "t",
    "u",
    "quotes",
    "comments",
    "empty",
    "my (table",
    "desc_pk",
    "named_pk",
    "Ünits",
];

fn sqlite_seeds() -> Vec<Vec<u8>> {
    kept_seeds("sqlite")
}

fn sqlite(data: &[u8]) {
    use fennec_import::Source;
    let path = work().join("input.sqlite");
    if std::fs::write(&path, data).is_err() {
        return;
    }
    for &table in SQLITE_TABLES {
        if let Ok(mut r) = fennec_import::sqlite::Reader::open_sampled(&path, table, 16) {
            let _ = r.columns();
            let _ = r.left_out();
            for _ in 0..100_000 {
                match r.next_row() {
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        }
        let _ = fennec_import::sqlite::count_rows(&path, table);
    }
}

// ---------------------------------------------------------- certificate

/// fennec-tls's walk, the file itself: fennec-tls is rustls and ring, which
/// the fuzzer, taking nothing from outside the workspace, does not link.
/// The file holds std alone for this (its own words say so).
#[path = "../../fennec-tls/src/end_point.rs"]
mod end_point;

const CERTIFICATE_TOKENS: &[&[u8]] = &[
    &[0x30, 0x82],
    &[0x30, 0x81],
    &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
    &[0x30, 0x80],
    &[0x05, 0x00],
    &[0xa0],
    &[0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01],
    &[0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03],
    &[0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02],
    &[0x06, 0x05, 0x2b, 0x0e, 0x03, 0x02, 0x1a],
    &[0x06, 0x03, 0x2b, 0x65, 0x70],
];

/// A DER element, its length written short or long as its size asks.
fn element(tag: u8, contents: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    match contents.len() {
        n @ 0..=0x7f => out.push(n as u8),
        n @ 0x80..=0xff => out.extend_from_slice(&[0x81, n as u8]),
        n => out.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]),
    }
    out.extend_from_slice(contents);
    out
}

/// The certificates fennec-wire's tests serve and trust
/// (`crates/fennec-wire/tests/certs`), and a certificate's shape -- the
/// parts the walk passes over empty -- for every signature algorithm it
/// tells apart: RSA's with each hash, ECDSA's, RSASSA-PSS's with and
/// without its parameters' hash, and Ed25519's, which has no single hash.
fn certificate_seeds() -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for name in ["ca.pem", "other-ca.pem", "server.pem"] {
        let path = repo().join("crates/fennec-wire/tests/certs").join(name);
        let Ok(pem) = std::fs::read_to_string(path) else {
            continue;
        };
        for block in pem.split("-----BEGIN CERTIFICATE-----").skip(1) {
            let body = block.split("-----END").next().unwrap_or("");
            if let Some(der) = fennec_http::crypto::b64_decode(body.trim()) {
                out.push(der);
            }
        }
    }
    let oid = |bytes: &[u8]| element(0x06, bytes);
    let shaped = |alg: &[u8]| {
        let mut body = element(0x30, &[]);
        body.extend_from_slice(&element(0x30, alg));
        body.extend_from_slice(&element(0x03, &[0]));
        element(0x30, &body)
    };
    const RSA: [u8; 8] = [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01];
    const ECDSA: [u8; 6] = [0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04];
    const NIST: [u8; 8] = [0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02];
    for last in [4, 5, 0x0b, 0x0c, 0x0d, 0x0e] {
        let mut alg = oid(&[&RSA[..], &[last]].concat());
        alg.extend_from_slice(&element(0x05, &[]));
        out.push(shaped(&alg));
    }
    out.push(shaped(&oid(&[&ECDSA[..], &[0x01]].concat())));
    for last in 1..=4 {
        out.push(shaped(&oid(&[&ECDSA[..], &[0x03, last]].concat())));
    }
    let pss = |params: &[u8]| {
        let mut alg = oid(&[&RSA[..], &[0x0a]].concat());
        alg.extend_from_slice(&element(0x30, params));
        shaped(&alg)
    };
    out.push(pss(&[]));
    out.push(pss(&element(
        0xa0,
        &element(0x30, &oid(&[0x2b, 0x0e, 0x03, 0x02, 0x1a])),
    )));
    for last in 1..=4 {
        let hash = oid(&[&NIST[..], &[last]].concat());
        out.push(pss(&element(0xa0, &element(0x30, &hash))));
    }
    out.push(shaped(&oid(&[0x2b, 0x65, 0x70])));
    out
}

fn certificate(data: &[u8]) {
    // Its answer kept, so no optimizer reads the walk as work for nothing.
    let _ = std::hint::black_box(end_point::hash_of(data));
}

// --------------------------------------------------------------- stream

const STREAM_TOKENS: &[&[u8]] = &[
    b"HTTP/1.1 200 OK\r\n",
    b"HTTP/1.1 401 Unauthorized\r\n",
    b"Content-Length: ",
    b"Content-Type: application/x-fennec-replication\r\n",
    b"Transfer-Encoding: chunked\r\n",
    b"0\r\n\r\n",
    b";ext=1",
    b"\r\n",
    b"\r\n\r\n",
    b"H",
    b"I",
    b"W",
    b"K",
    b"E",
    b"N",
    b"L",
    b"G",
    &[0x01],
    &[0, 0, 0, 0, 0, 0, 0, 0],
    &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
    // 1 MiB, the bound of a message but an image or writes; 1 TiB, theirs;
    // 2^61, a count of writes whose times wrap past 2^64 bytes.
    &[0, 0, 0x10, 0, 0, 0, 0, 0],
    &[0, 0, 0, 0, 0, 1, 0, 0],
    &[0, 0, 0, 0, 0, 0, 0, 0x20],
];

/// A message as a stream frames it: its kind, its length, its body.
fn framed(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut m = vec![tag];
    m.extend_from_slice(&(body.len() as u64).to_le_bytes());
    m.extend_from_slice(body);
    m
}

/// A primary's answer and a node's, as their streams write them, and a few
/// a stand-in might send: a refusal, a count of writes past its message, a
/// head with no end. The first byte says which reader reads it -- even a
/// replica's, odd a node's archiver's -- and how many bytes a read takes.
fn stream_seeds() -> Vec<Vec<u8>> {
    let head: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Type: application/x-fennec-replication\r\n\
Cache-Control: no-cache, no-transform\r\nConnection: close\r\n\r\n";
    let mut db = Database::new();
    for q in ["create collection c (x int @hash)", "put c {x: 1}"] {
        db.execute(&fennec_ql::parse_one(q).expect("a statement"))
            .expect("a statement");
    }
    let image = db.snapshot();
    // Records as a feed holds them: an image's, after its magic.
    let records = image[fennec_core::engine::MAGIC.len()..].to_vec();
    let lineage = History {
        lineage: vec![((7 << 32) | 1, 0), ((7 << 32) | 9, 2)],
        following: false,
    }
    .encode();
    let u64s = |v: &[u64]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
    let hello = |image: bool| {
        let mut b = vec![1, image as u8];
        b.extend(u64s(&[2, 2, 1_700_000_000_000]));
        b.extend_from_slice(&lineage);
        b
    };
    let mut writes = u64s(&[3, 2, 1_700_000_000_001, 1_700_000_000_002]);
    writes.extend_from_slice(&records);
    let alive = u64s(&[3, 3, 1_700_000_000_003]);
    let answer = |messages: &[Vec<u8>]| {
        let mut a = head.to_vec();
        for m in messages {
            a.extend_from_slice(m);
        }
        a
    };
    // The same image and writes as a version before checksums wrote them,
    // as a primary sends them to a follower that does not say `sums=1`: a
    // record without a sum passes `check_records` whatever its bytes, so a
    // mutation of one reaches the image's load and its adoption by the
    // copy -- `repoint`'s walk, `rebind` -- where one of a checked image's
    // stops at its sum.
    let plain = fennec_core::engine::plain_image(&image).expect("the image's records");
    let mut plain_writes = u64s(&[3, 2, 1_700_000_000_001, 1_700_000_000_002]);
    plain_writes
        .extend_from_slice(&fennec_core::engine::plain_records(&records).expect("its records"));
    let replica = [
        answer(&[
            framed(b'H', &hello(true)),
            framed(b'I', &image),
            framed(b'W', &writes),
            framed(b'K', &alive),
            framed(b'E', b"the database is closing"),
        ]),
        answer(&[
            framed(b'H', &hello(true)),
            framed(b'I', &plain),
            framed(b'W', &plain_writes),
            framed(b'K', &alive),
        ]),
        answer(&[framed(b'H', &hello(false)), framed(b'W', &writes)]),
        b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 36\r\n\r\ninvalid or missing replication token"
            .to_vec(),
        answer(&[
            framed(b'H', &hello(false)),
            framed(b'W', &[u64s(&[3, 1 << 61]), vec![0; 16]].concat()),
        ]),
        // Writes of a terabyte announced, a few bytes of them sent.
        [
            answer(&[framed(b'H', &hello(false))]),
            vec![b'W'],
            u64s(&[1 << 40]),
            vec![0; 64],
        ]
        .concat(),
        b"HTTP/1.1 200 OK\r\nX-Endless: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_vec(),
    ];
    let named = |body: &[u8]| [&[4u8][..], b"acme", body].concat();
    let node = [answer(&[
        framed(b'N', &[1]),
        framed(b'H', &named(&hello(true))),
        framed(b'I', &named(&image)),
        framed(b'W', &named(&writes)),
        framed(b'L', &named(&lineage)),
        framed(b'G', &named(&u64s(&[1_700_000_000_004]))),
        framed(b'K', &u64s(&[1_700_000_000_005])),
        framed(b'E', b"the node is shutting down"),
    ])];
    // As a proxy that puts a body of no length into chunks hands them on.
    let in_chunks = |answer: &[u8], size: usize| {
        let mut a = head[..head.len() - 2].to_vec();
        a.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
        for c in answer[head.len()..].chunks(size) {
            a.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
            a.extend_from_slice(c);
            a.extend_from_slice(b"\r\n");
        }
        a.extend_from_slice(b"0\r\n\r\n");
        a
    };
    let proxied = [in_chunks(&replica[0], 7), in_chunks(&replica[2], 4096)];
    let node_proxied = [in_chunks(&node[0], 100)];
    let mut s = Vec::new();
    for (inputs, first) in [
        (&replica[..], 0u8),
        (&proxied[..], 0),
        (&node[..], 1),
        (&node_proxied[..], 1),
    ] {
        for i in inputs {
            for way in [first, first + 2, first + 6] {
                s.push([&[way][..], i].concat());
            }
        }
    }
    s
}

/// The bytes after the first read as a stand-in's answer: by a replica's
/// reader or a node archiver's (the first byte's lowest bit), whole or a
/// few bytes a read (the rest of it), as a slow peer's socket hands them.
fn stream(data: &[u8]) {
    let Some((&how, bytes)) = data.split_first() else {
        return;
    };
    let node = how & 1 == 1;
    match (how >> 1) % 4 {
        0 => answer(&mut std::io::BufReader::new(bytes), node),
        n => {
            let step = 1 + (how as usize >> 3) % 7 * n as usize;
            let mut r = std::io::BufReader::with_capacity(step, Trickle { bytes, step });
            answer(&mut r, node)
        }
    }
}

fn answer<R: BufRead>(r: &mut R, node: bool) {
    if node {
        let _ = fennec_archive::node_archive::read_answer(r);
        return;
    }
    // A copy as a server's is: mapped, its file a sink's that hands the
    // rewritten bytes back as the mapping -- so an image the follower's
    // path accepts is adopted as a replica adopts one, its stores pointed
    // at the bytes (`repoint`'s walk) and its statements bound (`rebind`).
    let mut copy = Database::with_sink(Box::new(Remapped(None)));
    copy.set_clock(Some(CLOCK));
    let empty: fennec_core::store::Base = std::sync::Arc::new(Database::new().snapshot());
    if copy.load_mapped(empty).is_err() {
        return;
    }
    let (_, _) = fennec_http::replication::read_answer(r, Some(&mut copy));
    read_all(&copy);
}

/// A file's sink in memory: a rewrite's bytes kept, and handed back as the
/// file mapped, as a file's sink hands back its mapping after one.
struct Remapped(Option<fennec_core::store::Base>);

impl fennec_core::engine::Sink for Remapped {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }

    fn rewrite(&mut self, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0 = Some(std::sync::Arc::new(bytes.to_vec()));
        Ok(())
    }

    fn remapped(&mut self) -> Option<fennec_core::store::Base> {
        self.0.take()
    }
}

// ----------------------------------------------------------------- tail

/// Files with records after an image, as a primary's file holds them once
/// it checkpointed or compacted and wrote on: statements' writes, a block
/// across collections, a block that spilled and landed naming its spills,
/// a schema change, a delete. And the `image` target's files, whose
/// records follow no image: the walk counts them all.
fn tail_seeds() -> Vec<Vec<u8>> {
    let run = |db: &mut Database, sql: &str| {
        db.execute(&fennec_ql::parse_one(sql).expect("a statement"))
            .expect("a statement");
    };
    let block = |db: &mut Database, sqls: &[&str]| {
        let s: Vec<Statement> = sqls
            .iter()
            .map(|q| fennec_ql::parse_one(q).expect("a statement"))
            .collect();
        let b: Vec<(&Statement, &[Value])> = s.iter().map(|s| (s, &[][..])).collect();
        db.execute_block(&b).map_err(|(_, e)| e).expect("a block");
    };
    let long = |from: usize, n: usize, len: usize| -> String {
        let docs: Vec<String> = (from..from + n)
            .map(|i| format!("{{title: \"{}\", n: {i}}}", "x".repeat(len)))
            .collect();
        format!("put notes [{}]", docs.join(", "))
    };
    let mut files = Vec::new();
    for (i, spill) in [None, Some(1024u64)].into_iter().enumerate() {
        let path = work().join(format!("tail-{i}.fennec"));
        let _ = std::fs::remove_file(&path);
        let mut db = fennec_core::fs::open(&path).expect("a seed's file");
        run(
            &mut db,
            "create collection notes (title text, n int @sorted)",
        );
        run(&mut db, "create collection tags (t text @hash)");
        run(&mut db, &long(0, 3, 8));
        db.checkpoint().expect("a checkpoint");
        run(&mut db, "put notes {title: \"one\", n: 100}");
        block(&mut db, &[&long(10, 2, 16), "put tags {t: \"a\"}"]);
        if let Some(at) = spill {
            db.set_spill(at);
        }
        block(&mut db, &[&long(20, 2, 900), &long(30, 2, 900)]);
        run(&mut db, "alter collection tags add field u int");
        run(&mut db, "del notes where n = 100");
        db.sync().expect("a sync");
        drop(db);
        files.push(std::fs::read(&path).expect("a seed's file"));
        let _ = std::fs::remove_file(&path);
    }
    let mut seeds = each_way(&files, 8);
    seeds.extend(kept_seeds("image").into_iter().take(8));
    seeds.extend(kept_seeds("tail"));
    seeds
}

/// The first byte says how the file is read: summed anew or as it came
/// (its low bit), which writes are asked for, and how many bytes a read
/// of records takes at once.
fn tail(data: &[u8]) {
    let Some((&how, bytes)) = data.split_first() else {
        return;
    };
    let mut file = bytes.to_vec();
    if how & 1 == 1 {
        fennec_core::engine::resum_all(&mut file);
    }
    // The image's last write, where its counter header names one.
    let image = match file.get(8..25) {
        Some(h) if h[0] == 6 => u64::from_le_bytes(h[1..9].try_into().unwrap()),
        _ => 0,
    };
    let max = [0, 64, 4096, usize::MAX][usize::from(how >> 1 & 3)];
    let step = u64::from(how >> 3) + 1;
    for next in [
        image.saturating_add(1),
        image.saturating_add(step),
        image.saturating_add(step * 7),
        1,
        u64::MAX,
    ] {
        let Ok(Some(at)) = fennec_core::engine::tail_find(&file, next) else {
            continue;
        };
        let (mut place, mut out, mut lasts) = (at, Vec::new(), Vec::new());
        let read = fennec_core::engine::tail_read(
            &file,
            &mut place,
            u64::MAX,
            max,
            &mut |last| (last ^ u64::from(how)) % 13 != 0,
            &mut out,
            &mut lasts,
        );
        if read.is_err() {
            continue;
        }
        // The walk from a place it reached is the walk from the image's
        // end, from there on: what a page of `/_changes` goes on from.
        let on = place.seq.saturating_add(step);
        assert_eq!(
            fennec_core::engine::tail_find_from(&file, Some(at), on).ok(),
            fennec_core::engine::tail_find(&file, on).ok(),
            "from {at:?} to {on}"
        );
    }
}

// ---------------------------------------------------------------- times

const TIMES_TOKENS: &[&[u8]] = &[
    b"FENECTIM",
    &[1, 0, 0, 0],
    &[0, 0, 0, 0, 0, 0, 0, 0],
    &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
    &[1, 0, 0, 0, 0, 0, 0, 0],
    &[8, 0, 0, 0, 0, 0, 0, 0],
    &[0, 4, 0, 0, 0, 0, 0, 0],
];

/// A times file and the database file it was written beside, each the
/// way a primary leaves them: entries of a run of milliseconds, a gap,
/// writes noted ahead of their bytes, a ring wrapped past its slots, and
/// an open cutting what a crash lost. Each seed is `[how][since u64][the
/// database's length u16][the database][the times]`, the database's bytes
/// what the entries are held to.
#[cfg(all(unix, target_pointer_width = "64"))]
fn times_seeds() -> Vec<Vec<u8>> {
    use fennec_core::times::{tail_after, Mark, Writer};
    let noted = |w: &mut Writer, first: u64, last: u64, ms: u64, mark: Mark| {
        w.note(first, last, ms, mark);
        if let Some(q) = w.writes() {
            q.write().expect("a note written");
        }
    };
    let db = work().join("times.fennec");
    let mut seeds = Vec::new();
    let mut seed = |since: u64| {
        let d = std::fs::read(&db).expect("a seed's database");
        let mut t = std::fs::read(fennec_core::times::path_for(&db)).expect("a seed's times");
        // The same in every process: the generation and the file's inode
        // a process's own otherwise.
        fennec_core::times::renamed(&mut t, 0x5eed, 1, 2);
        for how in 0..2u8 {
            let mut s = vec![how];
            s.extend_from_slice(&since.to_le_bytes());
            s.extend_from_slice(&(d.len() as u16).to_le_bytes());
            s.extend_from_slice(&d);
            s.extend_from_slice(&t);
            seeds.push(s);
        }
    };
    // Writes appended as 16 bytes each, and where the file then stands.
    let append = |from: u64, to: u64| -> Mark {
        let mut bytes = std::fs::read(&db).unwrap_or_else(|_| b"FENECDB\x01".to_vec());
        for w in from..=to {
            bytes.extend_from_slice(&w.to_le_bytes());
            bytes.extend_from_slice(&(w * 31).to_le_bytes());
        }
        std::fs::write(&db, &bytes).expect("a seed's database");
        Mark {
            end: bytes.len() as u64,
            tail: tail_after(0, &bytes),
        }
    };
    let _ = std::fs::remove_file(&db);
    let _ = std::fs::remove_file(fennec_core::times::path_for(&db));
    append(1, 2);
    let mut w = Writer::open(&db, 2, 8).expect("a seed's times");
    noted(&mut w, 3, 4, 100, append(3, 4));
    noted(&mut w, 5, 5, 100, append(5, 5));
    noted(&mut w, 6, 9, 120, append(6, 9));
    w.gap(10, append(10, 10));
    noted(&mut w, 11, 11, 130, append(11, 11));
    let ahead = Mark {
        end: append(12, 12).end + 16,
        tail: 7,
    };
    noted(&mut w, 12, 13, 140, ahead);
    seed(2);
    seed(6);
    for n in 14..30 {
        noted(&mut w, n, n, 140 + n, append(n, n));
    }
    drop(w);
    seed(20);
    // Cut back by a crash past what an entry noted: the next open cuts it.
    let mut bytes = std::fs::read(&db).expect("a seed's database");
    bytes.truncate(bytes.len() - 3 * 16);
    std::fs::write(&db, &bytes).expect("a seed's database");
    drop(Writer::open(&db, 26, 8).expect("a seed's times"));
    seed(22);
    let _ = std::fs::remove_file(fennec_core::times::path_for(&db));
    let _ = std::fs::remove_file(&db);
    seeds.extend(kept_seeds("times"));
    seeds
}

#[cfg(not(all(unix, target_pointer_width = "64")))]
fn times_seeds() -> Vec<Vec<u8>> {
    vec![vec![0]]
}

/// The times read as a primary reads them beside its file, every write
/// after `since` asked for, and settled as an open to write settles them
/// beside a file whose last write is `since`: with the head's CRC and the
/// entries' checks made anew where the first byte's low bit says, so that
/// what lies past them is reached.
#[cfg(all(unix, target_pointer_width = "64"))]
fn times(data: &[u8]) {
    let Some((&how, rest)) = data.split_first() else {
        return;
    };
    let (Some(since), Some(len)) = (rest.get(..8), rest.get(8..10)) else {
        return;
    };
    let since = u64::from_le_bytes(since.try_into().unwrap());
    let len = usize::from(u16::from_le_bytes(len.try_into().unwrap()));
    let rest = &rest[10..];
    let (db, times) = rest.split_at(len.min(rest.len()));
    let mut times = times.to_vec();
    if how & 1 == 1 {
        fennec_core::times::resum(&mut times);
    }
    let _ = std::hint::black_box(fennec_core::times::read_bytes(&times, db, since));
    let _ = std::hint::black_box(fennec_core::times::settled(&times, db, since));
}

#[cfg(not(all(unix, target_pointer_width = "64")))]
fn times(_: &[u8]) {}

// ------------------------------------------------------------------- tz

const TZ_TOKENS: &[&[u8]] = &[
    b"FNTZ",
    b"Europe/Berlin",
    b"Australia/Sydney",
    b"Africa/Cairo",
    b"Asia/Tokyo",
    b"Pacific/Chatham",
    &[0xff],
    &[0xff, 0xff],
    &[0xfe, 0xff, 0xff, 0xff],
    &[0xff, 0xff, 0xff, 0x7f],
    &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
    &[0, 0, 0, 0, 0, 0, 0, 0x80],
    // A varint of 2^63 - 1 seconds, and one past the 63 bits it may hold.
    &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
    &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01],
];

/// The zones the seeds name: a northern rule and a southern one, a rule
/// taking over years after its transitions, transitions alone and none at
/// all, and offsets of quarter and half hours.
const TZ_NAMES: [&str; 8] = [
    "Europe/Berlin",
    "Australia/Sydney",
    "Africa/Cairo",
    "Asia/Tokyo",
    "America/Sao_Paulo",
    "Africa/Casablanca",
    "Pacific/Chatham",
    "America/St_Johns",
];

/// A `tz` input: `[the name's length][the name][three times, i64 LE][the
/// table]`.
fn tz_input(name: &str, times: [i64; 3], table: &[u8]) -> Vec<u8> {
    let mut s = vec![name.len() as u8];
    s.extend_from_slice(name.as_bytes());
    for t in times {
        s.extend_from_slice(&t.to_le_bytes());
    }
    s.extend_from_slice(table);
    s
}

/// The parts of a table, where `tools/tz/gen.py` lays them out: the
/// header's length, the offsets', the rules' and the index's places, and
/// the names'.
struct TzParts {
    head: usize,
    rules: usize,
    index: usize,
    names: usize,
}

fn tz_parts(b: &[u8]) -> TzParts {
    let head = 5 + b[4] as usize;
    let rules = head + 21 + 2 * b[head + 20] as usize + 1;
    let index = rules + 16 * b[rules - 1] as usize + 2;
    let names = u32::from_le_bytes(b[head + 16..head + 20].try_into().unwrap()) as usize;
    TzParts {
        head,
        rules,
        index,
        names,
    }
}

/// The bytes of the zone at `at` in a table: its first offset, its rule,
/// the rule's start where it has one, and its transitions.
fn tz_zone(b: &[u8], at: usize) -> &[u8] {
    let skip = |p: &mut usize| {
        let mut v = 0u64;
        for shift in (0..63).step_by(7) {
            let x = b[*p];
            *p += 1;
            v |= u64::from(x & 0x7f) << shift;
            if x & 0x80 == 0 {
                break;
            }
        }
        v
    };
    let mut p = at + 2;
    if b[at + 1] != 255 {
        skip(&mut p);
    }
    for _ in 0..skip(&mut p) {
        skip(&mut p);
        p += 1;
    }
    &b[at..p]
}

/// A table of the zone `name` alone, its offsets and rules the whole
/// table's: an input every byte of which a run reads, where in the whole
/// table a mutation mostly lands in zones it does not ask. The zone's own
/// bytes are `zone`'s answer to them.
fn tz_one(table: &[u8], name: &str, zone: impl Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let parts = tz_parts(table);
    let mut p = parts.names + 2;
    let entry = loop {
        let len = table[p] as usize;
        if table[p + 1..p + 1 + len].eq_ignore_ascii_case(name.as_bytes()) {
            break u16::from_le_bytes([table[p + 1 + len], table[p + 2 + len]]) as usize;
        }
        p += len + 3;
    };
    let at = parts.index + 4 * entry;
    let at = u32::from_le_bytes(table[at..at + 4].try_into().unwrap()) as usize;
    let mut b = table[..parts.index - 2].to_vec();
    b.extend_from_slice(&1u16.to_le_bytes());
    let zone_at = b.len() + 4;
    b.extend_from_slice(&(zone_at as u32).to_le_bytes());
    b.extend_from_slice(&zone(tz_zone(table, at)));
    let names = b.len();
    b.extend_from_slice(&1u16.to_le_bytes());
    b.push(name.len() as u8);
    b.extend_from_slice(name.as_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    b[parts.head + 16..parts.head + 20].copy_from_slice(&(names as u32).to_le_bytes());
    b
}

/// The table the build carries (`tz/zones.bin`, which the browser module
/// is handed as it is): whole, under each of [`TZ_NAMES`], and as a table
/// of each zone alone, each at times around 2026's changes, about 1970 and
/// 2000, and near the ends of time; and Berlin's table of one cut inside
/// each part and altered where a count, a place, a rule or a time is read.
fn tz_seeds() -> Vec<Vec<u8>> {
    let table = std::fs::read(repo().join("crates/fennec-core/src/tz/zones.bin"))
        .expect("the zone table, crates/fennec-core/src/tz/zones.bin");
    const DAY: i64 = 86_400_000;
    // Berlin's March and October changes of 2026, Sydney's April one, and
    // 2000's first instant; 1970 and an instant before it, and Sydney's
    // October change; a day from each end of time, and 285 000 years on.
    let times: [[i64; 3]; 3] = [
        [1_774_746_000_000, 1_792_890_000_000, 946_684_800_000],
        [0, -1, 1_791_043_200_000],
        [i64::MAX - DAY, i64::MIN + DAY, 9_000_000_000_000_000],
    ];
    let mut seeds = Vec::new();
    for name in TZ_NAMES {
        seeds.push(tz_input(name, times[0], &table));
    }
    for name in TZ_NAMES {
        let one = tz_one(&table, name, <[u8]>::to_vec);
        for t in times {
            seeds.push(tz_input(name, t, &one));
        }
    }
    let berlin = "Europe/Berlin";
    let one = tz_one(&table, berlin, <[u8]>::to_vec);
    let parts = tz_parts(&one);
    // Cut inside each part: the header, the offsets, the rules, the index,
    // the zone, the names.
    for at in [
        3,
        parts.head + 12,
        parts.head + 24,
        parts.rules + 9,
        parts.index + 2,
        parts.index + 7,
        parts.names - 2,
        parts.names + 6,
        one.len() - 1,
    ] {
        seeds.push(tz_input(berlin, times[0], &one[..at]));
    }
    // Berlin's rule, the 17th, and where its start and end are read.
    let rule = parts.rules + 16 * 16;
    let altered = |at: usize, bytes: &[u8]| {
        let mut b = one.clone();
        b[at..at + bytes.len()].copy_from_slice(bytes);
        b
    };
    for b in [
        // The names past the table, and two short of `u32::MAX`, which
        // wrapped on wasm32 before the count's read refused it.
        altered(parts.head + 16, &(one.len() as u32).to_le_bytes()),
        altered(parts.head + 16, &(u32::MAX - 1).to_le_bytes()),
        // Counts of offsets, rules and zones past what the table holds.
        altered(parts.head + 20, &[255]),
        altered(parts.rules - 1, &[255]),
        altered(parts.index - 2, &[0xff, 0xff]),
        // The zone's place past the table, and its name's entry.
        altered(parts.index, &u32::MAX.to_le_bytes()),
        altered(one.len() - 2, &[0xff, 0xff]),
        // A rule's month of 0 and past December, a week of 0 and past the
        // fifth, a weekday past Saturday, and its time at an `i32`'s ends.
        altered(rule + 2, &[0]),
        altered(rule + 2, &[13]),
        altered(rule + 9, &[255]),
        altered(rule + 3, &[0]),
        altered(rule + 10, &[255]),
        altered(rule + 4, &[255]),
        altered(rule + 5, &i32::MAX.to_le_bytes()),
        altered(rule + 12, &i32::MIN.to_le_bytes()),
        // The first instant answered and the times kept from, at the ends
        // of an `i64`; the first instant at `i64::MIN` takes a time at that
        // end past `bucket`'s guard and into its sums.
        altered(parts.head, &i64::MAX.to_le_bytes()),
        altered(parts.head, &i64::MIN.to_le_bytes()),
        altered(parts.head + 8, &(i64::MAX - 1_000).to_le_bytes()),
        altered(parts.head + 8, &i64::MIN.to_le_bytes()),
    ] {
        seeds.push(tz_input(berlin, times[0], &b));
        seeds.push(tz_input(berlin, times[2], &b));
    }
    // Berlin's zone with its rule's start 2^62 seconds on, and with a
    // transition 2^63 - 1 seconds after the time kept.
    for zone in [
        [&[17u8, 16][..], &[0x80; 8], &[0x40, 0]].concat(),
        [&[17u8, 255, 1][..], &[0xff; 8], &[0x7f, 18]].concat(),
    ] {
        let b = tz_one(&table, berlin, |_| zone.clone());
        seeds.push(tz_input(berlin, times[0], &b));
        seeds.push(tz_input(berlin, times[2], &b));
    }
    seeds.extend(kept_seeds("tz"));
    seeds
}

/// A zone of the table found by its name and asked what `bucket` asks
/// ([`fennec_core::tz::asked`]), at the input's three times and both ends
/// of an `i64`.
fn tz(data: &[u8]) {
    let Some((&len, rest)) = data.split_first() else {
        return;
    };
    let Some((name, rest)) = rest.split_at_checked(usize::from(len)) else {
        return;
    };
    let Some((times, table)) = rest.split_at_checked(24) else {
        return;
    };
    let Ok(name) = std::str::from_utf8(name) else {
        return;
    };
    let times: Vec<i64> = (times.as_chunks::<8>().0.iter())
        .map(|t| i64::from_le_bytes(*t))
        .collect();
    let _ = std::hint::black_box(fennec_core::tz::asked(table, name, &times));
}

// -------------------------------------------------------------- collate

const COLLATE_TOKENS: &[&[u8]] = &[
    b"FNCL",
    b"FNTL",
    // The tables' stamp.
    &[0x4d, 0x8c, 0x70, 0x59],
    // Differences, zigzag-folded: `u32::MAX` up and down, past it, and
    // `i64::MAX` and `i64::MIN`, the ends of a word's sum.
    &[0xfe, 0xff, 0xff, 0xff, 0x1f],
    &[0xfd, 0xff, 0xff, 0xff, 0x1f],
    &[0x80, 0x80, 0x80, 0x80, 0x20],
    &[0xfe, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01],
    &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01],
    // A tenth byte past the 64th bit.
    &[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x02],
    // An entry that expands, and one of a whole range (`UNIFORM`).
    &[0xff, 0xff, 0xff, 0xff, 0x0b],
    &[0x80, 0x80, 0x80, 0x80, 0x10],
    // Characters a contraction goes on with: a breve, a cedilla, a middle
    // dot, and a Thai vowel written before its consonant.
    "\u{306}".as_bytes(),
    "\u{327}".as_bytes(),
    "\u{b7}".as_bytes(),
    "\u{e40}".as_bytes(),
];

/// A text of each chunk's script, by the chunk's number in
/// `collate::CHUNKS`: letters, marks a contraction takes, and what expands.
const COLLATE_TEXTS: [&str; 12] = [
    "Ça été Straße ǅ ﬁ Æsir l·l ŉ",
    "Ἀθῆναι ΐ ϊ ϗ",
    "йо́жик и\u{306} Ѷ ӂ",
    "العربية آ ا\u{653} עברית",
    "हिन्दी क\u{93c} ক\u{9c7}\u{9be} ଓ",
    "เก ໄປ ไทย ក\u{17c1}\u{17b8}",
    "각 かな カナ ㈠",
    "漢字 中文 丨",
    "𠀀𠀁𪜀",
    "→∑★⌘ 𝄞 😀",
    "ᎠᏍ ሀ ꓐ",
    "𓀀𐌰𐐀",
];

/// A `collate` input: `[the text's length][the text][the chunk]`.
fn collate_input(text: &str, chunk: &[u8]) -> Vec<u8> {
    let mut s = vec![text.len() as u8];
    s.extend_from_slice(text.as_bytes());
    s.extend_from_slice(chunk);
    s
}

/// Where a LEB128 number at `at` ends.
fn collate_varint_end(b: &[u8], mut at: usize) -> usize {
    while b[at] >= 0x80 {
        at += 1;
    }
    at + 1
}

/// The places of a chunk's numbers, where `tools/collate/gen.py` lays them
/// out after its 12 bytes of head: for each of its four sections -- the
/// ranges, the entries, the elements of those that expand, the
/// contractions -- its count's place, then its words'.
fn collate_numbers(b: &[u8]) -> Vec<Vec<usize>> {
    let mut at = 12;
    let mut sections = Vec::new();
    for stride in [3, 1, 1, 4] {
        let mut places = vec![at];
        let mut n = 0u64;
        for (k, &x) in b[at..collate_varint_end(b, at)].iter().enumerate() {
            n |= u64::from(x & 0x7f) << (7 * k);
        }
        at = collate_varint_end(b, at);
        for _ in 0..(n >> 1) * stride {
            places.push(at);
            at = collate_varint_end(b, at);
        }
        sections.push(places);
    }
    sections
}

/// The chunks the build carries, each whole with a text of its script --
/// and `tr`'s tailoring as a chunk, its contractions a cedilla's -- and
/// Cyrillic's, which holds every section, cut inside each and altered
/// where a count, a word or a number is read: past what is left, past a
/// `u32` and below 0, a difference past an `i64` (a test build's panic
/// until its sum was checked), a tenth byte past the 64th bit, an entry
/// that expands past the table and a range of one entry.
fn collate_seeds() -> Vec<Vec<u8>> {
    let dir = repo().join("crates/fennec-core/src/collate");
    let chunk = |name: &str| {
        std::fs::read(dir.join(format!("{name}.bin")))
            .unwrap_or_else(|e| panic!("the collation chunk {name}.bin: {e}"))
    };
    let mut seeds = Vec::new();
    for (n, name) in fennec_core::collate::CHUNKS.iter().enumerate() {
        seeds.push(collate_input(COLLATE_TEXTS[n], &chunk(name)));
    }
    let mut tr = chunk("tr");
    tr[..4].copy_from_slice(b"FNCL");
    seeds.push(collate_input("çÇğıİöşü c\u{327} Ğ", &tr));
    let cyrillic = chunk("cyrillic");
    let text = COLLATE_TEXTS[2];
    let places = collate_numbers(&cyrillic);
    // Cut inside the head, each section's count and words, and a byte
    // short; and a byte past the end.
    let cuts = [
        7,
        12,
        places[0][4] + 1,
        places[1][0] + 1,
        places[1][9],
        places[2][3],
        places[3][2],
        cyrillic.len() - 1,
    ];
    for at in cuts {
        seeds.push(collate_input(text, &cyrillic[..at]));
    }
    seeds.push(collate_input(text, &[&cyrillic[..], &[0]].concat()));
    // The number at `at` made `with`.
    let altered = |at: usize, with: &[u8]| {
        let end = collate_varint_end(&cyrillic, at);
        [&cyrillic[..at], with, &cyrillic[end..]].concat()
    };
    let folded = |v: i64| {
        let mut b = Vec::new();
        fennec_core::codec::put_uvarint(&mut b, ((v << 1) ^ (v >> 63)) as u64);
        b
    };
    let mut head = |at: usize, with: &[u8]| {
        let mut b = cyrillic.clone();
        b[at..at + with.len()].copy_from_slice(with);
        seeds.push(collate_input(text, &b));
    };
    // A tailoring's magic, another version's stamp, a number past the
    // chunks.
    head(0, b"FNTL");
    head(8, &[0x4e]);
    head(4, &u32::MAX.to_le_bytes());
    let (ranges, entries, more, contractions) = (&places[0], &places[1], &places[2], &places[3]);
    for (at, with) in [
        // Counts past what is left, past a `u32` and below 0, and the last
        // section's past its words.
        (ranges[0], folded(1_000_000)),
        (ranges[0], folded(i64::from(u32::MAX) + 1)),
        (ranges[0], folded(-1)),
        (contractions[0], folded(3)),
        // The second range's first word, a difference from the first's:
        // past an `i64`, its other end, past a `u32` and below 0.
        (ranges[4], folded(i64::MAX)),
        (ranges[4], folded(i64::MIN)),
        (ranges[4], folded(1 << 32)),
        (ranges[4], folded(-(1 << 33))),
        // A tenth byte past the 64th bit.
        (ranges[4], [&[0x80; 9][..], &[0x02]].concat()),
        // The first range's entries past the table's, and one entry for
        // all of it (`UNIFORM`).
        (ranges[3], folded(0x7fff_ffff)),
        (ranges[3], folded(0x8000_0005)),
        // An entry expanding to 63 elements past the table's, and to 63
        // from the first.
        (entries[1], folded(0xbfff_ffff)),
        (entries[1], folded(0xbf00_0000)),
        // An element that expands, and a contraction whose entry does.
        (more[1], folded(0xbfff_ffff)),
        (contractions[4], folded(0xbf00_0000)),
    ] {
        seeds.push(collate_input(text, &altered(at, &with)));
    }
    seeds.extend(kept_seeds("collate"));
    seeds
}

/// A chunk read as the browser module reads one a page hands it, and asked
/// what a comparison asks of it ([`fennec_core::collate::asked`]) for the
/// input's text.
fn collate(data: &[u8]) {
    let Some((&len, rest)) = data.split_first() else {
        return;
    };
    let Some((text, chunk)) = rest.split_at_checked(usize::from(len)) else {
        return;
    };
    let Ok(text) = std::str::from_utf8(text) else {
        return;
    };
    let _ = std::hint::black_box(fennec_core::collate::asked(chunk, text));
}

// --------------------------------------------------------------- bucket

const BUCKET_ANSWER_TOKENS: &[&[u8]] = &[
    b"HTTP/1.1 200 OK\r\n",
    b"HTTP/1.1 206 Partial Content\r\n",
    b"HTTP/1.1 503 Slow Down\r\n",
    b"HTTP/1.0 ",
    b"Content-Length: ",
    b"Transfer-Encoding: chunked\r\n",
    b"Connection: close\r\n",
    b"Content-Range: bytes ",
    b"ETag: \"",
    b"x-amz-meta-fennec-sum: ",
    b"x-amz-meta-fennec-upload: ",
    b"x-amz-bucket-region: ",
    b"Retry-After: ",
    b"Retry-After: Sun, 06 Nov 1994 08:50:07 GMT\r\n",
    b"Content-Range: bytes */",
    b"Date: Sun, 06 Nov 1994 08:49:37 GMT\r\n",
    b"\r\n",
    b"0\r\n\r\n",
    b";ext=1",
    b"FFFFFFFFFFFFFFFF",
    b"18446744073709551616",
];

/// Answers a store gives, each as the client reads it on a connection
/// kept alive -- a PUT's, a GET's whole and ranged, a HEAD's, a listing's
/// in chunks, a throttled one, a redirect, an error -- and answers past
/// the bounds: a head of too many fields, a length past `u64`, a chunk of
/// no end.
fn bucket_answer_seeds() -> Vec<Vec<u8>> {
    let date = "Date: Sun, 13 Dec 2026 10:00:00 GMT\r\n";
    let answers = [
        format!("HTTP/1.1 200 OK\r\n{date}ETag: \"0f\"\r\nContent-Length: 0\r\n\r\n"),
        format!("HTTP/1.1 200 OK\r\n{date}Content-Length: 5\r\nETag: \"ab\"\r\n\r\nhello"),
        format!("HTTP/1.1 206 Partial Content\r\n{date}Content-Range: bytes 2-4/10\r\nContent-Length: 3\r\n\r\nllo"),
        format!("HTTP/1.1 200 OK\r\n{date}x-amz-meta-fennec-sum: {}\r\nContent-Length: 0\r\n\r\n", "e3".repeat(32)),
        format!(
            "HTTP/1.1 200 OK\r\n{date}Transfer-Encoding: chunked\r\n\r\n10\r\n<ListBucketResult\r\n3;x=y\r\n/>\n\r\n0\r\nTrailer: t\r\n\r\n"
        ),
        format!("HTTP/1.1 503 Slow Down\r\n{date}Retry-After: 2\r\nContent-Length: 46\r\n\r\n<Error><Code>SlowDown</Code></Error>          "),
        "HTTP/1.1 301 Moved Permanently\r\nx-amz-bucket-region: eu-west-1\r\nContent-Length: 0\r\n\r\n"
            .to_string(),
        format!("HTTP/1.0 403 Forbidden\r\nConnection: close\r\n{date}Content-Length: 4\r\n\r\nnope"),
        "HTTP/1.1 200 OK\r\nContent-Length: 18446744073709551616\r\n\r\n".to_string(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nFFFFFFFFFFFFFFFF\r\n".to_string(),
        format!("HTTP/1.1 200 OK\r\n{}\r\n", "a: b\r\n".repeat(101)),
        // What fennec-http's reader refuses as its server's does: chunks
        // named twice, a field's name no token, a close undone by a later
        // keep-alive (read as close), chunks in HTTP/1.0.
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
            .to_string(),
        "HTTP/1.1 200 OK\r\nContent-Length : 1\r\nTransfer-Encoding : chunked\r\n\r\nx".to_string(),
        "HTTP/1.1 200 OK\r\nConnection: close\r\nConnection: keep-alive\r\nContent-Length: 0\r\n\r\n"
            .to_string(),
        "HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n0\r\n\r\n"
            .to_string(),
        "HTTP/1.0 503 Slow Down\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n".to_string(),
        // Chunks framed as the server's reader takes them, and not: a
        // size's forms, a bare LF or CR, trailers that are no fields, and
        // extensions past their budget.
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5 \t;a=b\r\nhello\r\n0\r\nT: t\r\n\r\n"
            .to_string(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n 5\r\nhello\r\n5x\r\nhello\r\n5;\x01\r\nhello\r\n0\r\n\r\n"
            .to_string(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\nhello\n0\n\n".to_string(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\r\nhello\r\n0\r\n\r\n".to_string(),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n0\r\n folded\r\nno colon\r\nT : t\r\n\r\n"
            .to_string(),
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{}0\r\n\r\n",
            format!("1;{}\r\na\r\n", "e".repeat(99)).repeat(170)
        ),
        format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n0\r\n{}\r\n",
            "t: v\r\n".repeat(101)
        ),
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\na\r\n0\r\n".to_string(),
        // A store's fields: Retry-After as a date its Date is taken from,
        // a 416 naming the object's length.
        format!("HTTP/1.1 503 Slow Down\r\nRetry-After: Sun, 13 Dec 2026 10:00:30 GMT\r\n{date}Content-Length: 0\r\n\r\n"),
        format!("HTTP/1.1 416 Requested Range Not Satisfiable\r\n{date}Content-Range: bytes */10\r\nContent-Length: 0\r\n\r\n"),
    ];
    let mut kept = Vec::new();
    for a in &answers {
        // Each alone and after the first, as a connection kept alive reads
        // them.
        kept.push(a.clone().into_bytes());
        kept.push(format!("{}{a}", answers[1]).into_bytes());
    }
    let mut s = Vec::new();
    for how in [0u8, 9, 18, 27, 36, 1, 3, 5] {
        for k in &kept {
            s.push([&[how][..], k].concat());
        }
    }
    s.extend(kept_seeds("bucket_answer"));
    s
}

/// The bytes after the first read as a store's answers, one after another
/// on a connection kept alive: as a HEAD's or a body's (the first byte's
/// lowest bit), each body held to a most the first byte picks, read whole
/// or a few bytes at a time. What the client takes holds what it read.
fn bucket_answer(data: &[u8]) {
    use fennec_bucket::answer::{framing, read_body, read_head};
    let Some((&how, bytes)) = data.split_first() else {
        return;
    };
    let bodiless = how & 1 == 1;
    let most = [0u64, 16, 4096, 1 << 20, u64::MAX][usize::from(how >> 1) % 5];
    let step = 1 + usize::from(how >> 4) % 7;
    let mut whole = std::io::Cursor::new(bytes);
    let mut slow = std::io::BufReader::with_capacity(step, Trickle { bytes, step });
    let mut r: &mut dyn BufRead = if how >> 4 == 0 { &mut whole } else { &mut slow };
    for _ in 0..8 {
        let Ok(h) = read_head(&mut r) else { return };
        assert!((200..600).contains(&h.status));
        assert!(!(h.chunked && h.length.is_some()));
        for t in [&h.etag, &h.sum, &h.upload, &h.region]
            .into_iter()
            .flatten()
        {
            assert!(t.len() <= 256 && t.bytes().all(|b| (0x20..0x7f).contains(&b)));
        }
        if let Some(r) = h.range {
            assert!(r.first <= r.last && r.last < r.total);
        }
        // A date asked is the wait after the answer's own Date, none
        // where it is gone by.
        if let (None, Some(at), Some(date)) = (h.retry_after, h.retry_at, h.date) {
            assert_eq!(h.asks(0), u64::try_from(at.saturating_sub(date)).ok());
        }
        let Ok(f) = framing(&h, bodiless) else { return };
        assert!(!(h.http10 && h.chunked), "HTTP/1.0 has no chunks");
        let mut held = fennec_bucket::answer::held(1 << 20);
        let mut sink = std::io::sink();
        let out: &mut dyn std::io::Write = if most <= 1 << 20 {
            &mut held
        } else {
            &mut sink
        };
        match read_body(&mut r, f, most, out) {
            Ok(n) => assert!(n <= most),
            Err(_) => return,
        }
        assert!(held.bytes.len() as u64 <= most);
    }
}

const BUCKET_XML_TOKENS: &[&[u8]] = &[
    b"<ListBucketResult>",
    b"</ListBucketResult>",
    b"<Contents>",
    b"</Contents>",
    b"<Key>",
    b"</Key>",
    b"<Size>",
    b"</Size>",
    b"<IsTruncated>true</IsTruncated>",
    b"<NextContinuationToken>",
    b"</NextContinuationToken>",
    b"<UploadId>",
    b"</UploadId>",
    b"<CompleteMultipartUploadResult>",
    b"<ListMultipartUploadsResult>",
    b"<Upload>",
    b"</Upload>",
    b"<NextKeyMarker>",
    b"<NextUploadIdMarker>",
    b"<Error>",
    b"<Code>",
    b"</Code>",
    b"<Message>",
    b"</Message>",
    b"&amp;",
    b"&lt;",
    b"&#x",
    b"&#",
    b";",
    b"p/",
    b"18446744073709551615",
];

/// Answers a store gives -- listings, an upload begun, a completed upload
/// and one whose `200` holds an error, a listing of uploads, an error --
/// and listings that say what no store should: out of order, outside the
/// prefix, a size past `u64`, a page cut short that names no next, a page
/// that does not say whether it is the last, a page of uploads cut short
/// that names no upload id, a key or an upload id holding a control
/// character or a reference to one XML does not allow.
fn bucket_xml_seeds() -> Vec<Vec<u8>> {
    let list = |contents: &str, more: &str| {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>b</Name><Prefix>p/</Prefix>{more}{contents}</ListBucketResult>"
        )
    };
    let c = |k: &str, n: &str| {
        format!("<Contents><Key>{k}</Key><LastModified>2026-12-13T00:00:00.000Z</LastModified><ETag>&quot;e&quot;</ETag><Size>{n}</Size></Contents>")
    };
    let docs = [
        list(&format!("{}{}", c("p/a", "1"), c("p/b&amp;c", "18446744073709551615")), "<IsTruncated>false</IsTruncated>"),
        list(&c("p/gen/0000000001.claim", "64"), "<IsTruncated>true</IsTruncated><NextContinuationToken>t&lt;1</NextContinuationToken>"),
        // R2's listing of a key before a shorter one it begins with.
        list(&format!("{}{}{}", c("p/gen/0000000001.end", "1"), c("p/gen/0000000001.start", "1"), c("p/gen/0000000001", "1")), "<IsTruncated>false</IsTruncated>"),
        list(&format!("{}{}", c("p/b", "1"), c("p/a", "1")), "<IsTruncated>false</IsTruncated>"),
        list(&c("q/a", "1"), ""),
        list(&c("p/&#x41;&#66;", "1"), "<IsTruncated>true</IsTruncated>"),
        // A sign before a reference's digits, which Rust's integer readers
        // took (fixed 19 December 2026), a CDATA section and a comment
        // holding an element; a page of nothing that names a next.
        list(&c("p/&#+65;&#x+41;", "1"), "<IsTruncated>false</IsTruncated>"),
        list(&c("p/<![CDATA[a]]>", "1"), "<!-- <Contents><Key>p/z</Key></Contents> -->"),
        list("", "<IsTruncated>true</IsTruncated><NextContinuationToken>t-61</NextContinuationToken>"),
        "<InitiateMultipartUploadResult><Bucket>b</Bucket><Key>p/i</Key><UploadId>VXBsb2FkIElE</UploadId></InitiateMultipartUploadResult>".to_string(),
        "<CompleteMultipartUploadResult><ETag>&quot;e-3&quot;</ETag></CompleteMultipartUploadResult>".to_string(),
        "\n\n   <Error><Code>InternalError</Code><Message>We encountered an internal error.</Message></Error>".to_string(),
        "<ListMultipartUploadsResult><IsTruncated>true</IsTruncated><NextKeyMarker>p/b</NextKeyMarker><NextUploadIdMarker>2</NextUploadIdMarker><Upload><Key>p/a</Key><UploadId>1</UploadId></Upload><Upload><Key>p/b</Key><UploadId>2</UploadId></Upload></ListMultipartUploadsResult>".to_string(),
        "<Error><Code>SignatureDoesNotMatch</Code><Message>m</Message><StringToSign>s</StringToSign></Error>".to_string(),
        // Refused since 20 December 2026: a page saying nothing of its end
        // (read as the last), a page of uploads cut short naming no upload
        // id or an empty one (sent on as an empty marker), and control
        // characters in a key or an id, raw or as references.
        list(&c("p/a", "1"), ""),
        "<ListMultipartUploadsResult><Upload><Key>p/a</Key><UploadId>1</UploadId></Upload></ListMultipartUploadsResult>".to_string(),
        "<ListMultipartUploadsResult><IsTruncated>true</IsTruncated><NextKeyMarker>p/a</NextKeyMarker><Upload><Key>p/a</Key><UploadId>1</UploadId></Upload></ListMultipartUploadsResult>".to_string(),
        "<ListMultipartUploadsResult><IsTruncated>true</IsTruncated><NextKeyMarker>p/a</NextKeyMarker><NextUploadIdMarker></NextUploadIdMarker><Upload><Key>p/a</Key><UploadId>1</UploadId></Upload></ListMultipartUploadsResult>".to_string(),
        list(&format!("{}{}", c("p/a&#1;", "1"), c("p/b&#10;c", "1")), "<IsTruncated>false</IsTruncated>"),
        list(&format!("{}{}", c("p/a\u{1b}[2J", "1"), c("p/b&#xFFFE;", "1")), "<IsTruncated>false</IsTruncated>"),
        "<ListMultipartUploadsResult><IsTruncated>false</IsTruncated><Upload><Key>p/a&#13;</Key><UploadId>1&#10;</UploadId></Upload></ListMultipartUploadsResult>".to_string(),
    ];
    let mut s = Vec::new();
    for d in &docs {
        for way in 0..7u8 {
            s.push([&[way][..], d.as_bytes()].concat());
        }
    }
    s.extend(kept_seeds("bucket_xml"));
    s
}

/// The bytes after the first read by the parser the first byte picks.
/// What a listing hands back holds what the client relies on: its keys
/// inside the prefix, after the key asked and each after the one before,
/// at most a page of them.
fn bucket_xml(data: &[u8]) {
    use fennec_bucket::xml::{
        completed, error, list_page, unescape, upload_id, uploads_page, MAX_ENTRIES, MAX_KEY,
    };
    let Some((&how, x)) = data.split_first() else {
        return;
    };
    match how % 7 {
        0 | 1 => {
            let after = if how % 7 == 0 { "" } else { "p/a" };
            if let Ok(p) = list_page(x, "p/", after) {
                assert!(p.keys.len() <= MAX_ENTRIES);
                let mut before = after;
                for (k, _) in &p.keys {
                    assert!(k.starts_with("p/") && k.len() <= MAX_KEY && k.as_str() > before);
                    assert!(!k.bytes().any(|b| b.is_ascii_control()));
                    before = k;
                }
                assert!(p
                    .next
                    .as_ref()
                    .is_none_or(|t| !t.is_empty() && t.len() <= MAX_KEY));
            }
        }
        2 => {
            if let Ok(id) = upload_id(x) {
                assert!(!id.is_empty() && id.len() <= MAX_KEY);
            }
        }
        3 => {
            let _ = completed(x);
        }
        4 => {
            if let Ok(u) = uploads_page(x, "p/") {
                let named = |t: &str| {
                    !t.is_empty() && t.len() <= MAX_KEY && !t.bytes().any(|b| b.is_ascii_control())
                };
                assert!(u.uploads.len() <= MAX_ENTRIES);
                assert!(u
                    .uploads
                    .iter()
                    .all(|(k, id)| k.starts_with("p/") && named(k) && named(id)));
                assert!(u.next.as_ref().is_none_or(|(k, id)| named(k) && named(id)));
            }
        }
        5 => {
            if let Some((code, message)) = error(x) {
                assert!(
                    !code.is_empty()
                        && code.chars().count() <= 512
                        && message.chars().count() <= 512
                );
            }
        }
        _ => {
            let _ = unescape(x);
        }
    }
}

// ---------------------------------------------------------- bucket line

/// `bucket_records`'s runs (`--smoke`), as `tz`'s: 180 000 took 17.3 s of
/// CPU under ASan on a Mac, where `tz`'s 200 000 took 16.7 in the same
/// build; 200 000, 18.6 (docs/design/conventions.md).
const BUCKET_RECORDS_SMOKE: u64 = 180_000;
/// `bucket_names`'s: 250 000 took 16.8 s there; 200 000, 13.4.
const BUCKET_NAMES_SMOKE: u64 = 250_000;

const BUCKET_RECORDS_TOKENS: &[&[u8]] = &[
    b"fennec line 1\n",
    b"archive ",
    b"created ",
    b"sealed yes\n",
    b"sealed no\n",
    b"holder ",
    b"kind server\n",
    b"kind archiver\n",
    b"host ",
    b"lease-ms 30000\n",
    b"version 0.2.0\n",
    b"taken-for ",
    b"by ",
    b"change ",
    b"time ",
    b"history ",
    b"00000000000000000000000000000000",
    b"0123456789abcdef",
    b"18446744073709551615",
    b"9999999999999",
    b"FENECLG\x01",
    b"FENECSL\x03",
    b"kind node\n",
    b"kind tenant\n",
    b"tenant ",
    b"node ",
    b"after ",
    b"made ",
    b"gen ",
    b"gone ",
    b"back ",
    b"fennec ends 1\n",
    b" none ",
    b" gone ",
    b"\n",
];

const BUCKET_NAMES_TOKENS: &[&[u8]] = &[
    b"fennec-line",
    b"began",
    b"gen/",
    b".claim",
    b".want",
    b".start",
    b".end",
    b"lease/",
    b"history.g",
    b"image-",
    b"writes-",
    b"roll-",
    b".g",
    b".log",
    b".fennec",
    b"0000000001",
    b"9999999999",
    b"00000000000000000001",
    b"18446744073709551615",
    b"0000000000001",
    b"000001",
    b"/../",
    b"presence-",
    b".node/",
    b"lines/",
    b"ends/",
    b".000002",
    b"acme",
    b"acme/",
];

/// The id of the line the seeds' objects are of: their seals bind it.
const BUCKET_LINE_ID: [u8; 16] = [0x5a; 16];

fn bucket_key() -> fennec_archive::seal::Key {
    fennec_archive::seal::Key::from_hex(&"5a".repeat(32)).unwrap()
}

/// The line of id [`BUCKET_LINE_ID`] in `store`, plain or sealed.
fn bucket_line_in(
    store: &fennec_archive::bucket_line::mem::MemObjects,
    sealed: bool,
) -> fennec_archive::bucket_line::Line {
    use fennec_archive::bucket_line::records::{LineKind, LineRecord};
    let record = LineRecord {
        archive: BUCKET_LINE_ID,
        created: 0,
        sealed,
        kind: LineKind::Database,
    };
    store.put_raw(fennec_archive::bucket_line::names::LINE, &record.encode());
    fennec_archive::bucket_line::Line::open(store.client(), sealed.then(bucket_key))
        .unwrap()
        .unwrap()
}

/// The line an object's check is held to, plain or sealed.
fn bucket_line(sealed: bool) -> &'static fennec_archive::bucket_line::Line {
    static LINES: [OnceLock<fennec_archive::bucket_line::Line>; 2] =
        [OnceLock::new(), OnceLock::new()];
    LINES[usize::from(sealed)].get_or_init(|| {
        bucket_line_in(&fennec_archive::bucket_line::mem::MemObjects::new(), sealed)
    })
}

/// The records a database appends, each write's.
#[derive(Clone, Default)]
struct Taken(std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

impl fennec_core::engine::Sink for Taken {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

/// Segments a line's writer puts -- one write, three, one -- and a rollup
/// of them, each as the bucket holds it with the change it begins at and
/// the last it holds. Plain, the same bytes in every process; sealed, each
/// seal's nonces the system's, so the sealed ones are kept as files
/// (`crates/fennec-fuzz/seeds/bucket_records/`, made by
/// `tests::bucket_records_kept`).
fn bucket_objects(sealed: bool) -> Vec<(u64, u64, Vec<u8>)> {
    use fennec_archive::bucket_line::names::Name;
    use fennec_archive::bucket_line::records::Start;
    use fennec_archive::bucket_line::writer::LineWriter;
    let store = fennec_archive::bucket_line::mem::MemObjects::new();
    let line = std::sync::Arc::new(bucket_line_in(&store, sealed));
    let taken = Taken::default();
    let mut db = fennec_core::engine::Database::new();
    db.set_sink(Box::new(taken.clone()));
    let mut run = |sql: &str| {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
        taken.0.lock().unwrap().pop().unwrap()
    };
    let start = Start {
        change: 0,
        time: 0,
        history: 0,
        after: 0,
    };
    let mut w = LineWriter::begin(line, 1, start, &Default::default()).unwrap();
    let mut out = Vec::new();
    for batch in [
        &["create collection notes (n int, s string, v vector<2>)"][..],
        &[
            "put notes {n: 1, s: 'one', v: [1, 2]}",
            "put notes {n: 2}",
            "set notes {n: 3} where n = 1",
        ],
        &["del notes where n = 2"],
    ] {
        let first = w.at() + 1;
        let mut records = Vec::new();
        let mut times = Vec::new();
        for sql in batch {
            records.extend(run(sql));
            times.push(1_765_000_000_000 + first);
        }
        w.segment(first, &times, &records).unwrap();
        let key = Name::Segment { first, gen: 1 }.key();
        out.push((first, w.at(), store.bytes(&key).unwrap()));
    }
    w.roll().unwrap();
    let rollup = Name::Rollup {
        first: 1,
        last: w.at(),
        gen: 1,
    };
    out.push((1, w.at(), store.bytes(&rollup.key()).unwrap()));
    out
}

/// A seed of an object's check: plain or sealed, the change it begins at,
/// the last its key says and whether one does, its bytes.
fn bucket_object_seed(sealed: bool, first: u64, last: Option<u64>, bytes: &[u8]) -> Vec<u8> {
    let mut seed = vec![6 + u8::from(sealed)];
    seed.extend_from_slice(&first.to_le_bytes());
    seed.extend_from_slice(&last.unwrap_or(0).to_le_bytes());
    seed.push(u8::from(last.is_some()));
    seed.extend_from_slice(bytes);
    seed
}

/// Each record well formed, and out of its shape; segments of each kind
/// plain and sealed, under their own first change and another's.
fn bucket_records_seeds() -> Vec<Vec<u8>> {
    use fennec_archive::bucket_line::records::*;
    let id = [0xab; 16];
    let records: [(u8, Vec<u8>); 15] = [
        (
            0,
            LineRecord {
                archive: id,
                created: 1_765_000_000_000,
                sealed: true,
                kind: LineKind::Database,
            }
            .encode(),
        ),
        (
            1,
            Claim {
                holder: id,
                kind: Kind::Server,
                host: "web-5c9f".into(),
                lease_ms: 30_000,
                version: "0.2.0".into(),
            }
            .encode(),
        ),
        (
            2,
            Slot {
                holder: id,
                taken_for: Some(8),
            }
            .encode(),
        ),
        (
            2,
            Slot {
                holder: id,
                taken_for: None,
            }
            .encode(),
        ),
        (3, Want { by: id }.encode()),
        (
            4,
            Start {
                change: 48_211,
                time: 1_765_000_000_000,
                history: 0x3f2a,
                after: 7,
            }
            .encode(),
        ),
        (
            5,
            End {
                change: u64::MAX,
                time: 0,
            }
            .encode(),
        ),
        (
            4,
            b"change 01\ntime 2\nhistory 0000000000000001\nafter 0\n".to_vec(),
        ),
        (5, b"change 1\nchange 1\n".to_vec()),
        (
            0,
            LineRecord {
                archive: id,
                created: 1,
                sealed: false,
                kind: LineKind::Tenant {
                    tenant: "acme".into(),
                    node: [0xcd; 16],
                },
            }
            .encode(),
        ),
        (
            8,
            TenantLine {
                tenant: "acme".into(),
                made: 1_765_000_000_000,
                gen: 3,
                history: 0x3f2a,
            }
            .encode(),
        ),
        (
            9,
            Note {
                gone: true,
                at: 1_765_000_000_000,
            }
            .encode(),
        ),
        (9, b"gone 1\nback 2\n".to_vec()),
        (
            10,
            Ends {
                lines: vec![Ended {
                    tenant: "acme".into(),
                    n: 2,
                    end: 48_211,
                    time: 1_765_000_000_000,
                    image: true,
                    head: 3,
                    note: 1,
                    word: Word::Gone,
                    history: fennec_core::history::History {
                        lineage: vec![(7, 0)],
                        following: false,
                    }
                    .encode(),
                }],
            }
            .encode(),
        ),
        (
            10,
            b"fennec ends 1\nb 1 0 0 0 0 0 none 0000\na 1 0 0 0 0 0 none 0000\n".to_vec(),
        ),
    ];
    let mut s: Vec<Vec<u8>> = records
        .iter()
        .map(|(k, r)| [&[*k][..], r].concat())
        .collect();
    for (first, last, bytes) in bucket_objects(false) {
        for (f, l) in [(first, Some(last)), (first, None), (first + 1, Some(last))] {
            s.push(bucket_object_seed(false, f, l, &bytes));
        }
    }
    s.extend(kept_seeds("bucket_records"));
    s
}

/// The first byte picks what the rest is read as: a record of each kind,
/// written back and read as itself where it parses; or (6 plain, 7
/// sealed) a segment fetched for a line, its first change, the last its
/// key or the next object says and whether one does, then its bytes --
/// what its check takes holds the range it was held to.
fn bucket_records(data: &[u8]) {
    use fennec_archive::bucket_line::records::*;
    let Some((&how, bytes)) = data.split_first() else {
        return;
    };
    fn again<T: PartialEq + std::fmt::Debug>(
        parse: fn(&[u8]) -> std::result::Result<T, String>,
        encode: fn(&T) -> Vec<u8>,
        bytes: &[u8],
    ) {
        if let Ok(r) = parse(bytes) {
            assert!(bytes.len() <= RECORD_MOST);
            let back = encode(&r);
            assert_eq!(parse(&back), Ok(r));
        }
    }
    match how % 11 {
        0 => again(LineRecord::parse, LineRecord::encode, bytes),
        1 => again(Claim::parse, Claim::encode, bytes),
        2 => again(Slot::parse, Slot::encode, bytes),
        3 => again(Want::parse, Want::encode, bytes),
        4 => again(Start::parse, Start::encode, bytes),
        5 => again(End::parse, End::encode, bytes),
        8 => again(TenantLine::parse, TenantLine::encode, bytes),
        9 => again(Note::parse, Note::encode, bytes),
        // A root's manifest: a line a tenant, its own bound.
        10 => {
            if let Ok(e) = Ends::parse(bytes) {
                assert!(bytes.len() <= ENDS_MOST);
                assert!(e.lines.windows(2).all(|w| w[0].tenant < w[1].tenant));
                assert_eq!(Ends::parse(&e.encode()), Ok(e));
            }
        }
        k => bucket_object(k == 7, bytes),
    }
}

fn bucket_object(sealed: bool, bytes: &[u8]) {
    use fennec_archive::bucket_line::names::Name;
    use fennec_archive::bucket_line::read::{checked, one_write, Pick};
    if bytes.len() < 17 {
        return;
    }
    let first = u64::from_le_bytes(bytes[..8].try_into().unwrap()).max(1);
    let said = u64::from_le_bytes(bytes[8..16].try_into().unwrap());
    let last = (bytes[16] & 1 == 1).then_some(said);
    let short = bytes[16] & 2 == 2;
    let body = &bytes[17..];
    let name = Name::Segment { first, gen: 1 };
    let pick = Pick {
        name,
        key: name.key(),
        size: body.len() as u64,
        first,
        last,
        short,
    };
    // The body as a head, its object's size the one the input says: taken,
    // that size is at least what the first write's head accounts for, its
    // magic, time and record's head among them.
    let large = Pick {
        size: said,
        ..pick.clone()
    };
    if one_write(bucket_line(sealed), &large, body).is_ok() {
        assert!(said > 17);
    }
    if let Ok((end, _)) = checked(bucket_line(sealed), &pick, body.to_vec()) {
        assert!(end >= first);
        if let Some(l) = last {
            assert!(end == l || short && end < l);
        }
    }
}

/// A key of each kind a line lists, and keys just out of their shape.
fn bucket_names_seeds() -> Vec<Vec<u8>> {
    use fennec_archive::bucket_line::names::Name;
    let names = [
        Name::Line,
        Name::Began,
        Name::Claim(1),
        Name::Want(7),
        Name::Start(7),
        Name::End(9_999_999_999),
        Name::Slot { gen: 7, n: 1 },
        Name::Slot {
            gen: 7,
            n: 9_999_999_999,
        },
        Name::History { gen: 2, n: 1 },
        Name::Image {
            seq: 48_211,
            time: 1_765_000_000_000,
            gen: 8,
        },
        Name::Segment { first: 1, gen: 1 },
        Name::Rollup {
            first: 1,
            last: u64::MAX,
            gen: 3,
        },
    ];
    let mut s: Vec<Vec<u8>> = names.iter().map(|n| n.key().into_bytes()).collect();
    for k in [
        "gen/0000000000.claim",
        "gen/0000000001",
        "gen/0000000001.wants",
        "lease/0000000001/9999999999",
        "image-18446744073709551616-0000000000001.g0000000001.fennec",
        "roll-00000000000000000009-00000000000000000008.g0000000001.log",
        "writes-00000000000000000001.g0000000001.log/../x",
        ".probe-0123456789abcdef",
        "presence-0000000001.g0000000001",
        ".node/fennec-line",
        ".node/gen/0000000003.start",
        ".node/lease/0000000003/9999999998",
        ".node/lines/acme.000001",
        ".node/lines/acme",
        ".node/ends/0000000002",
        "acme/fennec-line",
        "acme.000002/writes-00000000000000000001.g0000000001.log",
        "acme-eu/presence-0000000007.g0000000002",
        "acme/gen/0000000001.claim",
        "con/fennec-line",
    ] {
        s.push(k.as_bytes().to_vec());
    }
    s.extend(kept_seeds("bucket_names"));
    s
}

/// A key read as a line's: one that names something is written back as
/// itself, its numbers in their ranges, and its name in a directory made
/// of digits, letters, `-` and `.` alone.
fn bucket_names(data: &[u8]) {
    use fennec_archive::bucket_line::names::{Name, NUMBER_MOST};
    use fennec_archive::bucket_line::root::{self, RootKey};
    let Ok(key) = std::str::from_utf8(data) else {
        return;
    };
    // Read as a key under a node's root: written back as itself, a label's
    // tenant shaped and its line's number in range.
    if let Some(k) = RootKey::parse(key) {
        assert_eq!(k.key(), key);
        if let RootKey::Tenant { tenant, n, .. } | RootKey::Record { tenant, n } = &k {
            assert!(
                fennec_http::tenants::shaped(tenant) && !fennec_http::tenants::a_device(tenant)
            );
            assert!((1..=999_999).contains(n));
            assert_eq!(
                root::parse_label(&root::label(tenant, *n)),
                Some((tenant.clone(), *n))
            );
        }
        if let RootKey::Ends(g) = k {
            assert!((1..=NUMBER_MOST).contains(&g));
        }
    }
    let Some(n) = Name::parse(key) else {
        return;
    };
    assert_eq!(n.key(), key);
    if let Some(g) = n.gen() {
        assert!((1..=NUMBER_MOST).contains(&g));
    }
    match n {
        Name::Rollup { first, last, .. } => assert!(1 <= first && first <= last),
        Name::Slot { n, .. } => assert!((1..=NUMBER_MOST).contains(&n)),
        Name::Segment { first, .. } => assert!(first >= 1),
        Name::Presence { n, .. } => assert!((1..=NUMBER_MOST).contains(&n)),
        _ => {}
    }
    if let Some(local) = n.local() {
        assert!(local
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.'));
        assert!(!local.starts_with('.') && !local.contains(".."));
    }
}

// ------------------------------------------------- container credentials

/// `bucket_credentials`'s runs (`--smoke`): 200 000 took 15.5 and 15.1 s
/// of CPU under ASan on a Mac, where `tz`'s 200 000 took 18.3 and 17.2 in
/// the same build (docs/design/conventions.md).
const BUCKET_CREDENTIALS_SMOKE: u64 = 200_000;

const BUCKET_CREDENTIALS_TOKENS: &[&[u8]] = &[
    b"{",
    b"}",
    b"[",
    b"]",
    b"\"",
    b"\":\"",
    b"\",\"",
    b"\"AccessKeyId\"",
    b"\"SecretAccessKey\"",
    b"\"Token\"",
    b"\"Expiration\"",
    b"\"RoleArn\"",
    b"\\u",
    b"\\ud83e\\udd8a",
    b"\\/",
    b"true",
    b"false",
    b"null",
    b"-1.5e+3",
    b"2026-12-13T21:05:31Z",
    b".123+00:00",
];

/// An answer of each shape ECS and EKS give, and answers just out of
/// their shape.
fn bucket_credentials_seeds() -> Vec<Vec<u8>> {
    let mut s: Vec<Vec<u8>> = [
        r#"{"RoleArn":"arn:aws:iam::123456789012:role/task","AccessKeyId":"ASIAEXAMPLE","SecretAccessKey":"wJalrXUtnFEMI\/K7MDENG","Token":"IQoJb3JpZ2luX2VjEJr\u002B==","Expiration":"2026-12-13T21:05:31Z"}"#,
        r#"{"AccessKeyId":"ASIA","SecretAccessKey":"s","Token":"t","AccountId":"123456789012","Expiration":"2026-12-13T21:05:31.123+00:00"}"#,
        r#" { "AccessKeyId" : "A" , "SecretAccessKey" : "\ud83e\udd8a" , "Expiration" : "2028-02-29T00:00:00Z" , "x" : { "y" : [ 1 , -2.5e3 , true , null , "}" ] } } "#,
        r#"{"AccessKeyId":"A","SecretAccessKey":"s","SecretAccessKey":"t","Expiration":"2026-12-13T21:05:31Z"}"#,
        r#"{"AccessKeyId":"A","SecretAccessKey":"s","Expiration":"2026-02-29T21:05:31Z"}"#,
        r#"{"AccessKeyId":"A","SecretAccessKey":"\ud800","Expiration":"2026-12-13T21:05:31Z"}"#,
        r#"{"x":[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[[1]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]]}"#,
        r#"{"AccessKeyId":"A","Token":5}"#,
        r#"{"AccessKeyId":"A","SecretAccessKey":"s","Expiration":"9999-12-31T23:59:60Z"}"#,
        "{}",
        "[]",
    ]
    .iter()
    .map(|t| t.as_bytes().to_vec())
    .collect();
    s.extend(kept_seeds("bucket_credentials"));
    s
}

/// An answer read as the client reads it: what it takes expires at a time
/// in range, read the same again; and an `Expiration` read alone written
/// back as itself where its second is no leap second's.
fn bucket_credentials(data: &[u8]) {
    use fennec_bucket::container::{expiration, parse, ANSWER_MOST};
    if let Ok(f) = parse(data) {
        assert!(data.len() <= ANSWER_MOST);
        // 9999's last second, or the leap second after it (10000's first).
        assert!((0..=253_402_300_800).contains(&f.expires));
        assert_eq!(parse(data).map(|g| g.expires), Ok(f.expires));
    }
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    if let Some(t) = expiration(text) {
        let stamp = fennec_bucket::sign::stamp(t);
        let digits: Vec<u8> = text.bytes().take(19).filter(u8::is_ascii_digit).collect();
        if digits.get(12..14) != Some(b"60") {
            let mut back = stamp[..8].to_vec();
            back.extend_from_slice(&stamp[9..15]);
            assert_eq!(back, digits, "{text}");
        }
    }
}

// ------------------------------------------------------------------- jwt

/// `tz`'s CPU time under ASan on a Mac: 130 000 took 17.5 s where `tz`'s
/// took 17.0 in the same build (docs/design/conventions.md).
const JWT_SMOKE: u64 = 130_000;

/// The HS256 secret of the `jwt` target's server, beside the RS256 and
/// ES256 keys node:crypto signed `crates/fennec-http/tests/es256/tokens.txt`
/// with: its JWKS gains an `oct` key of this (kid `h1`).
const JWT_SECRET: &[u8] = b"the jwt fuzz target's HS256 secret, 32 bytes and more";
/// The time every token is checked at: before the fixture's `exp` (2100)
/// and after its tokens' issue, so they are taken; a clock read would take
/// one token in one run and refuse it in the next.
const JWT_NOW: u64 = 1_800_000_000;
/// A rule for each kind of claim a policy binds: a text, a list in an
/// `in`, a number in order, a role's.
const JWT_POLICY: &str = "notes read where owner = $jwt.sub
messages read,insert where room in $jwt.rooms
teams read where level < $jwt.level
jobs update where queue = $jwt.queue for admin
";

const JWT_TOKENS: &[&[u8]] = &[
    b".",
    b"eyJ",
    b"\"alg\"",
    b"\"HS256\"",
    b"\"RS256\"",
    b"\"ES256\"",
    b"\"none\"",
    b"\"kid\"",
    b"\"crit\"",
    b"\"b64\"",
    b"\"typ\"",
    b"\"JWT\"",
    b"\"sub\"",
    b"\"exp\"",
    b"\"nbf\"",
    b"\"iss\"",
    b"\"aud\"",
    b"\"azp\"",
    b"\"client_id\"",
    b"\"role\"",
    b"\"rooms\"",
    b"\"level\"",
    b"\"queue\"",
    b"\"tenant\"",
    b"\"keys\"",
    b"\"kty\"",
    b"\"oct\"",
    b"\"RSA\"",
    b"\"EC\"",
    b"\"crv\"",
    b"\"P-256\"",
    b"\"use\"",
    b"\"sig\"",
    b"\"enc\"",
    b"\"AQAB\"",
    b"4102444800",
    b"1e300",
    b"\0",
];

/// The fixture's JWKS with the target's `oct` key first, and its tokens by
/// name.
fn jwt_fixture() -> &'static (String, Vec<(String, String)>) {
    static FIXTURE: OnceLock<(String, Vec<(String, String)>)> = OnceLock::new();
    FIXTURE.get_or_init(|| {
        let path = repo().join("crates/fennec-http/tests/es256/tokens.txt");
        let text = std::fs::read_to_string(&path).expect("the ES256 tokens' fixture");
        let mut lines = text.lines();
        let jwks = lines.next().expect("its JWKS").trim();
        let rest = jwks
            .strip_prefix(r#"{"keys":["#)
            .expect("a JWKS of {\"keys\": [...]}");
        let oct = fennec_http::crypto::b64url_encode(JWT_SECRET);
        let jwks = format!(r#"{{"keys":[{{"kty":"oct","kid":"h1","k":"{oct}"}},{rest}"#);
        let tokens = lines
            .filter_map(|l| l.split_once(' '))
            .map(|(n, t)| (n.to_string(), t.to_string()))
            .collect();
        (jwks, tokens)
    })
}

/// The target's servers: one holding a token to its signature, `exp` and
/// `nbf` alone, and one told the issuers, audiences and clients it takes
/// and the longest `exp` ahead.
fn jwt_access(picky: bool) -> &'static fennec_http::access::Access {
    use fennec_http::access::{Access, Demands};
    static ACCESS: [OnceLock<Access>; 2] = [OnceLock::new(), OnceLock::new()];
    ACCESS[usize::from(picky)].get_or_init(|| {
        let a = Access::from_jwks_text(&jwt_fixture().0, JWT_POLICY).expect("the target's keys");
        if !picky {
            return a;
        }
        a.demanding(Demands {
            issuers: vec!["https://issuer.example".into()],
            audiences: vec!["notes-api".into()],
            clients: vec!["web".into()],
            max_age: Some(400_000_000_000),
            ..Demands::default()
        })
    })
}

/// `header` and `body` as a token's parts, signed with `sig`, or with the
/// target's HS256 secret where `sig` is `None`.
fn jwt_token(header: &[u8], body: &[u8], sig: Option<&[u8]>) -> String {
    use fennec_http::crypto::{b64url_encode, hmac_sha256};
    let signed = format!("{}.{}", b64url_encode(header), b64url_encode(body));
    let mac;
    let sig = match sig {
        Some(s) => s,
        None => {
            mac = hmac_sha256(JWT_SECRET, signed.as_bytes());
            &mac[..]
        }
    };
    format!("{signed}.{}", b64url_encode(sig))
}

/// Each of the fixture's tokens as text and as its parts, HS256 tokens of
/// headers and claims of every kind the checks read, and JWKS files of each
/// kind of key with a token after them.
fn jwt_seeds() -> Vec<Vec<u8>> {
    let (jwks, tokens) = jwt_fixture();
    let mut s = Vec::new();
    let with = |how: u8, parts: &[&[u8]]| {
        let mut seed = vec![how];
        seed.extend_from_slice(&parts.join(&0u8));
        seed
    };
    for (_, t) in tokens {
        s.push(with(0, &[t.as_bytes()]));
        s.push(with(1, &[t.as_bytes()]));
        let parts: Vec<Vec<u8>> = t
            .split('.')
            .map(|p| fennec_http::crypto::b64url_decode(p).unwrap_or_default())
            .collect();
        let parts: Vec<&[u8]> = parts.iter().map(Vec::as_slice).collect();
        s.push(with(4, &parts));
    }
    let heads: [&[u8]; 6] = [
        br#"{"alg":"HS256","typ":"JWT"}"#,
        br#"{"alg":"HS256","kid":"h1"}"#,
        br#"{"alg":"HS256","kid":"e1"}"#,
        br#"{"alg":"HS256","b64":false,"crit":["b64"]}"#,
        br#"{"alg":"none"}"#,
        br#"{"alg":"HS256","alg":"HS256"}"#,
    ];
    let bodies: [&[u8]; 9] = [
        br#"{"sub":"alice","exp":4102444800}"#,
        br#"{"sub":"alice","rooms":["r1","r2",3],"level":2.5,"exp":4102444800}"#,
        br#"{"sub":"bob","role":"admin","queue":"q","tenant":"acme","exp":4102444800}"#,
        br#"{"sub":"carol","iss":"https://issuer.example","aud":["notes-api","x"],"azp":"web","exp":1800000060}"#,
        br#"{"sub":"carol","iss":"https://issuer.example","aud":"notes-api","client_id":"web","exp":1800000060,"nbf":1799999999}"#,
        br#"{"sub":42,"exp":1e300}"#,
        br#"{"sub":"","exp":1700000000}"#,
        br#"{"sub":"dave","nbf":1900000000,"exp":4102444800}"#,
        br#"{"sub":null,"rooms":[],"level":null}"#,
    ];
    for h in heads {
        for b in bodies {
            s.push(with(2, &[h, b]));
            s.push(with(3, &[h, b]));
        }
    }
    let alice = tokens
        .iter()
        .find(|(n, _)| n == "alice")
        .map(|(_, t)| t.as_bytes())
        .unwrap_or_default();
    let carol = tokens
        .iter()
        .find(|(n, _)| n == "carol")
        .map(|(_, t)| t.as_bytes())
        .unwrap_or_default();
    let hs = jwt_token(heads[0], bodies[0], None);
    let list = jwks.trim_start_matches(r#"{"keys":"#).trim_end_matches('}');
    for (file, token) in [
        (jwks.as_bytes(), alice),
        (jwks.as_bytes(), carol),
        (jwks.as_bytes(), hs.as_bytes()),
        (list.as_bytes(), alice),
        (br#"{"keys":[{"kty":"oct","k":"c2hvcnQ"}]}"#.as_slice(), hs.as_bytes()),
        (br#"{"keys":[{"kty":"RSA","n":"AQAB","e":"AQAB"}]}"#, carol),
        (br#"{"keys":[{"kty":"EC","crv":"P-256","x":"AA","y":"AA"}]}"#, alice),
        (br#"{"keys":[{"kty":"oct","use":"enc","k":"BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU"}]}"#, hs.as_bytes()),
    ] {
        s.push(with(5, &[file, token]));
    }
    s
}

/// A token checked as every request's is (`Access::scope`), and asked
/// again, as a server finds it among those it verified: a token taken has
/// three parts, its header an object naming HS256, RS256 or ES256 and no
/// `crit`, and is taken again with the same claims; one refused is refused
/// again for the same reason.
fn jwt_scope(a: &fennec_http::access::Access, token: &str) {
    let first = a.scope(token, JWT_NOW);
    if first.is_ok() {
        let mut parts = token.split('.');
        let head = parts.next().and_then(fennec_http::crypto::b64url_decode);
        assert_eq!(parts.count(), 2, "{token}");
        let head = head.expect("a taken token's header is base64url");
        let Ok(Value::Object(members)) = fennec_core::json::parse_json(
            std::str::from_utf8(&head).expect("a taken token's header is text"),
        ) else {
            panic!("a taken token's header is no object: {token}")
        };
        let alg = members.iter().find(|(k, _)| k == "alg").map(|(_, v)| v);
        assert!(
            matches!(alg, Some(Value::Text(a)) if ["HS256", "RS256", "ES256"].contains(&a.as_str())),
            "{token}"
        );
        assert!(
            !members.iter().any(|(k, _)| k == "crit"),
            "a token naming crit was taken: {token}"
        );
    }
    let again = a.scope(token, JWT_NOW);
    match (&first, &again) {
        (Ok(x), Ok(y)) => assert_eq!(x.claims(), y.claims(), "{token}"),
        (Err(x), Err(y)) => assert_eq!(x, y, "{token}"),
        _ => panic!("taken once and not again, or the other way: {token}"),
    }
}

/// The first byte picks what the rest is: a token's text, checked by the
/// server that holds it to its signature and times (0) or the one told
/// whom tokens are for (1); a header and claims, `\0` between them, signed
/// with the HS256 secret, to either server (2, 3); a header, claims and
/// signature as bytes, `\0` between each (4); or a JWKS file's text, then
/// `\0` and a token checked against the keys it holds (5).
fn jwt(data: &[u8]) {
    let Some((&how, rest)) = data.split_first() else {
        return;
    };
    let mut parts = rest.splitn(3, |&b| b == 0);
    let (one, two, three) = (parts.next(), parts.next(), parts.next());
    match how % 6 {
        k @ (0 | 1) => jwt_scope(jwt_access(k == 1), &String::from_utf8_lossy(rest)),
        k @ (2 | 3) => {
            let token = jwt_token(one.unwrap_or_default(), two.unwrap_or_default(), None);
            jwt_scope(jwt_access(k == 3), &token);
        }
        4 => {
            let token = jwt_token(
                one.unwrap_or_default(),
                two.unwrap_or_default(),
                Some(three.unwrap_or_default()),
            );
            jwt_scope(jwt_access(false), &token);
        }
        _ => {
            let Some((file, token)) = rest
                .iter()
                .position(|&b| b == 0)
                .map(|at| rest.split_at(at))
            else {
                return;
            };
            let Ok(a) = fennec_http::access::Access::from_jwks_text(
                &String::from_utf8_lossy(file),
                JWT_POLICY,
            ) else {
                return;
            };
            jwt_scope(&a, &String::from_utf8_lossy(&token[1..]));
        }
    }
}

// ---------------------------------------------------------------- sealed

/// As `tz`'s: 200 000 took 18.2 s of CPU under ASan on a Mac, where `tz`'s
/// took 17.0 in the same build (docs/design/conventions.md).
const SEALED_SMOKE: u64 = 200_000;

/// The key the `sealed` target opens with, which its kept seeds were
/// sealed under (`tests::sealed_kept`).
fn sealed_key() -> &'static fennec_archive::seal::Key {
    static KEY: OnceLock<fennec_archive::seal::Key> = OnceLock::new();
    KEY.get_or_init(|| fennec_archive::seal::Key::from_hex(&"3c".repeat(32)).expect("a key"))
}

const SEALED_TOKENS: &[&[u8]] = &[
    b"FENECSL\x01",
    b"FENECSL\x02",
    b"FENECSL\x03",
    b"FENECSL",
    b"\x00\x00\x00\x00",
    b"\x01\x00\x00\x00",
    b"\x10\x00\x00\x00",
    b"\xff\xff\xff\xff",
    b"\x00\x00\x10\x00",
    b"acme",
];

/// A version 3 file's binding of each role a reader holds one to: the
/// kept seeds' (`tests::sealed_kept`).
#[cfg(test)]
fn sealed_bindings() -> Vec<fennec_archive::seal::Binding> {
    use fennec_archive::seal::{Binding, Role};
    let of = |role, change, time, began, tenant: &str| Binding {
        role,
        archive: [0xa7; 16],
        change,
        time,
        began,
        tenant: tenant.into(),
    };
    vec![
        Binding::backup(),
        of(Role::Segment, 48_211, 0, 0, "acme"),
        of(
            Role::Image,
            48_210,
            1_765_000_000_000,
            1_764_000_000_000,
            "",
        ),
        of(Role::History, 0, 0, 0, ""),
        of(Role::Presence, 0, 0, 0, &"t".repeat(255)),
    ]
}

/// What no seal makes, so the same in every process: plain bytes, a magic
/// or an id or a head cut short, a version and a role no binary knows. The
/// sealed files are kept, a seal's nonces being the system's
/// (`crates/fennec-fuzz/seeds/sealed/`, `tests::sealed_kept`).
fn sealed_seeds() -> Vec<Vec<u8>> {
    let mut v3 = b"FENECSL\x03".to_vec();
    v3.extend_from_slice(&[0x11; 16]);
    let mut role9 = v3.clone();
    role9.push(9);
    role9.extend_from_slice(&[0; 41]);
    let mut cut = v3.clone();
    cut.extend_from_slice(&[1; 20]);
    let files: [&[u8]; 8] = [
        b"",
        b"not sealed at all",
        b"FENEC",
        b"FENECSL",
        b"FENECSL\x03\x11\x11\x11",
        b"FENECSL\x09 a later version",
        &role9,
        &cut,
    ];
    let mut s: Vec<Vec<u8>> = files.iter().map(|f| [&[0u8, 0][..], f].concat()).collect();
    s.extend(kept_seeds("sealed"));
    s
}

/// The first two bytes are where `open_appended_to` is asked to stop, the
/// rest a file, opened under the target's key by every reader of the seal:
/// what its head says and vouches for (`is_sealed`, `cut_in_head`,
/// `bound_in`, `vouched_in`), the file whole (`open_whole`) and appended a
/// frame at a time (`open_appended`, `open_appended_to`). What each opens
/// agrees with the others; a file cut at its whole frames' end opens the
/// same, and goes on as an archiver goes on with it.
fn sealed(data: &[u8]) {
    use fennec_archive::seal::*;
    let Some((stop, bytes)) = data.split_first_chunk::<2>() else {
        return;
    };
    let stop = usize::from(u16::from_le_bytes(*stop));
    let key = sealed_key();
    let (is, cut, bound) = (is_sealed(bytes), cut_in_head(bytes), bound_in(bytes));
    let vouched = vouched_in(key, bytes);
    if let Ok(Some(b)) = &vouched {
        assert_eq!(
            bound.as_ref(),
            Some(b),
            "what is vouched for is what the head says"
        );
    }
    if !is || cut {
        assert!(matches!(vouched, Ok(None)), "{vouched:?}");
    }
    let whole = open_whole(key, bytes);
    let appended = open_appended(key, bytes);
    if let Ok((plain, b)) = &whole {
        assert!(is && !cut && plain.len() < bytes.len());
        assert!(appended.is_err(), "a whole file's last frame says it is");
        assert_eq!(vouched.as_ref().ok(), Some(b));
        if let Some(b) = b {
            let again = seal_whole(key, b, plain).expect("sealed again");
            let (p, b2) = open_whole(key, &again).expect("opened again");
            assert!(&p == plain && b2.as_ref() == Some(b));
        }
    }
    let Ok(a) = &appended else {
        return;
    };
    assert!(is && !cut && a.end <= bytes.len());
    if a.next.index() > 0 {
        assert_eq!(vouched.as_ref().ok(), Some(&a.binding));
    }
    let at_end = open_appended(key, &bytes[..a.end]).expect("cut at its frames' end");
    assert!(at_end.plain == a.plain && at_end.end == a.end && at_end.binding == a.binding);
    // Its frames to where their bytes end: an empty frame after them is
    // left, as an archiver cutting back to a record leaves it.
    let to = open_appended_to(key, bytes, a.plain.len()).expect("to its last frame's end");
    assert!(to.plain == a.plain && to.end <= a.end);
    let n = stop.min(a.plain.len());
    if let Ok(t) = open_appended_to(key, bytes, n) {
        assert!(t.plain[..] == a.plain[..n] && t.end <= a.end);
    }
    if a.next.version() == 3 {
        let mut next = a.next.clone();
        let mut more = bytes[..a.end].to_vec();
        next.seal(false, b"more", &mut more)
            .expect("a frame sealed");
        let on = open_appended(key, &more).expect("gone on");
        assert!(
            on.plain[..a.plain.len()] == a.plain[..] && on.plain[a.plain.len()..] == b"more"[..]
        );
    }
}

// ----------------------------------------------------------- sync_stream

/// A run starts a sync over a fresh database, its own collections and the
/// server's made: some 1 000 a second under ASan on a Mac, where `tz` runs
/// 9 000. 20 000 took 37.1 s of the Mac's CPU, where `tz`'s 200 000 took
/// 38.0 beside the same builds; on CI they reach 7 800 edges.
const SYNC_STREAM_SMOKE: u64 = 20_000;

/// The pieces a run cuts its stream into, a few bytes each, before what is
/// left goes whole. Cut to its end, an input of some KiB was thousands of
/// calls, each asked for its actions: 181 runs a second on the week's runner,
/// 15 hours for its 10 million where a job has six. Cut so, 881 a second, in
/// 191 minutes (runs 51630367430 and 51670403293); side by side on an M1, 2.3
/// to 2.8 times as many.
const SYNC_STREAM_PIECES: usize = 64;

/// The replica's config and the server's collections, as the scenario
/// file's (integrations/sync-scenarios.json): one shape over `tasks`, keyed
/// by `key`.
const SYNC_CONFIG: &str = r#"{"url":"http://server","token":"t0","seed":"0123456789abcdef0123456789abcdef","shapes":[{"collection":"tasks","where":{"status":"open"},"key":"key"}]}"#;
const SYNC_COLLECTIONS: &str = r#"[{"name":"tasks","fields":[{"name":"key","type":"text","index":"unique","required":false},{"name":"title","type":"text","index":null,"required":false},{"name":"status","type":"text","index":"hash","required":false},{"name":"priority","type":"int","index":null,"required":false}]}]"#;

/// A later server's listing, a word of each kind this release does not
/// read, so that a replica makes its collection of the pieces it does
/// (`sync::shape::read`).
const SYNC_LATER: &str = r#"[{"name":"tasks","fields":[{"name":"key","type":"text","index":"unique","also":"text(k1=1.2, stem=en, whole)","required":true,"default":"x"},{"name":"due","type":"decimal(12, 2)","index":"sorted","required":false},{"name":"seen","type":"timestamp","index":"ttl(1h, grace=5m)","required":false},{"name":"title","type":"text","index":"trigram","collate":"de","required":false},{"name":"place","type":"vector<2>","index":"hnsw(hamming, m=16)","required":false}],"indexes":["sorted(key, due desc)","text(title, key)"]}]"#;

const SYNC_STREAM_TOKENS: &[&[u8]] = &[
    b"event: ",
    b"data: ",
    b"seed",
    b"change",
    b"error",
    b"\n\n",
    b"\r\n",
    b": keepalive\n\n",
    b"{\"seq\":",
    b"\"rows\":[",
    b"\"puts\":[",
    b"\"dels\":[",
    b"\"part\":",
    b"\"more\":true",
    b"\"schema\":true",
    b"\"history\":\"2-",
    b"\"status\":401",
    b"\"code\":\"token_expired\"",
    b"\"retry_after\":",
    b"{\"id\":",
    b"\"key\":",
    b"\"title\":",
    b"\"status\":\"open\"",
    b"\"priority\":",
    b"\\u0000",
    b"null",
];

/// Streams as the server writes them, each after the byte saying how it
/// is cut: a seed and its changes, a seed in parts over CRLF, a schema's
/// change and an error naming its wait, a part out of turn and a token's
/// `exp`.
fn sync_stream_seeds() -> Vec<Vec<u8>> {
    let event = |name: &str, data: &str| format!("event: {name}\ndata: {data}\n\n");
    let rows = r#"[{"id":1,"key":"a","priority":1,"status":"open","title":"one"},{"id":2,"key":"b","priority":5,"status":"open","title":"two"}]"#;
    let streams = [
        [
            event("seed", &format!(r#"{{"seq":3,"rows":{rows}}}"#)),
            event(
                "change",
                r#"{"seq":4,"puts":[{"id":4,"key":"d","priority":9,"status":"open","title":"four"}],"dels":[1],"schema":false}"#,
            ),
            ": keepalive\n\n".into(),
            event("change", r#"{"seq":4,"puts":[],"dels":[1],"schema":false}"#),
        ]
        .concat(),
        [
            event("seed", &format!(r#"{{"seq":5,"rows":{rows},"more":true}}"#)),
            event(
                "seed",
                r#"{"seq":5,"part":1,"rows":[{"id":3,"key":"c","priority":2,"status":"open","title":"three"}],"history":"2-0123456789abcdef"}"#,
            ),
        ]
        .concat()
        .replace('\n', "\r\n"),
        [
            event("seed", r#"{"seq":1,"rows":[]}"#),
            event("change", r#"{"seq":2,"puts":[],"dels":[],"schema":true}"#),
            event(
                "error",
                r#"{"error":"the tenant was closed on this node","retry_after":2}"#,
            ),
        ]
        .concat(),
        [
            event("seed", r#"{"seq":1,"part":2,"rows":[]}"#),
            event(
                "error",
                r#"{"error":"the token expired","status":401,"code":"token_expired"}"#,
            ),
        ]
        .concat(),
    ];
    let streams: Vec<Vec<u8>> = streams.iter().map(|s| s.as_bytes().to_vec()).collect();
    let mut seeds = each_way(&streams, 3);
    // Answers rather than the stream (`synced`): the schemas', a later
    // server's among them, and a stream's refusals, a quota's naming its
    // wait.
    for (how, body) in [
        (0xFC, SYNC_COLLECTIONS),
        (0xFC, SYNC_LATER),
        (
            0xFD,
            r#"{"error":"the token has expired","code":"token_expired"}"#,
        ),
        (
            0xFE,
            r#"{"error":"too many streams","quota":"streams","retry_after":3}"#,
        ),
        (
            0xFF,
            r#"{"error":"this server's lease on its home lapsed","retry_after_ms":1500}"#,
        ),
    ] {
        seeds.push([&[how][..], body.as_bytes()].concat());
    }
    seeds
}

/// The ids of the actions `text` holds whose `do` is `what`.
fn sync_ids(text: &str, what: &str) -> Vec<u64> {
    use fennec_abi::sync::shape::member;
    let Ok(Value::List(all)) = fennec_core::json::parse_json(text) else {
        return Vec::new();
    };
    all.iter()
        .filter(|a| matches!(member(a, "do"), Some(Value::Text(d)) if d == what))
        .filter_map(|a| match member(a, "id") {
            Some(Value::Int(id)) => u64::try_from(*id).ok(),
            _ => None,
        })
        .collect()
}

fn sync_stream(data: &[u8]) {
    if let Some(db) = synced(data) {
        read_all(&db);
    }
}

/// A sync started over a database in memory, its schemas answered as the
/// server answers them and its stream opened 200: the input is what the
/// stream sends, fed whole, or [`SYNC_STREAM_PIECES`] of a few bytes and
/// the rest, as a binding feeds what its platform's client hands it, the
/// actions read after each piece. The replica, where the sync got as far
/// as its stream.
///
/// From 0xFC the first byte makes the rest an answer instead, which the
/// core reads too (`Sync::response`, `Sync::opened`, `said`): the schemas'
/// (0xFC), or a stream refused 401, 429 or 503 (0xFD to 0xFF).
fn synced(data: &[u8]) -> Option<Database> {
    let (&how, bytes) = data.split_first()?;
    let mut db = Database::new();
    let mut sync = fennec_abi::sync::Sync::start(&mut db, SYNC_CONFIG).ok()?;
    let answer = String::from_utf8_lossy(bytes);
    let schemas = if how == 0xFC {
        &*answer
    } else {
        SYNC_COLLECTIONS
    };
    for id in sync_ids(&sync.actions(), "request") {
        sync.response(&mut db, id, 200, 0, schemas);
    }
    let stream = *sync_ids(&sync.actions(), "stream").first()?;
    if how >= 0xFC {
        let status = [200, 401, 429, 503][usize::from(how - 0xFC)];
        sync.opened(
            &mut db,
            stream,
            status,
            if status == 200 { "" } else { &answer },
        );
        let _ = (sync.actions(), sync.status());
        return Some(db);
    }
    sync.opened(&mut db, stream, 200, "");
    let step = match how % 3 {
        0 => bytes.len().max(1),
        n => 1 + (how as usize / 3) % 7 * n as usize,
    };
    let (front, rest) = bytes.split_at(bytes.len().min(step.saturating_mul(SYNC_STREAM_PIECES)));
    for piece in front.chunks(step).chain([rest]) {
        sync.bytes(&mut db, stream, piece);
        let _ = sync.actions();
    }
    let _ = sync.status();
    Some(db)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `sync_stream` target reaches its stream and lands what it sends,
    /// however the bytes are cut: a seed's rows, then a change's put and
    /// del. A target whose sync stopped short of its stream would fuzz
    /// nothing past the start.
    #[test]
    fn the_sync_stream_targets_seed_and_change_land() {
        for seed in &sync_stream_seeds()[..3] {
            let db = synced(seed).expect("the sync reached its stream");
            let c = db.collection("tasks").expect("the schemas made it");
            let ids: Vec<_> = c.store.iter_ids().collect();
            assert_eq!(ids.len(), 2, "rows 2 and 4, cut by {}", seed[0]);
        }
        // An answer's seeds: the schemas made from the fuzzed answer, and
        // a refused stream asked to open again, no row landed.
        for seed in sync_stream_seeds().iter().filter(|s| s[0] >= 0xFC) {
            let db = synced(seed).expect("the sync reached its stream");
            let c = db.collection("tasks").expect("the schemas made it");
            assert_eq!(c.store.iter_ids().count(), 0, "answer {:#x}", seed[0]);
        }
    }

    /// Writes the sealed objects `bucket_records` starts from into
    /// `crates/fennec-fuzz/seeds/bucket_records/`: a seal's nonces are the
    /// system's, so they are made once and kept, each bound to the line of
    /// [`BUCKET_LINE_ID`] under the key `5a…`. Run by hand
    /// (`cargo test -p fennec-fuzz bucket_records_kept -- --ignored`) where
    /// the segment's format or the seal changes.
    /// The kept sealed objects open as the line's, each held to the range
    /// its seed says: a seal changed leaves them refused at their head, and
    /// the fuzzer starting from them reaches no record.
    #[test]
    fn the_kept_sealed_objects_open_as_the_lines() {
        use fennec_archive::bucket_line::names::Name;
        use fennec_archive::bucket_line::read::{checked, Pick};
        let kept = kept_seeds("bucket_records");
        assert!(kept.len() >= 12);
        for seed in kept.iter().filter(|s| s[0] == 7 && s[17] == 1) {
            let first = u64::from_le_bytes(seed[1..9].try_into().unwrap());
            let last = u64::from_le_bytes(seed[9..17].try_into().unwrap());
            let name = Name::Segment { first, gen: 1 };
            let body = &seed[18..];
            let pick = Pick {
                name,
                key: name.key(),
                size: body.len() as u64,
                first,
                last: Some(last),
                short: false,
            };
            let opened = checked(bucket_line(true), &pick, body.to_vec());
            // Seeds of a first change one past the object's are refused.
            let refused = kept.iter().any(|s| {
                s[0] == 7
                    && s[18..] == seed[18..]
                    && u64::from_le_bytes(s[1..9].try_into().unwrap()) < first
            });
            assert_eq!(opened.is_ok(), !refused, "{first}..{last}: {opened:?}");
        }
    }

    /// The `jwt` target's servers take a token of each algorithm, the
    /// fixture's and one it signs, and refuse those naming `crit`; the one
    /// told whom tokens are for takes only a token naming them: seeds every
    /// server refused would reach no claim and no rule.
    #[test]
    fn the_jwt_targets_servers_take_each_algorithm() {
        let (_, tokens) = jwt_fixture();
        let t = |n: &str| tokens.iter().find(|(m, _)| m == n).unwrap().1.clone();
        let lax = jwt_access(false);
        for n in ["alice", "bob", "carol"] {
            assert!(lax.scope(&t(n), JWT_NOW).is_ok(), "{n}");
        }
        for n in ["crit-es256", "crit-rs256", "crit-empty", "es384"] {
            assert!(lax.scope(&t(n), JWT_NOW).is_err(), "{n}");
        }
        let hs = jwt_token(
            br#"{"alg":"HS256","typ":"JWT"}"#,
            br#"{"sub":"alice","exp":4102444800}"#,
            None,
        );
        assert!(lax.scope(&hs, JWT_NOW).is_ok());
        let picky = jwt_access(true);
        assert!(picky.scope(&hs, JWT_NOW).is_err());
        let whom = jwt_token(
            br#"{"alg":"HS256"}"#,
            br#"{"sub":"carol","iss":"https://issuer.example","aud":"notes-api","azp":"web","exp":1800000060}"#,
            None,
        );
        assert!(picky.scope(&whom, JWT_NOW).is_ok());
        for seed in jwt_seeds() {
            jwt(&seed);
        }
    }

    /// Writes the sealed files `sealed` starts from into
    /// `crates/fennec-fuzz/seeds/sealed/`, each after the two bytes saying
    /// where `open_appended_to` stops: whole files of each role, in one
    /// frame, in several and in an empty one; a file appended a frame at a
    /// time, cut inside its last frame and followed by zeros; a head alone;
    /// and versions 2 and 1. A seal's nonces are the system's, so they are
    /// made once and kept. Run by hand (`cargo test -p fennec-fuzz
    /// sealed_kept -- --ignored`) where the seal changes.
    #[test]
    #[ignore]
    fn sealed_kept() {
        use fennec_archive::seal::*;
        let dir = repo().join("crates/fennec-fuzz/seeds/sealed");
        std::fs::create_dir_all(&dir).unwrap();
        let key = sealed_key();
        let b = sealed_bindings();
        let mut files: Vec<(String, u16, Vec<u8>)> = Vec::new();
        for (i, binding) in b.iter().enumerate() {
            let f = seal_whole(key, binding, b"a database's bytes").unwrap();
            files.push((format!("whole-{i}"), 0, f));
        }
        let f = seal_whole_by(key, &b[1], &[7; 30], 8).unwrap();
        files.push(("whole-frames".into(), 16, f));
        files.push((
            "whole-empty".into(),
            0,
            seal_whole(key, &b[0], b"").unwrap(),
        ));
        let mut seg = Vec::new();
        let mut frames = begin(key, &b[1], &mut seg).unwrap();
        for part in [&b"frame one"[..], b"two", b"three"] {
            frames.seal(false, part, &mut seg).unwrap();
        }
        files.push(("appended".into(), 12, seg.clone()));
        files.push(("appended-cut".into(), 9, seg[..seg.len() - 5].to_vec()));
        let mut zeros = seg.clone();
        zeros.extend_from_slice(&[0; 40]);
        files.push(("appended-zeros".into(), 12, zeros));
        let mut head = Vec::new();
        begin(key, &b[2], &mut head).unwrap();
        files.push(("head".into(), 0, head));
        let mut v2 = MAGIC_V2.to_vec();
        v2.extend_from_slice(&[0x22; 16]);
        let mut frames = Frames::v2(key, [0x22; 16]);
        for part in [&b"v2 one"[..], b"v2 two"] {
            frames.seal(false, part, &mut v2).unwrap();
        }
        files.push(("v2-appended".into(), 6, v2));
        let mut v1 = MAGIC_V1.to_vec();
        let mut frames = Frames::v1(key);
        frames.seal(false, b"v1 one", &mut v1).unwrap();
        frames.seal(true, b"v1 last", &mut v1).unwrap();
        files.push(("v1-whole".into(), 0, v1));
        for (name, stop, bytes) in files {
            std::fs::write(dir.join(name), [&stop.to_le_bytes()[..], &bytes].concat()).unwrap();
        }
    }

    /// The kept sealed files open under the target's key as they were made
    /// (`sealed_kept`): a seal changed leaves them refused at their first
    /// frame, and the fuzzer starting from them reaches no frame past it.
    #[test]
    fn the_kept_sealed_files_open() {
        use fennec_archive::seal::*;
        let key = sealed_key();
        let file = |name: &str| {
            let at = repo().join("crates/fennec-fuzz/seeds/sealed").join(name);
            std::fs::read(at).unwrap()[2..].to_vec()
        };
        let b = sealed_bindings();
        for (i, binding) in b.iter().enumerate() {
            let (plain, bound) = open_whole(key, &file(&format!("whole-{i}"))).unwrap();
            assert_eq!(
                (&plain[..], bound.as_ref()),
                (&b"a database's bytes"[..], Some(binding))
            );
        }
        assert_eq!(open_whole(key, &file("whole-frames")).unwrap().0, [7; 30]);
        assert!(open_whole(key, &file("whole-empty")).unwrap().0.is_empty());
        assert_eq!(
            open_whole(key, &file("v1-whole")).unwrap(),
            (b"v1 onev1 last".to_vec(), None)
        );
        for name in ["appended", "appended-zeros"] {
            let a = open_appended(key, &file(name)).unwrap();
            assert_eq!(
                (&a.plain[..], a.next.index()),
                (&b"frame onetwothree"[..], 3)
            );
        }
        assert_eq!(
            open_appended(key, &file("appended-cut")).unwrap().plain,
            b"frame onetwo"
        );
        let head = open_appended(key, &file("head")).unwrap();
        assert!(head.plain.is_empty() && head.binding.as_ref() == Some(&b[2]));
        let v2 = open_appended(key, &file("v2-appended")).unwrap();
        assert_eq!(
            (&v2.plain[..], v2.next.version()),
            (&b"v2 onev2 two"[..], 2)
        );
        let kept = kept_seeds("sealed");
        assert_eq!(kept.len(), 13);
        for seed in sealed_seeds() {
            sealed(&seed);
        }
    }

    #[test]
    #[ignore]
    fn bucket_records_kept() {
        let dir = repo().join("crates/fennec-fuzz/seeds/bucket_records");
        std::fs::create_dir_all(&dir).unwrap();
        for (k, (first, last, bytes)) in bucket_objects(true).into_iter().enumerate() {
            for (j, (f, l)) in [(first, Some(last)), (first, None), (first + 1, Some(last))]
                .into_iter()
                .enumerate()
            {
                let seed = bucket_object_seed(true, f, l, &bytes);
                std::fs::write(dir.join(format!("sealed-{k}-{j}")), seed).unwrap();
            }
        }
    }
    use fennec_core::named::{Args, Binding, Call, Definition, Webhook};
    use fennec_core::query::{Facet, Mark, Pick, MAX_EXPR_DEPTH};

    /// A tree one level past the limit, made as no parser makes one: 513
    /// `not`s over a field, which `Expr::depth` reads as 513.
    fn deep() -> Expr {
        (0..=MAX_EXPR_DEPTH).fold(Expr::Field("n".into()), |e, _| Expr::Not(Box::new(e)))
    }

    /// `create statement s as get c`, changed by `edit`.
    fn named(edit: impl FnOnce(&mut Definition)) -> Statement {
        let mut d = Definition {
            name: "s".into(),
            replace: false,
            params: vec![],
            claims: vec![],
            public: false,
            scans: false,
            comment: None,
            check: None,
            body: vec![Statement::Select(Select {
                collection: "c".into(),
                ..Select::default()
            })],
            block: false,
            text: String::new(),
            after: None,
            schedule: None,
            hook: None,
        };
        edit(&mut d);
        Statement::CreateStatement(Box::new(d))
    }

    fn call(args: Args, claims: Option<Args>) -> Statement {
        Statement::Call(Box::new(Call {
            name: "s".into(),
            args,
            claims,
        }))
    }

    /// A write's pick of one row by a key that is the deep tree.
    fn ordered() -> Option<Box<Pick>> {
        Some(Box::new(Pick {
            order: vec![Sort {
                field: "k".into(),
                asc: true,
                collate: None,
                expr: Some(deep()),
            }],
            limit: Some(Count::N(1)),
            ..Pick::default()
        }))
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_named_statements_check_is_walked() {
        trees_held(&named(|d| d.check = Some(deep())));
    }

    /// Two bodies down: a definition inside a body, which the parser
    /// refuses and the type holds.
    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_named_statements_body_is_walked_as_statements() {
        let del = Statement::Delete {
            collection: "c".into(),
            filter: Some(deep()),
            require: None,
            pick: None,
        };
        let inner = named(|d| d.body.push(del));
        trees_held(&named(|d| d.body.push(inner)));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_bound_statements_condition_is_walked() {
        trees_held(&named(|d| {
            d.after = Some(Box::new(Binding {
                collection: "c".into(),
                events: Binding::SET,
                condition: Some(deep()),
                places: vec![],
            }))
        }));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_webhook_consumers_condition_is_walked() {
        trees_held(&named(|d| {
            d.hook = Some(Box::new(Webhook {
                name: "h".into(),
                condition: Some(deep()),
                sources: vec![],
            }))
        }));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_calls_arguments_by_name_are_walked() {
        trees_held(&call(Args::Named(vec![("a".into(), deep())]), None));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_calls_arguments_by_place_are_walked() {
        trees_held(&call(Args::Placed(vec![deep()], vec![]), None));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_calls_arguments_by_name_after_its_placed_ones_are_walked() {
        let args = Args::Placed(vec![], vec![("a".into(), deep())]);
        trees_held(&call(args, None));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_calls_claims_are_walked() {
        let claims = Args::Named(vec![("sub".into(), deep())]);
        trees_held(&call(Args::None, Some(claims)));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_sets_order_keys_are_walked() {
        trees_held(&Statement::Update {
            collection: "c".into(),
            set: vec![],
            filter: None,
            require: None,
            pick: ordered(),
        });
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_dels_order_keys_are_walked() {
        trees_held(&Statement::Delete {
            collection: "c".into(),
            filter: None,
            require: None,
            pick: ordered(),
        });
    }

    /// A `put` picks no rows, and its pick holds no key; the type could.
    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_puts_order_keys_are_walked() {
        trees_held(&Statement::Put {
            collection: "c".into(),
            docs: vec![],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: ordered(),
        });
    }

    // The places #781's walk took, each held as the ones it left out are.

    fn put(docs: Vec<Vec<(String, Expr)>>, else_set: Option<Vec<(String, Expr)>>) -> Statement {
        Statement::Put {
            collection: "c".into(),
            docs,
            docs_param: None,
            insert: false,
            if_absent: else_set.is_some(),
            else_set,
            require: None,
            pick: None,
        }
    }

    fn update(set: Vec<(String, Expr)>, filter: Option<Expr>) -> Statement {
        Statement::Update {
            collection: "c".into(),
            set,
            filter,
            require: None,
            pick: None,
        }
    }

    /// `get c where` the deep tree.
    fn deep_get() -> Select {
        Select {
            collection: "c".into(),
            filter: Some(deep()),
            ..Select::default()
        }
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_gets_trees_are_walked() {
        trees_held(&Statement::Select(deep_get()));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn an_explains_trees_are_walked() {
        trees_held(&Statement::Explain(deep_get()));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_puts_values_are_walked() {
        trees_held(&put(vec![vec![("a".into(), deep())]], None));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_puts_else_set_is_walked() {
        trees_held(&put(vec![vec![]], Some(vec![("a".into(), deep())])));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_sets_values_are_walked() {
        trees_held(&update(vec![("a".into(), deep())], None));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_sets_filter_is_walked() {
        trees_held(&update(vec![], Some(deep())));
    }

    #[test]
    #[should_panic(expected = "a tree 513 levels deep")]
    fn a_dels_filter_is_walked() {
        trees_held(&Statement::Delete {
            collection: "c".into(),
            filter: Some(deep()),
            require: None,
            pick: None,
        });
    }

    /// A select holding a tree of its own in every place one sits: the walk
    /// meets each once, and `Select::each_tree`, which `Expr::depth`
    /// measures an inner `get` by, the same ones -- else `select_roots`
    /// says so. And a tree at the limit in every place is held.
    #[test]
    fn a_selects_every_tree_is_one_each_tree_meets() {
        let held = (1..MAX_EXPR_DEPTH).fold(Expr::Field("n".into()), |e, _| Expr::Not(Box::new(e)));
        assert_eq!(held.depth(), MAX_EXPR_DEPTH - 1);
        let t = || Expr::Not(Box::new(held.clone()));
        let key = || Sort {
            field: "k".into(),
            asc: true,
            collate: None,
            expr: Some(t()),
        };
        let item = || Column {
            expr: t(),
            name: "i".into(),
        };
        let sel = Select {
            collection: "c".into(),
            filter: Some(t()),
            near: Some(Near {
                field: "v".into(),
                vector: t(),
                ef: None,
                exact: false,
                metric: None,
            }),
            matcher: Some(Match {
                field: "t".into(),
                query: t(),
                within: false,
                fuzzy: 0,
                prefix: false,
            }),
            rerank: Some(Rerank {
                field: "v".into(),
                vector: t(),
                candidates: None,
            }),
            order: vec![key()],
            lookup: Some(Lookup {
                aggregate: vec![item()],
                group: vec![t()],
                having: Some(t()),
                filter: Some(t()),
                order: vec![key()],
                next: Some(Box::new(Lookup {
                    filter: Some(t()),
                    ..Lookup::default()
                })),
                ..Lookup::default()
            }),
            aggregate: vec![item()],
            group: vec![t()],
            having: Some(t()),
            computed: vec![item()],
            marks: vec![Mark {
                field: "t".into(),
                snippet: None,
                args: vec![t()],
            }],
            facets: vec![Facet {
                field: "f".into(),
                top: None,
                ranges: None,
                disjunctive: true,
                rest: Some(Some(t())),
            }],
            ..Select::default()
        };
        let mut met = 0;
        select_roots(&sel, &mut |e| {
            assert_eq!(e.depth(), MAX_EXPR_DEPTH);
            met += 1;
        });
        assert_eq!(met, 17);
        trees_held(&Statement::Select(sel));
    }
}
