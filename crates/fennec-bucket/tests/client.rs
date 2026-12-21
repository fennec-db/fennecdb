//! Each call of the client against the stand-in: created once and never
//! overwritten, read back whole or from a range, listed in order a page at
//! a time, deleted, and the probe of a store's conditional writes.

use crate::{bucket, stand_in};
use fennec_bucket::stand_in::{test_key, Act, Lie, StandIn, When};
use fennec_http::objects::{Created, Objects};
use std::io;
use std::num::NonZeroU16;
use std::sync::Mutex;

#[test]
fn a_create_is_created_ours_or_theirs() {
    let s = stand_in(None);
    let b = bucket(&s);
    assert_eq!(b.create("a", b"one").unwrap(), Created::Created);
    assert_eq!(s.object("bucket", "p/a").unwrap(), b"one");
    // The sum it was created with is kept beside it.
    let sum = s.meta("bucket", "p/a");
    assert_eq!(sum[0].0, "fennec-sum");
    assert_eq!(sum[0].1.len(), 64);
    // The same body again: it had landed. Another: someone else's.
    assert_eq!(b.create("a", b"one").unwrap(), Created::Ours);
    assert_eq!(b.create("a", b"two").unwrap(), Created::Theirs);
    assert_eq!(
        s.object("bucket", "p/a").unwrap(),
        b"one",
        "never written over"
    );
    // Each create went out with If-None-Match, each refusal read by a HEAD.
    let methods: Vec<String> = s.seen().iter().map(|r| r.method.clone()).collect();
    assert_eq!(methods, ["PUT", "PUT", "HEAD", "PUT", "HEAD"]);
}

#[test]
fn an_object_is_read_back_whole_and_held_to_its_most() {
    let s = stand_in(None);
    let b = bucket(&s);
    b.create("k", b"hello world").unwrap();
    let mut out = Vec::new();
    assert_eq!(b.get("k", 11, &mut out).unwrap(), 11);
    assert_eq!(out, b"hello world");
    let mut out = Vec::new();
    assert!(b.get("k", 10, &mut out).is_err(), "past its most");
    assert!(out.is_empty(), "refused before a byte of it was read");
    let e = b.get("missing", 10, &mut Vec::new()).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::NotFound, "{e}");
    assert!(b.exists("k").unwrap());
    assert!(!b.exists("missing").unwrap());
    b.delete("k").unwrap();
    b.delete("k").unwrap();
    assert!(!b.exists("k").unwrap());
}

