//! The stand-in S3 server as a process of its own, for the shell's tests
//! and a docs page's dry run: `cargo run -p fennec-bucket --features
//! stand-in --example stand_in [bucket...]`. It listens on port 0 of the
//! loopback address and says where on stderr (`listening on:
//! http://<address>`), takes requests signed by the key pair in
//! `AWS_ACCESS_KEY_ID` and `AWS_SECRET_ACCESS_KEY` (and
//! `AWS_SESSION_TOKEN`, when set), and serves the buckets named, `bucket`
//! when none is, until it is stopped.

use fennec_bucket::stand_in::{Key, StandIn};
use fennec_http::crypto::Secret;

fn main() {
    let set = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let (Some(access), Some(secret)) = (set("AWS_ACCESS_KEY_ID"), set("AWS_SECRET_ACCESS_KEY"))
    else {
        eprintln!(
            "stand_in: set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY to the key pair it takes"
        );
        std::process::exit(2);
    };
    let key = Key {
        access,
        secret: Secret::from(secret),
        token: set("AWS_SESSION_TOKEN").map(Secret::from),
    };
    let mut buckets: Vec<String> = std::env::args().skip(1).collect();
    if buckets.is_empty() {
        buckets.push("bucket".into());
    }
    let names: Vec<&str> = buckets.iter().map(String::as_str).collect();
    let s = match StandIn::start(&names, vec![key]) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("stand_in: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("listening on: {}", s.url());
    loop {
        std::thread::park();
    }
}
