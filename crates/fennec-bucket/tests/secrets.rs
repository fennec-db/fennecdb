//! No secret leaves the client but in a signature: the secret key and the
//! session token, made of marker bytes, are run through every path that
//! makes an error or a log line -- a signature refused (whose AWS answer
//! echoes the string signed and the canonical request, which carry the
//! token), a token refused, a key unknown, a clock corrected, throttling
//! given up on, a hostile answer, a dial refused -- and neither marker is
//! in any error's text or `Debug`, any log line, or the client's own
//! `Debug` (docs/design/crates.md#the-bucket-client).

use crate::{bucket_with, Lines};
use fennec_bucket::stand_in::{Act, Fault, Hostile, Key, StandIn, When};
use fennec_bucket::Bucket;
use fennec_http::crypto::Secret;
use fennec_http::objects::Objects;
use std::io;
use std::time::Duration;

const SECRET: &str = "SECRETMARKERSECRETMARKER0123456789abcdef";
const TOKEN: &str = "TOKENMARKERTOKENMARKER/+=0123456789";

fn key(secret: &str, token: Option<&str>) -> Key {
    Key {
        access: "AKIDMARKED".into(),
        secret: Secret::from(secret),
        token: token.map(Secret::from),
    }
}

fn clean(what: &str, text: &str) {
    for marker in [SECRET, TOKEN, "SECRETMARKER", "TOKENMARKER"] {
        assert!(!text.contains(marker), "{what} carries a secret: {text}");
    }
}

fn clean_err(what: &str, e: &io::Error) {
    clean(what, &e.to_string());
    clean(what, &format!("{e:?}"));
}

fn clean_lines(lines: &Lines) {
    for l in lines.lock().unwrap().iter() {
        clean("a log line", l);
    }
}

/// Every error path, run with a secret and a token of marker bytes.
#[test]
fn neither_the_secret_nor_the_token_reaches_an_error_or_a_log_line() {
    let s = StandIn::start(&["bucket"], vec![key(SECRET, Some(TOKEN))]).unwrap();
    let mut seen_codes = Vec::new();
    // The secret the stand-in does not take: SignatureDoesNotMatch, which
    // echoes the canonical request -- the token's header in it.
    let wrong = format!("{SECRET}-wrong");
    let (b, lines) = bucket_with(&s, "s3://bucket/p", &key(&wrong, Some(TOKEN)));
    let e = b.create("k", b"x").unwrap_err();
    assert!(e.to_string().contains("403 SignatureDoesNotMatch"), "{e}");
    assert!(
        !e.to_string().contains("StringToSign") && !e.to_string().contains("x-amz-security-token"),
        "{e}"
    );
    clean_err("SignatureDoesNotMatch", &e);
    clean_lines(&lines);
    clean("the bucket's Debug", &format!("{b:?}"));
    seen_codes.push("SignatureDoesNotMatch");
    // A token refused.
    let (b, lines) = bucket_with(&s, "s3://bucket/p", &key(SECRET, Some("TOKENMARKER-other")));
    let e = b.exists("k").unwrap_err();
    clean_err("a HEAD refused", &e);
    let e = b.create("k", b"x").unwrap_err();
    assert!(e.to_string().contains("InvalidToken"), "{e}");
    clean_err("InvalidToken", &e);
    clean_lines(&lines);
    seen_codes.push("InvalidToken");
    // The right pair, through every other path.
    let (b, lines) = bucket_with(&s, "s3://bucket/p", &key(SECRET, Some(TOKEN)));
    let b = b.patience(Duration::from_millis(200));
    s.clock_ahead(4000);
    b.create("k", b"x").unwrap();
    s.clock_ahead(0);
    s.fault(Fault {
        when: When::any(),
        act: Act::Status(503, "SlowDown"),
        times: None,
    });
    clean_err("throttling given up on", &b.create("j", b"x").unwrap_err());
    clean_err(
        "a GET given up on",
        &b.get("k", 9, &mut Vec::new()).unwrap_err(),
    );
    s.clear();
    s.page(2);
    for k in ["k2", "k3"] {
        b.create(k, b"x").unwrap();
    }
    for hostile in [
        Hostile::OutOfOrder,
        Hostile::Outside,
        Hostile::SamePage,
        Hostile::Endless,
    ] {
        let on = match hostile {
            Hostile::SamePage => When::method("GET").query("continuation-token"),
            _ => When::method("GET").query("list-type"),
        };
        s.next(on, Act::Listing(hostile), 1);
        let e = b.list("", "", &mut |_, _| true).unwrap_err();
        clean_err("a hostile listing", &e);
    }
    s.next(When::method("PUT"), Act::Status(501, "NotImplemented"), 1);
    clean_err("the probe refused", &b.probe().unwrap_err());
    s.ignore_if_none_match(true);
    clean_err("the probe refused", &b.probe().unwrap_err());
    clean_err("a key refused", &b.create("", b"x").unwrap_err());
    clean_lines(&lines);
    assert!(
        !lines.lock().unwrap().is_empty(),
        "the clock's line was said"
    );
    // A dial refused: an endpoint nothing listens on.
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let creds = fennec_bucket::Credentials::new(
        "AKIDMARKED",
        Secret::from(SECRET),
        Some(Secret::from(TOKEN)),
    )
    .unwrap();
    clean("Credentials' Debug", &format!("{creds:?}"));
    let b = Bucket::with(
        &fennec_bucket::Address::parse("s3://bucket").unwrap(),
        Some(&format!("http://127.0.0.1:{port}")),
        None,
        creds,
    )
    .unwrap()
    .backoff(Duration::from_millis(1), Duration::from_millis(5))
    .patience(Duration::from_millis(50));
    clean_err("a dial refused", &b.create("k", b"x").unwrap_err());
    // A start refused: a token over plain HTTP to another machine.
    let creds = fennec_bucket::Credentials::new(
        "AKIDMARKED",
        Secret::from(SECRET),
        Some(Secret::from(TOKEN)),
    )
    .unwrap();
    let e = Bucket::with(
        &fennec_bucket::Address::parse("s3://bucket").unwrap(),
        Some("http://192.0.2.1:9000"),
        None,
        creds,
    )
    .unwrap_err();
    clean("a start refused", &e);
    assert_eq!(seen_codes.len(), 2);
}
