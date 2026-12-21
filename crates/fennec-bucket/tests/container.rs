//! The container's credentials (ECS, Fargate) against a stand-in of its
//! endpoint: the pair it answers signs, asked again once within five
//! minutes of its expiry and not before; a hostile, failing or silent
//! endpoint refused within its one bound, with nothing written; a token
//! file read again at every fetch, and one that cannot go in a header
//! asking nothing; and no secret it gave -- nor its token or its path --
//! in an error, a log line or a `Debug`
//! (docs/design/crates.md#the-bucket-client).

use crate::Lines;
use fennec_bucket::container::{Endpoint, TOKEN_FILE_MOST};
use fennec_bucket::stand_in::{Act, Key, StandIn, When};
use fennec_bucket::{Address, Bucket, Source};
use fennec_http::crypto::Secret;
use fennec_http::objects::Objects;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SECRET_A: &str = "SECRETMARKER-first-0123456789";
const SECRET_B: &str = "SECRETMARKER-second-0123456789";
const TOKEN_A: &str = "TOKENMARKER-first";
const TOKEN_B: &str = "TOKENMARKER-second";
const AUTH: &str = "AUTHMARKER-container-token";
const PATH: &str = "/v2/credentials/PATHMARKER";

/// What the endpoint answers a request with.
enum Reply {
    Raw(Vec<u8>),
    /// The connection held open, nothing said.
    Silent,
    /// The head, then a byte of the body every 50 ms.
    Trickle(Vec<u8>),
    /// The whole answer, once this long has passed since the request.
    Late(Duration, Vec<u8>),
}

/// A stand-in of the container agent: each request's head kept, each
/// answered with the next reply (the last again once they run out).
struct Agent {
    port: u16,
    heads: Arc<Mutex<Vec<String>>>,
    replies: Arc<Mutex<VecDeque<Arc<Reply>>>>,
    stop: Arc<AtomicBool>,
}

