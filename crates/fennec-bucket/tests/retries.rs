//! The retry rule against the stand-in's faults: a request is sent again
//! where it cannot have run or may run twice -- a create-only PUT that
//! landed and lost its answer is read by its sum -- after the store's
//! failure, with backoff, and never after an answer of the store's own.

use crate::{bucket, bucket_with, stand_in};
use fennec_bucket::stand_in::{test_key, Act, Gate, When};
use fennec_http::objects::{Created, Objects};
use std::io;
use std::time::{Duration, Instant};

fn statuses(s: &fennec_bucket::stand_in::StandIn, method: &str) -> Vec<u16> {
    s.seen()
        .into_iter()
        .filter(|r| r.method == method)
        .map(|r| r.status)
        .collect()
}

/// A PUT that landed and whose answer was lost is sent again: its `412`
/// is read by the sum the first left, and the create is ours.
#[test]
fn a_put_that_landed_and_timed_out_is_ours() {
    let s = stand_in(None);
    let b = bucket(&s);
    s.next(When::method("PUT"), Act::StoreThenDrop, 1);
    assert_eq!(b.create("seg-1", b"writes").unwrap(), Created::Ours);
    assert_eq!(statuses(&s, "PUT"), [0, 412]);
    assert_eq!(statuses(&s, "HEAD"), [200]);
}

/// A PUT that did not land is sent again, and lands.
#[test]
fn a_put_that_did_not_land_is_sent_again() {
    let s = stand_in(None);
    let b = bucket(&s);
    s.next(When::method("PUT"), Act::Drop, 2);
    assert_eq!(b.create("seg-1", b"writes").unwrap(), Created::Created);
    assert_eq!(statuses(&s, "PUT"), [0, 0, 200]);
}

/// The store's failures -- `503 SlowDown`, `500`, R2's `429` on a key
/// others race for, a connection reset -- are tried again with backoff
/// until the store answers.
#[test]
fn throttling_and_failures_are_tried_again() {
    let s = stand_in(None);
    let b = bucket(&s);
    s.next(When::any(), Act::Status(503, "SlowDown"), 3);
    s.next(When::any(), Act::Status(500, "InternalError"), 1);
    s.next(When::any(), Act::Status(429, "TooManyRequests"), 1);
    assert_eq!(b.create("k", b"x").unwrap(), Created::Created);
    assert_eq!(statuses(&s, "PUT"), [503, 503, 503, 500, 429, 200]);
    s.forget();
    s.next(When::method("GET"), Act::Drop, 1);
    let mut out = Vec::new();
    assert_eq!(b.get("k", 10, &mut out).unwrap(), 1);
    assert_eq!(statuses(&s, "GET"), [0, 200]);
}

/// A failure the store goes on with past the bucket's patience is handed
/// back, saying how many tries it took.
#[test]
fn a_store_that_keeps_failing_is_given_up_on() {
    let s = stand_in(None);
    let b = bucket(&s).patience(Duration::from_millis(300));
    s.fault(fennec_bucket::stand_in::Fault {
        when: When::any(),
        act: Act::Status(503, "SlowDown"),
        times: None,
    });
    let e = b.create("k", b"x").unwrap_err().to_string();
    assert!(e.contains("503 SlowDown") && e.contains("tried"), "{e}");
}

/// An answer of the store's own is never tried again: a `403`, a missing
/// bucket, a `400`.
#[test]
fn a_refusal_is_not_tried_again() {
    let s = stand_in(None);
    let b = bucket(&s);
    for (status, code) in [
        (403, "AccessDenied"),
        (400, "InvalidRequest"),
        (404, "NoSuchBucket"),
    ] {
        s.forget();
        s.next(When::any(), Act::Status(status, code), 1);
        let e = b.create("k", b"x").unwrap_err();
        assert!(e.to_string().contains(&format!("{status} {code}")), "{e}");
        assert_eq!(s.seen().len(), 1, "{code}: once");
    }
    let e = b.exists("k");
    assert!(matches!(e, Ok(false)));
}

