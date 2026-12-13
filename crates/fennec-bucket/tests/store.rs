//! The client against a real store, where one is named: run by hand with
//! `cargo test -p fennec-bucket --test all store:: -- --ignored`, with
//! `FENNEC_BUCKET_URL` (`s3://bucket/prefix`, a prefix of the test's own),
//! `FENNEC_BUCKET_ENDPOINT` for a store other than AWS, and the `AWS_*`
//! variables a server reads. Every key it makes it deletes.

use fennec_bucket::Bucket;
use fennec_http::objects::{Created, Objects};
use std::io::Write;

fn named() -> Bucket {
    let url = std::env::var("FENNEC_BUCKET_URL").expect("FENNEC_BUCKET_URL names the bucket");
    let endpoint = std::env::var("FENNEC_BUCKET_ENDPOINT").ok();
    Bucket::open(&url, endpoint.as_deref(), &|n| std::env::var(n).ok()).unwrap()
}

#[test]
#[ignore = "needs a store: FENNEC_BUCKET_URL, FENNEC_BUCKET_ENDPOINT and the AWS_* variables"]
fn every_call_against_a_real_store() {
    let b = named();
    b.probe().unwrap();
    // Created once, never overwritten.
    assert_eq!(b.create("t/a", b"one").unwrap(), Created::Created);
    assert_eq!(b.create("t/a", b"one").unwrap(), Created::Ours);
    assert_eq!(b.create("t/a", b"two").unwrap(), Created::Theirs);
    let mut out = Vec::new();
    assert_eq!(b.get("t/a", 3, &mut out).unwrap(), 3);
    assert_eq!(out, b"one");
    assert!(b.get("t/a", 2, &mut Vec::new()).is_err());
    assert!(b.exists("t/a").unwrap());
    assert!(!b.exists("t/none").unwrap());
    assert_eq!(
        b.get("t/none", 9, &mut Vec::new()).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    for k in ["t/c", "t/b", "t/d"] {
        b.create(k, k.as_bytes()).unwrap();
    }
    let mut keys = Vec::new();
    b.list("t/", "", &mut |k, n| {
        keys.push((k.to_string(), n));
        true
    })
    .unwrap();
    assert_eq!(
        keys,
        [("t/a", 3), ("t/b", 3), ("t/c", 3), ("t/d", 3)].map(|(k, n)| (k.to_string(), n))
    );
    let mut after = Vec::new();
    b.list("t/", "t/b", &mut |k, _| {
        after.push(k.to_string());
        true
    })
    .unwrap();
    assert_eq!(after, ["t/c", "t/d"]);
    assert_eq!(b.first("t/").unwrap().as_deref(), Some("t/a"));
    // In parts: 16 MiB, 16 MiB and 3 bytes.
    let len = (32u64 << 20) + 3;
    let body: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let mut fill = |w: &mut dyn Write| w.write_all(&body);
    assert_eq!(
        b.create_with("t/big", len, &mut fill).unwrap(),
        Created::Created
    );
    assert_eq!(
        b.create_with("t/big", len, &mut fill).unwrap(),
        Created::Theirs
    );
    let mut back = Vec::new();
    assert_eq!(b.get("t/big", len, &mut back).unwrap(), len);
    assert!(back == body);
    // An upload that fails is aborted; none is left under the prefix.
    let mut short = |w: &mut dyn Write| w.write_all(&body[..20 << 20]);
    assert!(b.create_with("t/short", len, &mut short).is_err());
    assert_eq!(b.abort_uploads("t/", &|_| true).unwrap(), 0);
    for k in ["t/a", "t/b", "t/c", "t/d", "t/big"] {
        b.delete(k).unwrap();
    }
    assert_eq!(b.first("t/").unwrap(), None);
}