impl Agent {
    fn start(replies: Vec<Reply>) -> Agent {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let a = Agent {
            port,
            heads: Arc::default(),
            replies: Arc::new(Mutex::new(replies.into_iter().map(Arc::new).collect())),
            stop: Arc::default(),
        };
        let (heads, queue, stop) = (
            Arc::clone(&a.heads),
            Arc::clone(&a.replies),
            Arc::clone(&a.stop),
        );
        std::thread::spawn(move || {
            for c in l.incoming() {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(mut c) = c else { continue };
                let reply = {
                    let mut q = queue.lock().unwrap();
                    match q.len() {
                        0 => continue,
                        1 => Arc::clone(&q[0]),
                        _ => q.pop_front().unwrap(),
                    }
                };
                let (heads, stop) = (Arc::clone(&heads), Arc::clone(&stop));
                std::thread::spawn(move || {
                    let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut got = Vec::new();
                    let mut b = [0u8; 1];
                    while !got.ends_with(b"\r\n\r\n") && got.len() < 16 << 10 {
                        match c.read(&mut b) {
                            Ok(1) => got.push(b[0]),
                            _ => return,
                        }
                    }
                    heads
                        .lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&got).into_owned());
                    match &*reply {
                        Reply::Raw(r) => {
                            let _ = c.write_all(r);
                        }
                        Reply::Silent => {
                            while !stop.load(Ordering::SeqCst) {
                                std::thread::sleep(Duration::from_millis(20));
                            }
                        }
                        Reply::Late(after, r) => {
                            std::thread::sleep(*after);
                            let _ = c.write_all(r);
                        }
                        Reply::Trickle(r) => {
                            for byte in r {
                                if stop.load(Ordering::SeqCst)
                                    || c.write_all(std::slice::from_ref(byte)).is_err()
                                {
                                    return;
                                }
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        }
                    }
                });
            }
        });
        a
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().unwrap().clone()
    }

    fn answer(&self, replies: Vec<Reply>) {
        *self.replies.lock().unwrap() = replies.into_iter().map(Arc::new).collect();
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// `2026-12-13T21:05:31Z` of `secs`, from SigV4's stamp.
fn iso(secs: i64) -> String {
    let s = fennec_bucket::sign::stamp(secs);
    let s = std::str::from_utf8(&s).unwrap();
    format!(
        "{}-{}-{}T{}:{}:{}Z",
        &s[0..4],
        &s[4..6],
        &s[6..8],
        &s[9..11],
        &s[11..13],
        &s[13..15]
    )
}

fn ok(body: &str) -> Reply {
    Reply::Raw(
        format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes(),
    )
}

fn pair(access: &str, secret: &str, token: &str, expires_in: i64) -> Reply {
    ok(&format!(
        r#"{{"RoleArn":"arn:aws:iam::123456789012:role/task","AccessKeyId":"{access}","SecretAccessKey":"{secret}","Token":"{token}","Expiration":"{}"}}"#,
        iso(now() + expires_in)
    ))
}

/// `r`'s bytes, answered once `after` has passed since the request.
fn late(after: Duration, r: Reply) -> Reply {
    match r {
        Reply::Raw(bytes) => Reply::Late(after, bytes),
        _ => panic!("a late answer is a whole one"),
    }
}

fn key(access: &str, secret: &str, token: &str) -> Key {
    Key {
        access: access.into(),
        secret: Secret::from(secret),
        token: Some(Secret::from(token)),
    }
}

/// A bucket of `s` signed with what `agent` answers, its fetch bounded by
/// `within`, its lines kept.
fn bucket(s: &StandIn, agent: &Agent, within: Duration) -> (Bucket, Lines) {
    bucket_filed(s, agent, within, None)
}

/// As [`bucket`], and `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE` naming
/// `file` where one is given, `AWS_CONTAINER_AUTHORIZATION_TOKEN` set
/// beside it.
fn bucket_filed(
    s: &StandIn,
    agent: &Agent,
    within: Duration,
    file: Option<&Path>,
) -> (Bucket, Lines) {
    let url = format!("http://127.0.0.1:{}{PATH}", agent.port);
    let env = |n: &str| match n {
        "AWS_CONTAINER_CREDENTIALS_FULL_URI" => Some(url.clone()),
        "AWS_CONTAINER_AUTHORIZATION_TOKEN" => Some(AUTH.to_string()),
        "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE" => file.map(|f| f.display().to_string()),
        _ => None,
    };
    let Source::Container(e) = Source::from_env(&env).unwrap() else {
        panic!("no key pair is set: the container's endpoint is read");
    };
    let lines: Lines = Arc::default();
    let kept = Arc::clone(&lines);
    let b = Bucket::from_source(
        &Address::parse("s3://bucket/p").unwrap(),
        Some(&s.url()),
        None,
        Source::Container(e.within(within)),
    )
    .unwrap()
    .backoff(Duration::from_millis(5), Duration::from_millis(40))
    .patience(Duration::from_secs(2))
    .logging(move |l| kept.lock().unwrap().push(l.to_string()));
    (b, lines)
}

fn clean(what: &str, text: &str) {
    for marker in ["SECRETMARKER", "TOKENMARKER", "AUTHMARKER", "PATHMARKER"] {
        assert!(!text.contains(marker), "{what} carries a secret: {text}");
    }
}

fn clean_err(what: &str, e: &io::Error) {
    clean(what, &e.to_string());
    clean(what, &format!("{e:?}"));
}

#[test]
fn a_containers_pair_signs_and_is_fetched_again_within_five_minutes_of_its_expiry() {
    let s = StandIn::start(
        &["bucket"],
        vec![
            key("ASIAFIRST", SECRET_A, TOKEN_A),
            key("ASIASECOND", SECRET_B, TOKEN_B),
        ],
    )
    .unwrap();
    // The first pair expires in two minutes: within five, so the next
    // request asks again; the second in an hour.
    let agent = Agent::start(vec![
        pair("ASIAFIRST", SECRET_A, TOKEN_A, 120),
        pair("ASIASECOND", SECRET_B, TOKEN_B, 3600),
    ]);
    let (b, lines) = bucket(&s, &agent, Duration::from_secs(5));
    let signed = |s: &StandIn| s.seen().last().unwrap().access.clone();
    b.create("one", b"1").unwrap();
    assert_eq!(signed(&s), "ASIAFIRST");
    assert_eq!(agent.heads().len(), 1);
    b.create("two", b"2").unwrap();
    assert_eq!(signed(&s), "ASIASECOND", "fetched again before it expired");
    assert_eq!(agent.heads().len(), 2);
    // An hour left: not asked again.
    for k in ["three", "four"] {
        b.create(k, b"x").unwrap();
    }
    assert_eq!(signed(&s), "ASIASECOND");
    assert_eq!(agent.heads().len(), 2);
    for h in agent.heads() {
        assert!(h.starts_with(&format!("GET {PATH} HTTP/1.1\r\n")), "{h}");
        assert!(h.contains(&format!("authorization: {AUTH}\r\n")), "{h}");
    }
    for l in lines.lock().unwrap().iter() {
        clean("a log line", l);
    }
    clean("the bucket's Debug", &format!("{b:?}"));
}

#[test]
fn a_hostile_failing_or_silent_endpoint_is_refused_within_its_bound() {
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", SECRET_A, TOKEN_A)]).unwrap();
    let long = format!(r#"{{"x":"{}"}}"#, "a".repeat(20 << 10));
    let cases: Vec<(&str, Reply)> = vec![
        (
            "a 500",
            Reply::Raw(
                b"HTTP/1.1 500 Internal\r\ncontent-length: 25\r\n\r\nSECRETMARKER in the body"
                    .to_vec(),
            ),
        ),
        ("an answer past its size", ok(&long)),
        ("no JSON", ok("SECRETMARKER")),
        (
            "no secret",
            ok(&format!(
                r#"{{"AccessKeyId":"ASIAFIRST","Expiration":"{}"}}"#,
                iso(now() + 3600)
            )),
        ),
        (
            "a secret given twice",
            ok(&format!(
                r#"{{"AccessKeyId":"ASIAFIRST","SecretAccessKey":"{SECRET_A}","SecretAccessKey":"{SECRET_B}","Expiration":"{}"}}"#,
                iso(now() + 3600)
            )),
        ),
        ("expired", pair("ASIAFIRST", SECRET_A, TOKEN_A, -60)),
        (
            "a body with no length",
            Reply::Raw(
                format!("HTTP/1.1 200 OK\r\n\r\n{{\"SecretAccessKey\":\"{SECRET_A}\"}}")
                    .into_bytes(),
            ),
        ),
        ("silent", Reply::Silent),
        (
            "a trickle",
            Reply::Trickle(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}".to_vec()),
        ),
    ];
    let within = Duration::from_millis(300);
    for (what, reply) in cases {
        let agent = Agent::start(vec![reply]);
        let (b, lines) = bucket(&s, &agent, within);
        let began = Instant::now();
        let e = b.create(what, b"x").unwrap_err();
        let took = began.elapsed();
        // The bound is the property: one fetch, never tried again inside
        // the request, cut at its bound however the endpoint trickles.
        assert!(took < Duration::from_secs(3), "{what}: {took:?}");
        assert!(
            e.to_string()
                .contains("the container's credentials at 127.0.0.1"),
            "{what}: {e}"
        );
        clean_err(what, &e);
        assert_eq!(agent.heads().len(), 1, "{what}: asked once");
        // The next request within ten seconds of the failure is refused
        // at once, asking nothing.
        let e = b.exists("k").unwrap_err();
        clean_err(what, &e);
        assert_eq!(agent.heads().len(), 1, "{what}: not asked again yet");
        for l in lines.lock().unwrap().iter() {
            clean("a log line", l);
        }
        assert!(
            s.seen().iter().all(|r| r.key != format!("p/{what}")),
            "{what}"
        );
    }
    assert!(s.keys("bucket").is_empty(), "nothing was written");
}

#[test]
fn no_secret_the_container_gave_reaches_an_error_or_a_log_line() {
    // A pair the store does not take: its SignatureDoesNotMatch echoes the
    // canonical request, which carries the token's header.
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", "another", TOKEN_A)]).unwrap();
    let agent = Agent::start(vec![pair("ASIAFIRST", SECRET_A, TOKEN_A, 3600)]);
    let (b, lines) = bucket(&s, &agent, Duration::from_secs(5));
    let e = b.create("k", b"x").unwrap_err();
    assert!(e.to_string().contains("SignatureDoesNotMatch"), "{e}");
    clean_err("SignatureDoesNotMatch", &e);
    clean_err(
        "a GET refused",
        &b.get("k", 9, &mut Vec::new()).unwrap_err(),
    );
    // The endpoint failing while the pair held has an hour left is not
    // asked: the pair signs on.
    agent.answer(vec![Reply::Raw(
        b"HTTP/1.1 503 x\r\ncontent-length: 0\r\n\r\n".to_vec(),
    )]);
    clean_err("a HEAD refused", &b.exists("k").unwrap_err());
    for l in lines.lock().unwrap().iter() {
        clean("a log line", l);
    }
    clean("the bucket's Debug", &format!("{b:?}"));
    // An endpoint over plain HTTP to another machine is refused by the
    // variable's name, the path never said.
    let env = |n: &str| match n {
        "AWS_CONTAINER_CREDENTIALS_FULL_URI" => Some(format!("http://192.0.2.1{PATH}")),
        "AWS_CONTAINER_AUTHORIZATION_TOKEN" => Some(AUTH.to_string()),
        _ => None,
    };
    let e = Endpoint::from_env(&env).unwrap_err();
    clean("a start refused", &e);
    assert!(e.contains("AWS_CONTAINER_CREDENTIALS_FULL_URI"), "{e}");
}

/// A directory of the test's own, taken away as it drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Scratch {
        let d = std::env::temp_dir().join(format!(
            "fennec-bucket-{what}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&d).unwrap();
        Scratch(d)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// EKS Pod Identity names its token by a file the kubelet rotates in
/// place: each fetch sends what the file holds then, its line's end taken
/// off, and never `AWS_CONTAINER_AUTHORIZATION_TOKEN` beside it (the AWS
/// SDKs' order). Mutation: the file read once, at the start -- the second
/// fetch sends the first token; or not read at all -- the variable's
/// token is sent, and the agent of EKS refuses it.
#[test]
fn a_token_file_is_read_again_at_every_fetch() {
    let s = StandIn::start(
        &["bucket"],
        vec![
            key("ASIAFIRST", SECRET_A, TOKEN_A),
            key("ASIASECOND", SECRET_B, TOKEN_B),
        ],
    )
    .unwrap();
    // The first pair is due at once (it expires within five minutes), so
    // the second create fetches again.
    let agent = Agent::start(vec![
        pair("ASIAFIRST", SECRET_A, TOKEN_A, 120),
        pair("ASIASECOND", SECRET_B, TOKEN_B, 3600),
    ]);
    let dir = Scratch::new("token");
    let file = dir.0.join("eks-pod-identity-token");
    std::fs::write(&file, "AUTHMARKER-file-one\n").unwrap();
    let (b, lines) = bucket_filed(&s, &agent, Duration::from_secs(5), Some(&file));
    b.create("one", b"1").unwrap();
    std::fs::write(&file, "AUTHMARKER-file-two").unwrap();
    b.create("two", b"2").unwrap();
    let heads = agent.heads();
    assert_eq!(heads.len(), 2);
    for (h, token) in heads
        .iter()
        .zip(["AUTHMARKER-file-one", "AUTHMARKER-file-two"])
    {
        assert!(
            h.contains(&format!("\r\nauthorization: {token}\r\n")),
            "{h}"
        );
        assert!(!h.contains(AUTH), "{h}");
    }
    for l in lines.lock().unwrap().iter() {
        clean("a log line", l);
    }
    clean("the bucket's Debug", &format!("{b:?}"));
}

/// A token file that cannot go in a header -- missing, empty, a line's
/// end inside it that would begin another field, past its bound, a byte
/// that is no text -- fails the fetch before anything is sent, named by
/// its variable and never by a byte of it. Mutation: the file's bytes not
/// held to a header's -- the agent is sent a field the file made.
#[test]
fn a_token_file_that_cannot_be_sent_asks_nothing() {
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", SECRET_A, TOKEN_A)]).unwrap();
    let dir = Scratch::new("tokens");
    let cases: Vec<(&str, Option<Vec<u8>>)> = vec![
        ("missing", None),
        ("empty", Some(b" \n\n".to_vec())),
        (
            "a line's end inside",
            Some(b"AUTHMARKER-a\r\nx-injected: AUTHMARKER-b".to_vec()),
        ),
        (
            "past its bound",
            Some([b"AUTHMARKER".as_slice(), &[b'a'; TOKEN_FILE_MOST]].concat()),
        ),
        ("no text", Some(b"AUTHMARKER\x00\xff".to_vec())),
    ];
    for (what, body) in cases {
        let file = dir.0.join(what.replace(' ', "-"));
        if let Some(b) = &body {
            std::fs::write(&file, b).unwrap();
        }
        let agent = Agent::start(vec![pair("ASIAFIRST", SECRET_A, TOKEN_A, 3600)]);
        let (b, lines) = bucket_filed(&s, &agent, Duration::from_secs(5), Some(&file));
        let e = b.create(what, b"x").unwrap_err();
        assert!(
            e.to_string()
                .contains("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE"),
            "{what}: {e}"
        );
        clean_err(what, &e);
        assert!(agent.heads().is_empty(), "{what}: {:?}", agent.heads());
        for l in lines.lock().unwrap().iter() {
            clean("a log line", l);
        }
    }
    assert!(s.keys("bucket").is_empty(), "nothing was written");
}

/// A pair that expires while its fetch is out is judged by the time the
/// answer came: refused as expired, nothing sent with it. Read before the
/// fetch, the clock took it as good, and the store refused the call it
/// signed (an outside review, 20 December 2026). Mutation: the clock read
/// once, before the fetch.
#[test]
fn a_pair_that_expired_while_it_was_fetched_is_refused() {
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", SECRET_A, TOKEN_A)]).unwrap();
    let agent = Agent::start(vec![late(
        Duration::from_millis(2500),
        pair("ASIAFIRST", SECRET_A, TOKEN_A, 1),
    )]);
    let (b, _lines) = bucket(&s, &agent, Duration::from_secs(5));
    let e = b.create("k", b"v").unwrap_err();
    assert!(e.to_string().contains("a pair that expired"), "{e}");
    assert!(s.seen().is_empty(), "nothing is sent with it");
    clean_err("the refusal", &e);
}

/// A call's patience counts its wait for credentials: a fetch longer than
/// the patience sends nothing, a write's or a read's -- where begun after
/// the fetch the tries went on for a patience more, and begun before it
/// the first try still went out past it -- past what `root::SETTLED` sums
/// for a put gated before it (an outside review, 20 December 2026, and its
/// second round). Mutations: `Tries::new` after `credentials`; a first try
/// not held to the patience, in `request` or in `get`.
#[test]
fn a_calls_patience_counts_its_wait_for_credentials() {
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", SECRET_A, TOKEN_A)]).unwrap();
    s.next(When::any(), Act::Status(503, "SlowDown"), 10_000);
    for read in [false, true] {
        let agent = Agent::start(vec![late(
            Duration::from_millis(2500),
            pair("ASIAFIRST", SECRET_A, TOKEN_A, 3600),
        )]);
        // A patience of 2 s, a fetch of 2.5 s.
        let (b, _lines) = bucket(&s, &agent, Duration::from_secs(5));
        let e = match read {
            false => b.create("k", b"v").unwrap_err(),
            true => b.get("k", 1 << 20, &mut Vec::new()).unwrap_err(),
        };
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
        assert!(e.to_string().contains("nothing was sent"), "{e}");
        assert!(s.seen().is_empty(), "a try went out past the patience");
        clean_err("the refusal", &e);
    }
}

/// Plain HTTP to the name `localhost` is dialed only at the loopback
/// addresses its lookup gives, by the bucket and by the container's fetch:
/// a name mapped elsewhere is refused before a byte -- or a session
/// token -- is sent. Taken by its text alone, it was dialed wherever the
/// name led (an outside review, 20 December 2026). Mutation: either dial
/// told nothing of `localhost`.
#[test]
fn localhost_is_reached_only_on_this_machine() {
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", SECRET_A, TOKEN_A)]).unwrap();
    let away = |port: u16| -> std::net::SocketAddr { format!("10.0.0.1:{port}").parse().unwrap() };
    let store = s.addr().port();
    fennec_http::dial::stand_in(&format!("localhost:{store}"), move || Ok(vec![away(store)]));
    let creds = fennec_bucket::Credentials::new(
        "ASIAFIRST",
        Secret::from(SECRET_A),
        Some(Secret::from(TOKEN_A)),
    )
    .unwrap();
    let b = Bucket::with(
        &Address::parse("s3://bucket/p").unwrap(),
        Some(&format!("http://localhost:{store}")),
        None,
        creds,
    )
    .unwrap()
    .patience(Duration::from_secs(2));
    let e = b.create("k", b"v").unwrap_err();
    assert!(e.to_string().contains("10.0.0.1"), "{e}");
    assert!(s.seen().is_empty());
    clean_err("the bucket's refusal", &e);

    let agent = Agent::start(vec![pair("ASIAFIRST", SECRET_A, TOKEN_A, 3600)]);
    let port = agent.port;
    fennec_http::dial::stand_in(&format!("localhost:{port}"), move || Ok(vec![away(port)]));
    let url = format!("http://localhost:{port}{PATH}");
    let env = |n: &str| match n {
        "AWS_CONTAINER_CREDENTIALS_FULL_URI" => Some(url.clone()),
        "AWS_CONTAINER_AUTHORIZATION_TOKEN" => Some(AUTH.to_string()),
        _ => None,
    };
    let Source::Container(e) = Source::from_env(&env).unwrap() else {
        panic!("no key pair is set: the container's endpoint is read");
    };
    let e = e.fetch().unwrap_err();
    assert!(e.to_string().contains("10.0.0.1"), "{e}");
    assert!(agent.heads().is_empty(), "nothing asked of the agent");
    clean_err("the fetch's refusal", &e);
}

/// Credentials that lapse in the middle of an upload in parts while their
/// endpoint fails: a part refused for want of them, and the abort after
/// it too, said in the log with its own error, the upload left for a
/// line's next sweep or a lifecycle rule. Dropped unsaid until an outside
/// review (20 December 2026). Mutation: the abort's error dropped.
#[test]
fn credentials_lapsing_mid_upload_leave_it_said() {
    let s = StandIn::start(&["bucket"], vec![key("ASIAFIRST", SECRET_A, TOKEN_A)]).unwrap();
    let failing = Reply::Raw(
        b"HTTP/1.1 500 Internal Server Error\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            .to_vec(),
    );
    let t0 = now();
    let agent = Agent::start(vec![pair("ASIAFIRST", SECRET_A, TOKEN_A, 2), failing]);
    let (b, lines) = bucket(&s, &agent, Duration::from_secs(5));
    let part = fennec_bucket::PART_MIN as usize;
    let e = b
        .create_with("img/1", part as u64 + 1, &mut |w| {
            w.write_all(&vec![7u8; part])?;
            // The pair's end, at t0 + 2 or t0 + 3, passes before the last
            // part is put.
            while now() <= t0 + 3 {
                std::thread::sleep(Duration::from_millis(50));
            }
            w.write_all(&[7])
        })
        .unwrap_err();
    assert!(e.to_string().contains("no credentials to sign with"), "{e}");
    assert_eq!(s.uploads().len(), 1, "the upload is left");
    let lines = lines.lock().unwrap();
    assert!(
        lines.iter().any(
            |l| l.contains("img/1: its upload in parts was left in progress")
                && l.contains("no credentials to sign with")
        ),
        "{lines:?}"
    );
    for l in lines.iter() {
        clean("a line", l);
    }
}