/// S3's `400 RequestTimeout` -- it stopped reading the request before its
/// body ended, so the request did not run -- is tried again with backoff,
/// as the AWS SDKs take it, a part's and a completion's as a PUT's; any
/// other `400` is not (above). Mutation: its arm taken out of `judge`, the
/// create fails at the first.
#[test]
fn a_request_the_store_timed_out_reading_is_tried_again() {
    let s = stand_in(None);
    // A part's 16 MiB take seconds to hash and send in a debug build: the
    // patience is the retry's room, not the property.
    let b = bucket(&s).patience(Duration::from_secs(120));
    s.next(When::method("PUT"), Act::Status(400, "RequestTimeout"), 2);
    assert_eq!(b.create("k", b"x").unwrap(), Created::Created);
    assert_eq!(statuses(&s, "PUT"), [400, 400, 200]);
    // A part, and the completion, timed out once each.
    s.forget();
    s.next(
        When::method("PUT").query("partNumber"),
        Act::Status(400, "RequestTimeout"),
        1,
    );
    s.next(
        When::method("POST").query("uploadId"),
        Act::Status(400, "RequestTimeout"),
        1,
    );
    let len = fennec_bucket::PART_MIN + 1;
    let body = vec![7u8; len as usize];
    let mut fill = |w: &mut dyn io::Write| w.write_all(&body);
    assert_eq!(
        b.create_with("big", len, &mut fill).unwrap(),
        Created::Created
    );
    assert_eq!(statuses(&s, "PUT"), [400, 200, 200]);
    assert_eq!(statuses(&s, "POST"), [200, 400, 200]);
}

/// A proxy's `503`, its page running to the connection's close, is the
/// `503` it says: tried again with backoff, its page never read.
#[test]
fn a_proxys_unframed_503_is_tried_again() {
    let s = stand_in(None);
    let b = bucket(&s);
    s.next(When::method("PUT"), Act::Unframed(503), 2);
    assert_eq!(b.create("k", b"x").unwrap(), Created::Created);
    assert_eq!(statuses(&s, "PUT"), [503, 503, 200]);
    // Any other refusal so framed is the store's answer, named by its
    // status.
    s.next(When::method("PUT"), Act::Unframed(403), 1);
    let e = b.create("j", b"x").unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "{e}");
    assert!(e.to_string().ends_with(": 403"), "{e}");
}

/// `Retry-After` is waited out, as a number of seconds or as a date the
/// answer's own `Date` is taken from, bounded by the longest backoff: a
/// store asking 60 s is asked again after 300 ms, the longest backoff
/// here, where a wait past the patience would have failed the call at
/// once. Mutation: the date not read, the second create waits under 1 ms.
#[test]
fn a_backoff_waits_at_least_what_the_store_asks() {
    let s = stand_in(None);
    let b = bucket(&s).backoff(Duration::from_millis(1), Duration::from_millis(300));
    s.next(When::any(), Act::Status(503, "SlowDown"), 1);
    // S3's 503 says no Retry-After: full jitter under 1 ms.
    let t = Instant::now();
    b.create("a", b"x").unwrap();
    let quick = t.elapsed();
    assert!(quick < Duration::from_secs(2), "{quick:?}");
    for (key, date) in [("b", false), ("c", true)] {
        s.retry_after(Some((60, date)));
        s.next(When::any(), Act::Status(503, "SlowDown"), 1);
        let t = Instant::now();
        b.create(key, b"x").unwrap();
        let took = t.elapsed();
        assert!(took >= Duration::from_millis(300), "{date}: {took:?}");
        assert!(took < Duration::from_secs(30), "{date}: {took:?}");
    }
}

