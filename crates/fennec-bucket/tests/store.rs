//! The client against a real store, where one is named: run by hand with
//! `cargo test -p fennec-bucket --test all store:: -- --ignored`, with
//! `FENNEC_BUCKET_URL` (`s3://bucket/prefix`, a prefix of the test's own),
//! `FENNEC_BUCKET_ENDPOINT` for a store other than AWS, and the `AWS_*`
//! variables a server reads. Every key it makes it deletes.

use fennec_bucket::Bucket;
use fennec_http::objects::{Created, Objects};
use std::io::Write;
use std::num::NonZeroU16;
use std::sync::Mutex;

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

/// A listing of more keys than a page, and of more uploads, on the store
/// itself: told pages of two, seven keys cross four pages by the store's
/// continuation tokens, from the start and after a key, and six uploads
/// left as a crash leaves them -- two of one key, on either side of a
/// page -- cross three by its key and upload id markers, listed whole and
/// then aborted as the walk goes. Every other test here lists less than a
/// page, so a store's `IsTruncated`, its tokens and its markers -- what a
/// line past a thousand keys meets -- were met by the stand-in's alone.
/// Mutations: the continuation token or the markers not sent -- the first
/// page named again and refused; the id marker not sent -- the second
/// upload of `pages/u/1` left out or listed twice.
#[test]
#[ignore = "needs a store: FENNEC_BUCKET_URL, FENNEC_BUCKET_ENDPOINT and the AWS_* variables"]
fn a_listing_crosses_its_pages() {
    let b = named().page_size(NonZeroU16::new(2).unwrap());
    let keys: Vec<String> = (0..7).map(|i| format!("pages/k/{i}")).collect();
    for k in &keys {
        assert_eq!(b.create(k, k.as_bytes()).unwrap(), Created::Created, "{k}");
    }
    let mut listed = Vec::new();
    b.list("pages/k/", "", &mut |k, n| {
        listed.push((k.to_string(), n));
        true
    })
    .unwrap();
    let want: Vec<(String, u64)> = keys.iter().map(|k| (k.clone(), 9)).collect();
    assert_eq!(listed, want);
    let mut after = Vec::new();
    b.list("pages/k/", "pages/k/2", &mut |k, _| {
        after.push(k.to_string());
        true
    })
    .unwrap();
    assert_eq!(after, keys[3..]);
    // Uploads begun and never completed nor aborted, as a writer that
    // crashed leaves them: the fill unwinds past the client's abort, by
    // `resume_unwind`, which runs no panic hook to print it.
    let left = [
        "pages/u/0",
        "pages/u/1",
        "pages/u/1",
        "pages/u/2",
        "pages/u/3",
        "pages/u/4",
    ];
    for k in left {
        let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            b.create_with(k, (16 << 20) + 1, &mut |_| {
                std::panic::resume_unwind(Box::new("a writer crashed"))
            })
        }));
        assert!(crashed.is_err(), "{k}");
    }
    let seen = Mutex::new(Vec::new());
    let none = b
        .abort_uploads("pages/u/", &|k| {
            seen.lock().unwrap().push(k.to_string());
            false
        })
        .unwrap();
    assert_eq!(none, 0);
    assert_eq!(seen.into_inner().unwrap(), left);
    assert_eq!(b.abort_uploads("pages/u/", &|_| true).unwrap(), left.len());
    assert_eq!(b.abort_uploads("pages/u/", &|_| true).unwrap(), 0);
    for k in &keys {
        b.delete(k).unwrap();
    }
    assert_eq!(b.first("pages/").unwrap(), None);
}

