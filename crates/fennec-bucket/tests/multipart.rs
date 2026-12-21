//! An object past 16 MiB is put in equal parts and completed create-only:
//! its `200` read to its end for an `<Error>`, its refusal read by the
//! label it was begun with.

use crate::{bucket, bucket_with, stand_in};
use fennec_bucket::stand_in::{test_key, Act, When};
use fennec_bucket::PART_MIN;
use fennec_http::objects::{Created, Objects};
use std::io::Write;

const LEN: usize = (PART_MIN as usize) * 2 + 3;

fn body() -> Vec<u8> {
    (0..LEN).map(|i| (i % 251) as u8).collect()
}

/// `body` written by a fill in pieces of odd sizes.
fn fill(body: &[u8]) -> impl FnMut(&mut dyn Write) -> std::io::Result<()> + '_ {
    move |w| {
        for c in body.chunks(1_000_003) {
            w.write_all(c)?;
        }
        Ok(())
    }
}

#[test]
fn an_object_past_its_threshold_goes_in_equal_parts() {
    let s = stand_in(None);
    let b = bucket(&s);
    let body = body();
    assert_eq!(
        b.create_with("img/1", LEN as u64, &mut fill(&body))
            .unwrap(),
        Created::Created
    );
    assert!(s.object("bucket", "p/img/1").unwrap() == body);
    let parts = s
        .seen()
        .iter()
        .filter(|r| r.method == "PUT" && r.query.contains("partNumber"))
        .count();
    assert_eq!(parts, 3, "16 MiB, 16 MiB and 3 bytes");
    let meta = s.meta("bucket", "p/img/1");
    assert_eq!(meta[0].0, "fennec-upload");
    assert!(s.uploads().is_empty());
    // At its threshold, one PUT.
    s.forget();
    let small = vec![1u8; PART_MIN as usize];
    assert_eq!(
        b.create_with("img/2", PART_MIN, &mut fill(&small)).unwrap(),
        Created::Created
    );
    assert_eq!(s.seen().len(), 1);
}

/// AWS may answer a completed upload `200` with an `<Error>` in its body:
/// read to its end, an `InternalError` there is tried again.
#[test]
fn a_200_holding_an_error_is_read_and_tried_again() {
    let s = stand_in(None);
    let b = bucket(&s);
    let body = body();
    s.next(
        When::method("POST").query("uploadId"),
        Act::CompleteError("InternalError"),
        1,
    );
    assert_eq!(
        b.create_with("img/1", LEN as u64, &mut fill(&body))
            .unwrap(),
        Created::Created
    );
    let completes: Vec<u16> = s
        .seen()
        .iter()
        .filter(|r| r.method == "POST" && r.query.contains("uploadId"))
        .map(|r| r.status)
        .collect();
    assert_eq!(completes, [200, 200]);
    assert!(s.object("bucket", "p/img/1").unwrap() == body);
    // Another code in the body is the error it is.
    s.next(
        When::method("POST").query("uploadId"),
        Act::CompleteError("AccessDenied"),
        1,
    );
    let e = b
        .create_with("img/2", LEN as u64, &mut fill(&body))
        .unwrap_err()
        .to_string();
    assert!(e.contains("AccessDenied"), "{e}");
    assert!(s.uploads().is_empty(), "aborted: {:?}", s.uploads());
}

/// A completion that landed and lost its answer is sent again: the upload
/// is gone, and the key holds the label it was begun with -- ours. A key
/// there before the call is theirs, the same bytes a later call sends
/// again among them: the store keeps no sum of an object in parts
/// (`Objects::create_with`).
#[test]
fn a_completion_is_ours_or_theirs_by_its_label() {
    let s = stand_in(None);
    let b = bucket(&s);
    let body = body();
    s.next(
        When::method("POST").query("uploadId"),
        Act::StoreThenDrop,
        1,
    );
    assert_eq!(
        b.create_with("img/1", LEN as u64, &mut fill(&body))
            .unwrap(),
        Created::Ours
    );
    assert!(s.object("bucket", "p/img/1").unwrap() == body);
    assert_eq!(
        b.create_with("img/1", LEN as u64, &mut fill(&body))
            .unwrap(),
        Created::Theirs
    );
    assert!(s.uploads().is_empty(), "the refused upload aborted");
}

