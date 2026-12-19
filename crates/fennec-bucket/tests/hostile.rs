//! A bucket that says what no store should: a listing out of order, a key
//! outside the prefix, a size of 2^60, a next page that is the page read,
//! pages of nothing that never end, a chunked body that never ends. Each is
//! refused, bounded, by name -- R2's listing of a key before a shorter one
//! it begins with among them.

use crate::{bucket, stand_in};
use fennec_bucket::stand_in::{Act, Fault, Hostile, Order, StandIn, When};
use fennec_bucket::EMPTY_PAGES_MOST;
use fennec_http::objects::Objects;
use std::sync::mpsc;
use std::time::{Duration, Instant};

fn listing_with(h: Hostile) -> String {
    let s = stand_in(None);
    s.page(2);
    let b = bucket(&s);
    for k in ["a", "b", "c", "d"] {
        b.create(k, b"x").unwrap();
    }
    let on = match h {
        Hostile::SamePage => When::method("GET").query("continuation-token"),
        _ => When::method("GET").query("list-type"),
    };
    s.next(on, Act::Listing(h), 1);
    let mut n = 0;
    match b.list("", "", &mut |_, _| {
        n += 1;
        true
    }) {
        Ok(()) => format!("listed {n}"),
        Err(e) => e.to_string(),
    }
}

#[test]
fn a_hostile_listing_is_refused() {
    assert!(listing_with(Hostile::OutOfOrder).contains("out of order"));
    assert!(listing_with(Hostile::Outside).contains("outside"));
    assert!(listing_with(Hostile::SamePage).contains("next page is the page it read"));
}

fn listed(b: &impl Objects, prefix: &str) -> std::io::Result<Vec<String>> {
    let mut keys = Vec::new();
    b.list(prefix, "", &mut |k, _| {
        keys.push(k.to_string());
        true
    })?;
    Ok(keys)
}

/// R2 lists a key after a longer one it begins where the longer one's
/// next byte is at or below `9` (14 December 2026), as the stand-in does
/// unless asked for bytes: the client takes no listing out of byte order,
/// R2's of such a pair among them, a page at a time too, and takes the
/// same keys listed in bytes. Keys none of which begins another list alike
/// in both. Mutation: R2's order off in the stand-in.
#[test]
fn r2s_listing_of_a_key_and_one_it_begins_is_refused() {
    let s = stand_in(None);
    let b = bucket(&s);
    for k in ["gen/1", "gen/1.start", "gen/1.end"] {
        b.create(k, b"x").unwrap();
    }
    for page in [1000, 2, 1] {
        s.page(page);
        let e = listed(&b, "gen/").unwrap_err();
        assert!(e.to_string().contains("out of order"), "{page}: {e}");
    }
    s.list_in(Order::Bytes);
    assert_eq!(
        listed(&b, "gen/").unwrap(),
        ["gen/1", "gen/1.end", "gen/1.start"]
    );
    s.list_in(Order::R2);
    for k in ["ok/1.claim", "ok/1.end", "ok/2.claim", "ok/10.claim"] {
        b.create(k, b"x").unwrap();
    }
    assert_eq!(
        listed(&b, "ok/").unwrap(),
        ["ok/1.claim", "ok/1.end", "ok/10.claim", "ok/2.claim"]
    );
}

/// A size of 2^60 is what the listing says; a read of the object is held
/// to the most its caller takes, whatever the listing said.
#[test]
fn a_huge_size_is_held_by_the_reader() {
    let s = stand_in(None);
    let b = bucket(&s);
    b.create("a", b"x").unwrap();
    s.next(
        When::method("GET").query("list-type"),
        Act::Listing(Hostile::Huge),
        1,
    );
    let mut sizes = Vec::new();
    b.list("", "", &mut |_, n| {
        sizes.push(n);
        true
    })
    .unwrap();
    assert_eq!(sizes, [1 << 60]);
    let mut out = Vec::new();
    assert_eq!(b.get("a", 1, &mut out).unwrap(), 1);
}