/// Keys a user's prefix may hold, each signed as the store reads it --
/// encoded once, a run of `/` kept, never normalized -- and read back,
/// listed and deleted as written: a store's own verifier holds the path's
/// encoding where the stand-in's is the client's author's. A run of `/` is
/// signed and read back but not listed, and a `.` part left out: SeaweedFS
/// 4.57 lists `k/a//b` as `k/a/b` and refuses `k/x/./y` as `400
/// InvalidRequest` (19 December 2026), both of which S3 keeps as written.
/// Mutation: the path encoded twice -- the listing names `%20` where a
/// space was written -- or a `/` encoded, which the store refuses as
/// signed other than sent.
#[test]
#[ignore = "needs a store: FENNEC_BUCKET_URL, FENNEC_BUCKET_ENDPOINT and the AWS_* variables"]
fn a_key_of_any_character_is_signed_as_the_store_reads_it() {
    let b = named();
    let run = "k/a//b";
    assert_eq!(b.create(run, b"r").unwrap(), Created::Created);
    let mut out = Vec::new();
    b.get(run, 1, &mut out).unwrap();
    assert_eq!(out, b"r");
    b.delete(run).unwrap();
    let keys = [
        "k/a b",
        "k/a+b",
        "k/a~b",
        "k/a%20b",
        "k/a=b&c;d",
        "k/a*b'(c)!",
        "k/\u{e9}\u{1F98A}",
    ];
    for k in keys {
        assert_eq!(b.create(k, k.as_bytes()).unwrap(), Created::Created, "{k}");
        let mut out = Vec::new();
        b.get(k, 64, &mut out).unwrap();
        assert_eq!(out, k.as_bytes(), "{k}");
        assert!(b.exists(k).unwrap(), "{k}");
    }
    let mut listed = Vec::new();
    b.list("k/", "", &mut |k, _| {
        listed.push(k.to_string());
        true
    })
    .unwrap();
    let mut want: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
    want.sort();
    assert_eq!(listed, want);
    for k in keys {
        b.delete(k).unwrap();
    }
    assert_eq!(b.first("k/").unwrap(), None);
}

/// Eight racers, a client and a connection each, released together onto
/// one new key, 25 rounds: exactly one creates it each round and the rest
/// are told it is another's -- the race a fence's claim and slots run on
/// (`bucket_line::fence`'s `slot_race` runs it in memory), on the store
/// itself, as the S3 design's A.3 measured MinIO and SeaweedFS by hand. A
/// store whose check and write are not one step lets two win. SeaweedFS
/// 4.57 answers the losers one a second (the eighth 412 about 7 s after the
/// 200, measured with curl, 14 December 2026), so a round there takes about
/// five seconds and 25 rounds two minutes.
#[test]
#[ignore = "needs a store: FENNEC_BUCKET_URL, FENNEC_BUCKET_ENDPOINT and the AWS_* variables"]
fn a_create_only_race_has_one_winner() {
    const RACERS: usize = 8;
    const ROUNDS: usize = 25;
    let racers: Vec<Bucket> = (0..RACERS).map(|_| named()).collect();
    let run = format!(
        "race-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    );
    for round in 0..ROUNDS {
        let key = format!("{run}/{round}");
        let start = std::sync::Barrier::new(RACERS);
        let ends: Vec<Created> = std::thread::scope(|s| {
            let racing: Vec<_> = racers
                .iter()
                .enumerate()
                .map(|(i, b)| {
                    let (start, key) = (&start, &key);
                    s.spawn(move || {
                        start.wait();
                        b.create(key, format!("racer {i}").as_bytes()).unwrap()
                    })
                })
                .collect();
            racing.into_iter().map(|r| r.join().unwrap()).collect()
        });
        let won = ends.iter().filter(|e| **e == Created::Created).count();
        assert_eq!(won, 1, "round {round}: {ends:?}");
        assert!(
            ends.iter().all(|e| *e != Created::Ours),
            "round {round}: another racer's body read as ours: {ends:?}"
        );
    }
    for round in 0..ROUNDS {
        racers[0].delete(&format!("{run}/{round}")).unwrap();
    }
    assert_eq!(racers[0].first(&format!("{run}/")).unwrap(), None);
}