/// A fill that writes fewer or more bytes than it said is refused, and its
/// upload aborted.
#[test]
fn a_fill_of_the_wrong_length_is_refused() {
    let s = stand_in(None);
    let b = bucket(&s);
    let body = body();
    assert!(b
        .create_with("img/1", LEN as u64 + 1, &mut fill(&body))
        .is_err());
    assert!(b
        .create_with("img/2", LEN as u64 - 1, &mut fill(&body))
        .is_err());
    assert!(b
        .create_with("small", 5, &mut |w| w.write_all(b"1234"))
        .is_err());
    assert!(b
        .create_with("small", 3, &mut |w| w.write_all(b"1234"))
        .is_err());
    assert!(s.uploads().is_empty(), "{:?}", s.uploads());
    assert!(s.keys("bucket").is_empty());
}

/// A store that looks for the upload before the key: a completion that
/// landed and lost its answer is sent again, answered `404 NoSuchUpload`,
/// and read by its label -- ours, never an error and a second upload. The
/// arm no test reached before an outside review (20 December 2026).
/// Mutation: the `404` arm taken out.
#[test]
fn a_completion_landed_and_answered_no_such_upload_is_ours() {
    let s = stand_in(None);
    s.upload_first(true);
    let b = bucket(&s);
    let body = body();
    s.next(
        When::method("POST").query("uploadId"),
        Act::StoreThenDrop,
        1,
    );
    assert_eq!(
        b.create_with("img/1", LEN as u64, &mut fill(&body))
            .unwrap(),
        Created::Ours
    );
    assert!(s.object("bucket", "p/img/1").unwrap() == body);
    let completions: Vec<u16> = s
        .seen()
        .iter()
        .filter(|r| r.method == "POST" && r.query.contains("uploadId"))
        .map(|r| r.status)
        .collect();
    assert_eq!(completions[1..], [404], "{completions:?}");
}

/// AWS's `409 ConditionalRequestConflict`: a create-only PUT is sent again
/// and lands; a completion is read by its label as a `412` is -- ours where
/// its earlier try landed, an error otherwise, its upload aborted for the
/// caller to begin anew. No test sent a `409` before an outside review (20
/// December 2026). Mutations: the PUT's `409` not sent again; the
/// completion's `409` not read by the label.
#[test]
fn a_conditional_conflict_is_sent_again_or_read_by_its_label() {
    let s = stand_in(None);
    let b = bucket(&s);
    s.next(
        When::method("PUT"),
        Act::Status(409, "ConditionalRequestConflict"),
        1,
    );
    assert_eq!(b.create("small", b"one").unwrap(), Created::Created);
    assert_eq!(s.object("bucket", "p/small").unwrap(), b"one");
    let body = body();
    // Its earlier try landed, its answer lost; the next answered 409.
    let completion = || When::method("POST").query("uploadId");
    s.next(completion(), Act::StoreThenDrop, 1);
    s.next(
        completion(),
        Act::Status(409, "ConditionalRequestConflict"),
        1,
    );
    assert_eq!(
        b.create_with("img/1", LEN as u64, &mut fill(&body))
            .unwrap(),
        Created::Ours
    );
    assert!(s.object("bucket", "p/img/1").unwrap() == body);
    // Its only try answered 409: nothing landed, the upload aborted.
    s.next(
        completion(),
        Act::Status(409, "ConditionalRequestConflict"),
        1,
    );
    let e = b
        .create_with("img/2", LEN as u64, &mut fill(&body))
        .unwrap_err();
    assert!(
        e.to_string().contains("409 ConditionalRequestConflict"),
        "{e}"
    );
    assert!(s.object("bucket", "p/img/2").is_none());
    assert!(s.uploads().is_empty(), "{:?}", s.uploads());
}

/// An abort that fails after a refused completion is said in the log with
/// its own error, and the call's own error is the one handed back: the
/// upload is left to a line's next sweep or a lifecycle rule. Mutation:
/// the abort's result dropped unsaid.
#[test]
fn an_abort_that_fails_is_said_with_its_error() {
    let s = stand_in(None);
    let (b, lines) = bucket_with(&s, "s3://bucket/p", &test_key(None));
    let body = body();
    s.next(
        When::method("POST").query("uploadId"),
        Act::Status(400, "InvalidPart"),
        1,
    );
    s.next(
        When::method("DELETE").query("uploadId"),
        Act::Status(403, "AccessDenied"),
        1,
    );
    let e = b
        .create_with("img/1", LEN as u64, &mut fill(&body))
        .unwrap_err();
    assert!(e.to_string().contains("400 InvalidPart"), "{e}");
    assert_eq!(s.uploads().len(), 1);
    let lines = lines.lock().unwrap();
    assert!(
        lines.iter().any(
            |l| l.contains("img/1: its upload in parts was left in progress")
                && l.contains("403 AccessDenied")
        ),
        "{lines:?}"
    );
}