/// A read cut off after streaming for longer than the bucket's patience
/// goes on where the try moved it on by 64 KiB at the least: such a try
/// starts the patience again. One that moved it less starts nothing, and
/// a read cut so after its patience fails at that cut: a store cutting
/// every try after a few bytes is held to the patience, not to a try's
/// bound for each of its bytes. Mutations: `renew` taken out, the first
/// read fails at its cut; renewing on any byte, the second goes on.
#[test]
fn a_read_cut_after_its_patience_goes_on_where_it_moved() {
    let s = stand_in(None);
    let b = bucket(&s).patience(Duration::from_millis(200));
    let body: Vec<u8> = (0..200_000u32).map(|i| (i % 253) as u8).collect();
    b.create("big", &body).unwrap();
    s.forget();
    let cut_late = |n: usize| {
        let gate = Gate::new();
        s.next(When::method("GET"), Act::CutAtGate(n, gate.clone()), 1);
        // The cut held until the read has gone on for twice its patience:
        // the time is the property.
        let opener = std::thread::spawn(move || {
            assert!(gate.reached(1, Duration::from_secs(60)));
            std::thread::sleep(Duration::from_millis(400));
            gate.open();
        });
        let mut out = Vec::new();
        let got = b.get("big", 1 << 20, &mut out);
        opener.join().unwrap();
        (got, out)
    };
    let (got, out) = cut_late(100_000);
    assert_eq!(got.unwrap(), 200_000);
    assert!(out == body);
    assert_eq!(statuses(&s, "GET"), [200, 206]);
    s.forget();
    let (got, out) = cut_late(60_000);
    let e = got.unwrap_err();
    assert!(e.to_string().contains("(tried 1 times in "), "{e}");
    assert_eq!((out.len(), statuses(&s, "GET")), (60_000, vec![200]));
}

/// A store that writes past its answer -- a second answer unasked, a
/// `204` naming chunks and sending them -- has its connection dropped, not
/// kept: the next call reads its own answer on a new one, never the stray
/// bytes.
#[test]
fn a_connection_written_past_its_answer_is_not_reused() {
    let s = stand_in(None);
    let b = bucket(&s);
    b.create("a", b"first").unwrap();
    b.create("b", b"second").unwrap();
    let get = |k: &str| {
        let mut out = Vec::new();
        b.get(k, 64, &mut out).unwrap();
        out
    };
    s.next(When::method("GET"), Act::Twice, 1);
    assert_eq!(get("a"), b"first");
    assert_eq!(get("b"), b"second");
    s.next(When::method("DELETE"), Act::NoContentWithBody, 1);
    b.delete("a").unwrap();
    assert_eq!(get("b"), b"second");
    assert!(!b.exists("a").unwrap());
}

/// A connection the store closed while it was kept alive is found closed
/// as the next request goes out, and that request is sent again at once on
/// a new one.
#[test]
fn a_connection_closed_while_kept_alive_is_dialed_again() {
    let s = stand_in(None);
    // Without the try sent at once, the backoff, drawn under 30 s, passes
    // the patience but in one run of 600.
    let b = bucket(&s)
        .backoff(Duration::from_secs(30), Duration::from_secs(30))
        .patience(Duration::from_millis(50));
    b.create("a", b"x").unwrap();
    s.next(When::method("PUT"), Act::Drop, 1);
    let t = Instant::now();
    assert_eq!(b.create("b", b"x").unwrap(), Created::Created);
    // Sent again at once, not after a backoff of up to 30 s.
    assert!(t.elapsed() < Duration::from_secs(20), "{:?}", t.elapsed());
}

/// A clock an hour off is refused by the store, corrected from its `Date`,
/// and said once in the log.
#[test]
fn a_wrong_clock_is_corrected_from_the_stores_date() {
    let s = stand_in(None);
    s.clock_ahead(3600);
    let (b, lines) = bucket_with(&s, "s3://bucket/p", &test_key(None));
    assert_eq!(b.create("k", b"x").unwrap(), Created::Created);
    assert_eq!(statuses(&s, "PUT"), [403, 200]);
    assert!(b.exists("k").unwrap());
    let said = lines.lock().unwrap().clone();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("clock is 3600 s off") || said[0].contains("clock is 3599 s off"),
        "{said:?}"
    );
    let off = b.clock_offset().unwrap();
    assert!((3599..=3601).contains(&off), "{off}");
    // A HEAD's 403 has no body: its Date says the skew.
    s.clock_ahead(-7200);
    assert!(b.exists("k").unwrap());
    assert_eq!(statuses(&s, "HEAD"), [200, 403, 200]);
}