/// A chunked body that never ends is cut at the most a listing may be,
/// well inside the request's bound.
#[test]
fn an_endless_body_is_cut_at_its_bound() {
    let s = stand_in(None);
    let b = bucket(&s).patience(Duration::from_millis(10));
    s.next(
        When::method("GET").query("list-type"),
        Act::Listing(Hostile::Endless),
        1,
    );
    let t = Instant::now();
    let e = b.list("", "", &mut |_, _| true).unwrap_err().to_string();
    assert!(e.contains("past the"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
}

/// `count` listings of `s`'s, `what` they are (`list-type` or `uploads`).
fn listings(s: &StandIn, what: &str) -> usize {
    s.seen()
        .iter()
        .filter(|r| r.method == "GET" && r.query.contains(what))
        .count()
}

/// Pages that hold nothing and each name a next past the one asked -- a
/// versioned bucket's delete markers, a run S3 bounds by nothing but the
/// markers -- are walked past, three thousand of them, where the walk once
/// refused the thousand and first; pages of nothing naming one another,
/// two tokens in turn, are refused at the third, once a name comes back;
/// and pages of nothing naming a new page for ever are refused past the
/// walk's bound (here told 50, [`EMPTY_PAGES_MOST`] unless told). A listing
/// of uploads alike. Mutations: a bound of a thousand in a row again --
/// the honest run refused; the names not kept (`Pages::page` never
/// comparing) -- the loop walked to its bound, past the wait below; the
/// count taken out -- the new names walked for ever; its bound one higher.
#[test]
fn pages_of_nothing_that_never_end_are_refused() {
    let run = 3000u32;
    let s = stand_in(None);
    let b = bucket(&s);
    b.create("a", b"x").unwrap();
    for (what, uploads) in [("list-type", false), ("uploads", true)] {
        s.forget();
        s.next(
            When::method("GET").query(what),
            Act::Listing(Hostile::Markers),
            run,
        );
        match uploads {
            false => {
                let mut keys = Vec::new();
                b.list("", "", &mut |k, _| {
                    keys.push(k.to_string());
                    true
                })
                .unwrap();
                assert_eq!(keys, ["a"]);
            }
            true => assert_eq!(b.abort_uploads("", &|_| true).unwrap(), 0),
        }
        assert_eq!(listings(&s, what), run as usize + 1, "{what}");
    }
    let (done, ended) = mpsc::channel();
    for (hostile, most, what, uploads, said, asked) in [
        (
            Hostile::Empty,
            EMPTY_PAGES_MOST,
            "list-type",
            false,
            "one it read before",
            3,
        ),
        (
            Hostile::Empty,
            EMPTY_PAGES_MOST,
            "uploads",
            true,
            "one it read before",
            3,
        ),
        (
            Hostile::Markers,
            50,
            "list-type",
            false,
            "held nothing 51 times",
            51,
        ),
        (
            Hostile::Markers,
            50,
            "uploads",
            true,
            "held nothing 51 times",
            51,
        ),
    ] {
        s.forget();
        s.clear();
        s.fault(Fault {
            when: When::method("GET").query(what),
            act: Act::Listing(hostile),
            times: None,
        });
        let walker = bucket(&s).empty_pages(most);
        let done = done.clone();
        std::thread::spawn(move || {
            let got = match uploads {
                false => walker.list("", "", &mut |_, _| true).map(|_| ()),
                true => walker.abort_uploads("", &|_| false).map(|_| ()),
            };
            let _ = done.send(got);
        });
        // A bound on the wait alone: the refusal is the event.
        let e = ended
            .recv_timeout(Duration::from_secs(120))
            .unwrap_or_else(|_| panic!("{hostile:?} {what}: the listing never ended"))
            .unwrap_err()
            .to_string();
        assert!(e.contains(said), "{hostile:?} {what}: {e}");
        assert_eq!(listings(&s, what), asked, "{hostile:?} {what}");
    }
}