/// A read cut off goes on from where it was, by its range, held to the
/// same object by its ETag.
#[test]
fn a_read_cut_off_goes_on_by_its_range() {
    let s = stand_in(None);
    let b = bucket(&s);
    let body: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    b.create("big", &body).unwrap();
    s.next(When::method("GET"), Act::CutAfter(70_000), 1);
    let mut out = Vec::new();
    let n = b.get("big", 1 << 20, &mut out).unwrap();
    assert_eq!((n, out.len()), (200_000, 200_000));
    assert!(out == body);
    let gets: Vec<_> = s
        .seen()
        .into_iter()
        .filter(|r| r.method == "GET")
        .map(|r| r.status)
        .collect();
    assert_eq!(gets, [200, 206]);
    let ranged = s.seen().into_iter().filter(|r| r.method == "GET").count();
    assert_eq!(ranged, 2);
    // A writer of the caller's that fails is no store's failure: handed
    // back, never asked again.
    struct Full;
    impl io::Write for Full {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(io::Error::other("the disk is full"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    s.forget();
    assert!(b
        .get("big", 1 << 20, &mut Full)
        .unwrap_err()
        .to_string()
        .contains("the disk is full"));
    assert_eq!(s.seen().len(), 1);
}

/// The statuses of the GETs `s` answered.
fn gets(s: &StandIn) -> Vec<u16> {
    s.seen()
        .into_iter()
        .filter(|r| r.method == "GET")
        .map(|r| r.status)
        .collect()
}

/// An object of `n` bytes, no two runs alike, created as `big`.
fn big(s: &StandIn, n: u32) -> (fennec_bucket::Bucket, Vec<u8>) {
    let b = bucket(s);
    let body: Vec<u8> = (0..n).map(|i| (i * 7 + i / 251) as u8).collect();
    b.create("big", &body).unwrap();
    s.forget();
    (b, body)
}

/// A writer taking at most `k` bytes a write, the first `Interrupted`
/// where it is told: `write_all` writes again, and neither is a failure of
/// its own that stops the read.
struct Trickle {
    out: Vec<u8>,
    k: usize,
    interrupt: bool,
}

impl io::Write for Trickle {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if std::mem::take(&mut self.interrupt) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = b.len().min(self.k);
        self.out.extend_from_slice(&b[..n]);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A read cut off goes on however it came and however often it is cut:
/// cut twice; its first answer in chunks, which name no length, its rest
/// then held to the first `206`'s; chunks cut after the body's last byte,
/// before their end, whose rest from the object's length is the `416`
/// naming that length; its rest in chunks, which end at the object's end;
/// and into a writer that takes a few bytes a write and is interrupted
/// once.
#[test]
fn a_read_cut_off_goes_on_however_it_came() {
    let s = stand_in(None);
    let (b, body) = big(&s, 50_000);
    let read = |b: &fennec_bucket::Bucket| {
        let mut out = Vec::new();
        let n = b.get("big", 1 << 20, &mut out).unwrap();
        assert!(n == 50_000 && out == body);
    };
    s.next(When::method("GET"), Act::CutAfter(10_000), 2);
    read(&b);
    assert_eq!(gets(&s), [200, 206, 206]);
    s.forget();
    s.next(When::method("GET"), Act::Chunks(None), 1);
    read(&b);
    assert_eq!(gets(&s), [200]);
    s.forget();
    s.next(When::method("GET"), Act::Chunks(Some(12_345)), 1);
    s.next(When::method("GET"), Act::CutAfter(1_000), 1);
    read(&b);
    assert_eq!(gets(&s), [200, 206, 206]);
    s.forget();
    s.next(When::method("GET"), Act::Chunks(Some(50_000)), 1);
    read(&b);
    assert_eq!(gets(&s), [200, 416]);
    s.forget();
    s.next(When::method("GET"), Act::CutAfter(10_000), 1);
    s.next(When::method("GET"), Act::Chunks(None), 1);
    read(&b);
    assert_eq!(gets(&s), [200, 206]);
    s.forget();
    s.next(When::method("GET"), Act::CutAfter(10_000), 1);
    let mut t = Trickle {
        out: Vec::new(),
        k: 7,
        interrupt: true,
    };
    assert_eq!(b.get("big", 1 << 20, &mut t).unwrap(), 50_000);
    assert!(t.out == body);
    assert_eq!(gets(&s), [200, 206]);
}

/// The rest of a read cut off is held to its object before a byte of it
/// is taken: a `206` short of the object's end, one whose length is unlike
/// its range, one from a byte past the cut, one of another ETag, one
/// naming another object's length, the whole object again, any other
/// `2xx` -- whole or itself cut off -- each refused in the store's name,
/// never read on from; so is a first answer that is any `2xx` but a
/// `200`, a resume that would pass the read's most, and a cut answer that
/// named no ETag to go on from.
#[test]
fn a_rest_that_is_not_the_objects_is_refused() {
    let s = stand_in(None);
    let (b, _) = big(&s, 50_000);
    for (lie, cut, why, status) in [
        (Lie::Short, None, "short of its end", 206),
        (Lie::Length, None, "a length unlike its range", 206),
        (Lie::Start, None, "another range", 206),
        (Lie::Start, Some(100), "another range", 206),
        (Lie::Etag, None, "another object (its ETag)", 206),
        (Lie::Total, None, "another object's length", 206),
        (Lie::Whole, None, "the whole object", 200),
        (Lie::Whole, Some(100), "the whole object", 200),
        (
            Lie::Status(203),
            None,
            "answered 203 where the rest of the object was asked",
            203,
        ),
        (
            Lie::Status(203),
            Some(100),
            "answered 203 where the rest of the object was asked",
            203,
        ),
    ] {
        s.forget();
        s.next(When::method("GET"), Act::CutAfter(10_000), 1);
        s.next(When::method("GET"), Act::Ranged(lie, cut), 1);
        let mut out = Vec::new();
        let e = b.get("big", 1 << 20, &mut out).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{lie:?}: {e}");
        assert!(
            e.to_string().starts_with("s3://bucket/p: GET p/big: ") && e.to_string().contains(why),
            "{lie:?}: {e}"
        );
        assert_eq!(out.len(), 10_000, "{lie:?}: none of its bytes taken");
        assert_eq!(gets(&s), [200, status], "{lie:?}");
    }
    // A first answer that is a `2xx` but not the `200` asked for, refused
    // before its body reaches the writer: no store's bytes taken as the
    // object's.
    s.forget();
    s.next(When::method("GET"), Act::Status(203, "Transformed"), 1);
    let mut out = Vec::new();
    let e = b.get("big", 1 << 20, &mut out).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
    assert!(
        e.to_string()
            .contains("answered 203 where the whole object was asked"),
        "{e}"
    );
    assert_eq!((out.len(), gets(&s)), (0, vec![203]));
    // Its first answer in chunks, cut: the rest's length passes what is
    // left of the most, refused before a byte of it.
    s.forget();
    s.next(When::method("GET"), Act::Chunks(Some(10_000)), 1);
    let mut out = Vec::new();
    let e = b.get("big", 40_000, &mut out).unwrap_err();
    assert!(e.to_string().contains("past the 30000"), "{e}");
    assert_eq!((out.len(), gets(&s)), (10_000, vec![200, 206]));
    // No ETag to hold the rest to.
    s.forget();
    s.next(When::method("GET"), Act::CutNoEtag(10_000), 1);
    let e = b.get("big", 1 << 20, &mut Vec::new()).unwrap_err();
    assert!(e.to_string().contains("named no ETag"), "{e}");
    assert_eq!(gets(&s), [200]);
}

/// A first answer in chunks names no length: the first `206` that came
/// names it, and a later `206` naming another is refused. Mutation: the
/// first `206`'s total not held, the third answer read on as the object.
#[test]
fn a_rest_after_chunks_is_held_to_the_first_206s_length() {
    let s = stand_in(None);
    let (b, _) = big(&s, 50_000);
    s.next(When::method("GET"), Act::Chunks(Some(12_345)), 1);
    s.next(When::method("GET"), Act::CutAfter(1_000), 1);
    s.next(When::method("GET"), Act::Ranged(Lie::Total, None), 1);
    let mut out = Vec::new();
    let e = b.get("big", 1 << 20, &mut out).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
    assert!(e.to_string().contains("another object's length"), "{e}");
    assert_eq!((out.len(), gets(&s)), (13_345, vec![200, 206, 206]));
}

/// A rest in chunks, which name no length, must end at the end its range
/// named: chunks that end properly a byte short are refused, never the
/// object read whole. Mutation: the end not checked, `Ok(49_999)`.
#[test]
fn a_rest_in_chunks_ending_short_of_its_range_is_refused() {
    let s = stand_in(None);
    let (b, _) = big(&s, 50_000);
    s.next(When::method("GET"), Act::CutAfter(10_000), 1);
    s.next(When::method("GET"), Act::Ranged(Lie::Chunked, None), 1);
    let e = b.get("big", 1 << 20, &mut Vec::new()).unwrap_err();
    assert!(
        e.to_string().starts_with("s3://bucket/p: GET p/big: ")
            && e.to_string()
                .contains("the rest of the object ended at 49999 of its 50000 bytes"),
        "{e}"
    );
    assert_eq!(gets(&s), [200, 206]);
}

/// A `416` to a resume is the read whole only where the length it names
/// is where the read was cut and, where one was held, the object's: one
/// naming the cut where the object was longer, or a length past the cut,
/// is refused in the store's name. Mutation: any `416` naming a length
/// taken as the end, `Ok` of the bytes that came.
#[test]
fn a_416_naming_another_length_is_refused() {
    let s = stand_in(None);
    let (b, _) = big(&s, 50_000);
    for (first, lie, why) in [
        (
            Act::CutAfter(10_000),
            Lie::Unsatisfiable(10_000),
            "416: the object is 10000 bytes, where 10000 of it came of 50000",
        ),
        (
            Act::Chunks(Some(12_345)),
            Lie::Unsatisfiable(50_000),
            "416: the object is 50000 bytes, where 12345 of it came",
        ),
    ] {
        s.forget();
        s.next(When::method("GET"), first, 1);
        s.next(When::method("GET"), Act::Ranged(lie, None), 1);
        let e = b.get("big", 1 << 20, &mut Vec::new()).unwrap_err();
        assert!(
            e.to_string().starts_with("s3://bucket/p: GET p/big: ") && e.to_string().ends_with(why),
            "{lie:?}: {e}"
        );
        assert_eq!(gets(&s), [200, 416], "{lie:?}");
    }
}

/// A writer of the caller's that takes none of a write fails as its own,
/// never the store's: handed back at once, the store asked once.
#[test]
fn a_writer_taking_nothing_is_its_own_failure() {
    struct Zero;
    impl io::Write for Zero {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Ok(0)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let s = stand_in(None);
    let (b, _) = big(&s, 1_000);
    let e = b.get("big", 1 << 20, &mut Zero).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::WriteZero, "{e}");
    assert_eq!(gets(&s), [200]);
}

#[test]
fn a_listing_is_every_key_in_order_a_page_at_a_time() {
    let s = stand_in(None);
    s.page(2);
    let b = bucket(&s);
    for k in ["seg/3", "seg/1", "seg/2", "gen/1", "seg/5"] {
        b.create(k, k.as_bytes()).unwrap();
    }
    s.put("bucket", "outside", b"x");
    s.put("bucket", "p", b"x");
    let mut keys = Vec::new();
    b.list("", "", &mut |k, n| {
        keys.push((k.to_string(), n));
        true
    })
    .unwrap();
    assert_eq!(
        keys,
        [
            ("gen/1", 5),
            ("seg/1", 5),
            ("seg/2", 5),
            ("seg/3", 5),
            ("seg/5", 5)
        ]
        .map(|(k, n)| (k.to_string(), n))
    );
    let mut after = Vec::new();
    b.list("seg/", "seg/1", &mut |k, _| {
        after.push(k.to_string());
        k != "seg/3"
    })
    .unwrap();
    assert_eq!(
        after,
        ["seg/2", "seg/3"],
        "after its key, and stopped where told"
    );
    assert_eq!(b.first("seg/").unwrap().as_deref(), Some("seg/1"));
    assert_eq!(b.first("none/").unwrap(), None);
    let lists = s
        .seen()
        .iter()
        .filter(|r| r.query.contains("list-type=2"))
        .count();
    // Three pages of two, a page stopped on, and a key a page twice.
    assert_eq!(lists, 3 + 1 + 1 + 1, "two keys a page");
}

#[test]
fn uploads_left_over_are_aborted_by_their_key() {
    let s = stand_in(None);
    s.page(2);
    let b = bucket(&s);
    // Uploads begun and never completed, as a crash leaves them, and one
    // under another prefix.
    for k in [
        "p/img/g1-a",
        "p/img/g1-b",
        "p/img/g2-a",
        "p/seg/x",
        "q/img/g1-c",
    ] {
        s.upload("bucket", k);
    }
    let n = b
        .abort_uploads("img/", &|k| k.starts_with("img/g1-"))
        .unwrap();
    assert_eq!(n, 2);
    let mut left: Vec<String> = s.uploads().into_iter().map(|(_, k)| k).collect();
    left.sort();
    assert_eq!(left, ["p/img/g2-a", "p/seg/x", "q/img/g1-c"]);
    let pages = s
        .seen()
        .iter()
        .filter(|r| r.method == "GET" && r.query.contains("uploads="))
        .count();
    assert_eq!(pages, 2, "three uploads under the prefix, two a page");
    // A failed upload aborts itself.
    s.next(
        When::method("POST").query("uploadId"),
        Act::Status(400, "InvalidPart"),
        1,
    );
    assert!(b
        .create_with("img/g3", 17 << 20, &mut |w| w
            .write_all(&vec![7u8; 17 << 20]))
        .is_err());
    assert_eq!(s.uploads().len(), 3, "{:?}", s.uploads());
}

/// A bucket told a page size asks for it, a listing of keys by
/// `max-keys` and one of uploads by `max-uploads`, so a listing of a few
/// on a store that would send them in one page crosses pages -- the
/// knob `tests/store.rs` takes a real store's pages with; untold, it asks
/// for 1 000 keys and no number of uploads, as before. Two uploads of one
/// key fall on either side of a page, so the next is found by its upload
/// id. Mutation: the size not sent -- one page each.
#[test]
fn a_listing_asks_for_the_pages_it_is_told() {
    let s = stand_in(None);
    let b = bucket(&s);
    for k in ["k/1", "k/2", "k/3", "k/4", "k/5"] {
        b.create(k, b"x").unwrap();
    }
    for k in ["p/u/0", "p/u/1", "p/u/1", "p/u/2", "p/u/3"] {
        s.upload("bucket", k);
    }
    let gets = |what: &str| -> Vec<String> {
        s.seen()
            .into_iter()
            .filter(|r| r.method == "GET" && r.query.contains(what))
            .map(|r| r.query)
            .collect()
    };
    let listed = |b: &fennec_bucket::Bucket| {
        let mut keys = Vec::new();
        b.list("k/", "", &mut |k, _| {
            keys.push(k.to_string());
            true
        })
        .unwrap();
        keys
    };
    let seen = |b: &fennec_bucket::Bucket| {
        let seen = Mutex::new(Vec::new());
        let aborted = b
            .abort_uploads("u/", &|k| {
                seen.lock().unwrap().push(k.to_string());
                false
            })
            .unwrap();
        assert_eq!(aborted, 0);
        seen.into_inner().unwrap()
    };
    assert_eq!(listed(&b), ["k/1", "k/2", "k/3", "k/4", "k/5"]);
    assert_eq!(seen(&b), ["u/0", "u/1", "u/1", "u/2", "u/3"]);
    let (lists, ups) = (gets("list-type=2"), gets("uploads="));
    assert_eq!(lists.len(), 1, "{lists:?}");
    assert!(lists[0].contains("max-keys=1000"), "{lists:?}");
    assert_eq!(ups.len(), 1, "{ups:?}");
    assert!(!ups[0].contains("max-uploads"), "{ups:?}");
    s.forget();
    let two = bucket(&s).page_size(NonZeroU16::new(2).unwrap());
    assert_eq!(listed(&two), ["k/1", "k/2", "k/3", "k/4", "k/5"]);
    assert_eq!(seen(&two), ["u/0", "u/1", "u/1", "u/2", "u/3"]);
    let (lists, ups) = (gets("list-type=2"), gets("uploads="));
    assert_eq!(lists.len(), 3, "{lists:?}");
    assert!(lists.iter().all(|q| q.contains("max-keys=2&")), "{lists:?}");
    assert_eq!(ups.len(), 3, "{ups:?}");
    assert!(ups.iter().all(|q| q.contains("max-uploads=2&")), "{ups:?}");
    assert!(ups[1].contains("key-marker=p%2Fu%2F1&"), "{ups:?}");
    assert_eq!(two.abort_uploads("u/", &|_| true).unwrap(), 5);
    assert!(s.uploads().is_empty(), "{:?}", s.uploads());
}

#[test]
fn the_probe_passes_a_store_that_honours_if_none_match_and_refuses_one_that_does_not() {
    let s = stand_in(None);
    let b = bucket(&s);
    b.probe().unwrap();
    assert!(s.keys("bucket").is_empty(), "the probe's key deleted");
    s.ignore_if_none_match(true);
    let e = b.probe().unwrap_err().to_string();
    assert!(
        e.contains("does not honour If-None-Match") && e.contains("was answered 200"),
        "{e}"
    );
    assert!(
        e.starts_with("s3://bucket/p: a second create of .probe-"),
        "{e}"
    );
    s.ignore_if_none_match(false);
    // A store that refuses the header, in its own words.
    s.next(When::method("PUT"), Act::Status(501, "NotImplemented"), 1);
    let e = b.probe().unwrap_err().to_string();
    assert!(e.contains("501 NotImplemented"), "{e}");
}

/// A key under another prefix, or in another bucket, is another key.
#[test]
fn a_prefix_is_its_own_archive() {
    let s = stand_in(None);
    let (one, _) = crate::bucket_with(&s, "s3://bucket/one", &test_key(None));
    let (two, _) = crate::bucket_with(&s, "s3://bucket/two/deep", &test_key(None));
    let (root, _) = crate::bucket_with(&s, "s3://other", &test_key(None));
    for b in [&one, &two, &root] {
        assert_eq!(b.create("k", b"x").unwrap(), Created::Created);
    }
    assert_eq!(s.keys("bucket"), ["one/k", "two/deep/k"]);
    assert_eq!(s.keys("other"), ["k"]);
    let (missing, _) = crate::bucket_with(&s, "s3://nobucket", &test_key(None));
    let e = missing.create("k", b"x").unwrap_err().to_string();
    assert!(e.contains("404 NoSuchBucket"), "{e}");
}

/// An abort that fails is counted and the walk goes on: every other stale
/// upload aborted, the call an error naming how many were left and why.
/// Stopped at the first, every upload listed after it stayed, unsaid,
/// until an outside review (20 December 2026). Mutation: the walk ended at
/// the first failed abort.
#[test]
fn an_abort_that_fails_leaves_the_others_aborted() {
    let s = stand_in(None);
    let b = bucket(&s);
    for k in ["p/u/a", "p/u/b", "p/u/c"] {
        s.upload("bucket", k);
    }
    s.next(
        When::method("DELETE").key("p/u/a"),
        Act::Status(403, "AccessDenied"),
        1,
    );
    let e = b.abort_uploads("u/", &|_| true).unwrap_err();
    let words = e.to_string();
    assert!(words.contains("1 of the 3 uploads"), "{words}");
    assert!(words.contains("403 AccessDenied"), "{words}");
    let left: Vec<String> = s.uploads().into_iter().map(|(_, k)| k).collect();
    assert_eq!(left, ["p/u/a"]);
    assert_eq!(b.abort_uploads("u/", &|_| true).unwrap(), 1);
    assert!(s.uploads().is_empty());
}

/// An abort that gets no answer -- the store failing for the whole
/// patience -- ends the walk, said: each upload after it would spend a
/// patience more, where a takeover or a home's begin waits on the sweep,
/// five stale uploads ten minutes (an outside review's second round, 21
/// December 2026). Mutation: the walk going on past it.
#[test]
fn an_abort_the_store_fails_ends_the_walk() {
    let s = stand_in(None);
    let b = bucket(&s);
    for k in ["p/u/a", "p/u/b", "p/u/c"] {
        s.upload("bucket", k);
    }
    s.next(When::method("DELETE"), Act::Status(503, "SlowDown"), 10_000);
    let e = b.abort_uploads("u/", &|_| true).unwrap_err();
    let words = e.to_string();
    assert!(words.contains("1 of the uploads"), "{words}");
    assert!(words.contains("503 SlowDown"), "{words}");
    let asked: std::collections::BTreeSet<String> = s
        .seen()
        .into_iter()
        .filter(|r| r.method == "DELETE")
        .map(|r| r.key)
        .collect();
    assert_eq!(asked.into_iter().collect::<Vec<_>>(), ["p/u/a"]);
    assert_eq!(s.uploads().len(), 3);
}

/// Plain HTTP to an endpoint named as another machine is said once in the
/// log, its address with it, however many requests cross; one named as
/// this machine is not. Mutation: the line said at every request, or never.
#[test]
fn plain_http_to_another_machine_is_said_once() {
    let s = stand_in(None);
    let port = s.addr().port();
    let named = format!("store-{port}.test:{port}");
    let to = s.addr();
    fennec_http::dial::stand_in(&named, move || Ok(vec![to]));
    let lines: crate::Lines = Default::default();
    let kept = std::sync::Arc::clone(&lines);
    let key = test_key(None);
    let creds = fennec_bucket::Credentials::new(
        &key.access,
        fennec_http::crypto::Secret::from(key.secret.as_str()),
        None,
    )
    .unwrap();
    let b = fennec_bucket::Bucket::with(
        &fennec_bucket::Address::parse("s3://bucket/p").unwrap(),
        Some(&format!("http://{named}")),
        None,
        creds,
    )
    .unwrap()
    .logging(move |l| kept.lock().unwrap().push(l.to_string()));
    assert_eq!(b.create("a", b"1").unwrap(), Created::Created);
    assert_eq!(b.create("b", b"2").unwrap(), Created::Created);
    let said: Vec<String> = lines
        .lock()
        .unwrap()
        .iter()
        .filter(|l| l.contains("is plain HTTP to another machine"))
        .cloned()
        .collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&named), "{said:?}");
    // This machine's address: nothing said.
    let (here, lines) = crate::bucket_with(&s, "s3://bucket/p", &test_key(None));
    assert_eq!(here.create("c", b"3").unwrap(), Created::Created);
    assert!(
        lines.lock().unwrap().is_empty(),
        "{:?}",
        lines.lock().unwrap()
    );
}