/// A request is bounded in time however the store holds it.
#[test]
fn a_hung_request_is_cut_at_its_bound() {
    let s = stand_in(None);
    let b = bucket(&s)
        .timeout(Duration::from_millis(300))
        .patience(Duration::from_millis(100));
    let gate = Gate::new();
    s.next(When::method("PUT"), Act::Hang(gate.clone()), 1);
    let t = Instant::now();
    let e = b.create("k", b"x").unwrap_err();
    assert!(
        e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock,
        "{e}"
    );
    assert!(
        t.elapsed() >= Duration::from_millis(300),
        "{:?}",
        t.elapsed()
    );
    gate.open();
}

/// A request that timed out on a connection kept alive is the store's
/// slowness, not a connection it had closed: it waits its backoff -- past
/// the patience here -- and is not sent again at once.
#[test]
fn a_timeout_on_a_kept_connection_is_not_sent_again_at_once() {
    let s = stand_in(None);
    let b = bucket(&s)
        .timeout(Duration::from_millis(300))
        .backoff(Duration::from_secs(30), Duration::from_secs(30))
        .patience(Duration::from_millis(100));
    b.create("a", b"x").unwrap();
    let gate = Gate::new();
    s.fault(fennec_bucket::stand_in::Fault {
        when: When::method("PUT"),
        act: Act::Hang(gate.clone()),
        times: None,
    });
    let e = b.create("b", b"x").unwrap_err();
    assert!(
        e.kind() == io::ErrorKind::TimedOut || e.kind() == io::ErrorKind::WouldBlock,
        "{e}"
    );
    assert!(gate.reached(1, Duration::from_secs(10)));
    assert!(!gate.reached(2, Duration::ZERO), "sent once: {e}");
    gate.open();
}

/// A request held lands when the store lets it go: a zombie's late put.
#[test]
fn a_held_put_lands_when_let_go() {
    let s = stand_in(None);
    let b = std::sync::Arc::new(bucket(&s));
    let gate = Gate::new();
    s.next(
        When::method("PUT").key("p/late"),
        Act::Hold(gate.clone()),
        1,
    );
    let theirs = std::sync::Arc::clone(&b);
    let put = std::thread::spawn(move || theirs.create("late", b"zombie"));
    assert!(gate.reached(1, Duration::from_secs(10)));
    assert_eq!(s.object("bucket", "p/late"), None, "held before it landed");
    gate.open();
    assert_eq!(put.join().unwrap().unwrap(), Created::Created);
    assert_eq!(s.object("bucket", "p/late").unwrap(), b"zombie");
}

/// A request is held to its access key: one key's requests hang while
/// another's go through, as a holder partitioned from the bucket.
#[test]
fn a_fault_falls_on_one_access_key() {
    let other = fennec_bucket::stand_in::Key {
        access: "AKIDOTHER".into(),
        secret: fennec_http::crypto::Secret::from("other-secret"),
        token: None,
    };
    let s =
        fennec_bucket::stand_in::StandIn::start(&["bucket"], vec![test_key(None), other]).unwrap();
    let (cut, _) = bucket_with(&s, "s3://bucket/p", &test_key(None));
    let cut = cut
        .timeout(Duration::from_millis(200))
        .patience(Duration::from_millis(50));
    let other = fennec_bucket::stand_in::Key {
        access: "AKIDOTHER".into(),
        secret: fennec_http::crypto::Secret::from("other-secret"),
        token: None,
    };
    let (fine, _) = bucket_with(&s, "s3://bucket/p", &other);
    let gate = Gate::new();
    s.fault(fennec_bucket::stand_in::Fault {
        when: When::any().access("AKIDSTANDIN"),
        act: Act::Hang(gate.clone()),
        times: None,
    });
    assert!(cut.create("a", b"x").is_err());
    assert_eq!(fine.create("b", b"x").unwrap(), Created::Created);
    gate.open();
}
