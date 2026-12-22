//! A request's budget of values (`fennec_core::engine::Values`) as the
//! lexer and the parser charge it natively: a token and an expression one
//! each, a vector literal's `f32`s one in eight, refused past the budget
//! in the words a server answers 413 by -- and a named statement's stored
//! text, the database's own, charged to none.

use fennec_core::engine::{Values, PAST_VALUES};
use fennec_core::prelude::*;

/// Whether `text` is refused under a budget of `n`, past it alone.
fn refused(text: &str, n: usize) -> bool {
    let _b = Values::budget(n);
    match fennec_ql::parse(text) {
        Ok(_) => false,
        Err(Error::Query(m)) => {
            assert!(m.starts_with(PAST_VALUES), "{m}");
            assert!(m.contains(&n.to_string()), "{m}");
            true
        }
        Err(e) => panic!("{e}"),
    }
}

#[test]
fn a_literal_list_is_read_into_the_budget() {
    // `in` keeps its numbers as tokens: each a token and an expression,
    // its commas tokens too.
    let numbers: Vec<String> = (0..10_000).map(|i| i.to_string()).collect();
    let ins = format!("get t where a in [{}]", numbers.join(","));
    assert!(refused(&ins, 10_000));
    assert!(!refused(&ins, 100_000));
    // A vector's literal is one token, its `f32`s one in eight.
    let vector = format!("put t {{v: [{}]}}", vec!["0.5"; 8000].join(","));
    assert!(refused(&vector, 500));
    assert!(!refused(&vector, 2_000));
    // A list read as written is a value a number.
    let exact = format!("put t {{v: [{}]}}", vec!["7"; 1000].join(","));
    {
        let _b = Values::budget(500);
        assert!(fennec_ql::parse_exact(&exact).is_err());
    }
    // A thread handed no budget reads it all.
    assert!(fennec_ql::parse(&ins).is_ok());
    assert!(fennec_ql::parse_exact(&exact).is_ok());
}

/// A named statement's text is read again at an open, an adoption and its
/// own definition: never charged to the request it is read inside of, and
/// what was spent before it stays spent.
#[cfg(feature = "statements")]
#[test]
fn a_stored_text_is_read_into_no_budget() {
    let text = format!(
        "create statement s($x int) as get t select a where a in [{}] and b = $x",
        vec!["1"; 1000].join(",")
    );
    let _b = Values::budget(40);
    let read = fennec_ql::stored_definition(&text);
    assert!(read.is_ok(), "{:?}", read.err());
    let small = fennec_ql::parse("get t where a = 1");
    assert!(small.is_ok(), "{:?}", small.err());
    assert!(refused_now(&text));
}

/// Whether the thread's budget, as it stands, refuses `text`.
#[cfg(feature = "statements")]
fn refused_now(text: &str) -> bool {
    matches!(fennec_ql::parse(text), Err(Error::Query(m)) if m.starts_with(PAST_VALUES))
}
