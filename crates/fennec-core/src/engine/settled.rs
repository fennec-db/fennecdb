//! What [`Database::kinds_held`] let through, kept by the text that was asked,
//! the types its database declares and the kinds its parameters are of
//! (docs/design/indexes.md#between-kinds): nearly every statement holds an
//! `=`, and an application sends one text again and again.
//!
//! What hangs on more than those is never kept -- a text beside a time, which
//! names one or none, what stands beside a side worked out of the statement's
//! own values, `expired()`, which asks for an index -- nor is a refusal. A build
//! with its assertions on asks again whatever it finds kept.
//!
//! Not in the browser module, which keeps no text and asks each.

use super::{Database, Names};
use crate::error::Result;
use crate::query::Statement;
use crate::value::Value;
use std::sync::atomic::{fence, AtomicU64, Ordering};

/// Whether a text compares anything read off a row, and the number what it was
/// let through as is kept by, no other text's. One that compares nothing, as a
/// `put` does not, is asked nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct Compares(u64);

/// Two texts compare something or nothing alike, whatever each is kept by.
impl PartialEq for Compares {
    fn eq(&self, other: &Compares) -> bool {
        self.any() == other.any()
    }
}

/// Of a text read for one request.
const ONCE: u64 = 1;

impl Compares {
    #[cfg(feature = "statements")]
    pub(super) const NOTHING: Compares = Compares(0);

    /// Of a statement read for one request that may compare something.
    pub const ASKED: Compares = Compares(ONCE);

    /// Of `stmts`, which their text is kept beside.
    pub fn kept(stmts: &[Statement]) -> Compares {
        static LAST: AtomicU64 = AtomicU64::new(ONCE);
        match stmts.iter().any(super::compares_kinds) {
            true => Compares(LAST.fetch_add(1, Ordering::Relaxed).saturating_add(1)),
            false => Compares(0),
        }
    }

    /// Of `stmt`, whose text is read for one request.
    pub fn once(stmt: &Statement) -> Compares {
        Compares(u64::from(super::compares_kinds(stmt)))
    }

    /// Whether it compares anything.
    pub fn any(self) -> bool {
        self.0 != 0
    }
}

/// The verdict on a text: its number, that of the types it was asked by
/// ([`Names::typed`]) and what it was handed, never 0 ([`handed`]).
type Key = [u64; 3];

/// A place a verdict is kept in: written by one thread at a time, its turn odd
/// meanwhile, and read as it was only where the turn is the same after.
struct Slot {
    turn: AtomicU64,
    key: [AtomicU64; 3],
}

/// As many as a busy server's texts, over the kinds each is handed; past them
/// a text is asked anew where another took its place.
const SLOTS: usize = 1024;
static KEPT: [Slot; SLOTS] = [const {
    Slot {
        turn: AtomicU64::new(0),
        key: [const { AtomicU64::new(0) }; 3],
    }
}; SLOTS];

fn slot([text, typed, handed]: Key) -> &'static Slot {
    let of = text ^ typed.rotate_left(24) ^ handed.rotate_left(48);
    let at = of.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
    &KEPT[at as usize % SLOTS]
}

/// Whether `key` is kept.
fn kept(key: Key) -> bool {
    let s = slot(key);
    let turn = s.turn.load(Ordering::Acquire);
    let same = (s.key.iter().zip(key)).all(|(k, of)| k.load(Ordering::Relaxed) == of);
    fence(Ordering::Acquire);
    same && turn.is_multiple_of(2) && s.turn.load(Ordering::Relaxed) == turn
}

/// Keeps `key`, but where another thread is writing in its place.
#[cold]
fn keep(key: Key) {
    let s = slot(key);
    let turn = s.turn.load(Ordering::Relaxed);
    let own = |to| (s.turn).compare_exchange(turn, to, Ordering::Acquire, Ordering::Relaxed);
    if !turn.is_multiple_of(2) || own(turn.wrapping_add(1)).is_err() {
        return;
    }
    fence(Ordering::Release);
    for (k, of) in s.key.iter().zip(key) {
        k.store(of, Ordering::Relaxed);
    }
    s.turn.store(turn.wrapping_add(2), Ordering::Release);
}

/// The kinds of `params`, four bits each behind a one. 0, for a text to be
/// asked anew, past fifteen, and for a list of none or of several kinds.
fn handed(params: &[Value]) -> u64 {
    let mut out = 1u64;
    for p in params {
        let kind = match plain(p) {
            0 => wide(p),
            kind => kind,
        };
        if kind == MANY || out >> 60 != 0 {
            return 0;
        }
        out = out << 4 | kind;
    }
    out
}

/// Of a list no one kind says.
const MANY: u64 = 16;

/// The kind of a value that is none of [`plain`]'s, a list's by its items'.
#[inline(never)]
fn wide(v: &Value) -> u64 {
    match v {
        Value::List(l) => {
            let mut kinds = l.iter().map(plain);
            match kinds.next() {
                Some(first) if first != 0 && kinds.all(|k| k == first) => 8 + first,
                _ => MANY,
            }
        }
        Value::Vector(v) if v.is_empty() => MANY,
        Value::Vector(_) => 8,
        Value::Object(_) => 6,
        Value::Sparse(..) => 7,
        _ => 0,
    }
}

/// One to five for a value of a kind a list's items mostly are.
fn plain(v: &Value) -> u64 {
    match v {
        Value::Bool(_) => 1,
        Value::Int(_) | Value::Float(_) => 2,
        Value::Timestamp(_) => 3,
        Value::Text(_) => 4,
        Value::Bytes(_) => 5,
        _ => 0,
    }
}

impl<T> Names<T> {
    /// The number of the types its collections declare as they stand, drawn as
    /// it is first asked for after one is made, dropped or given others
    /// ([`Names::retyped`]), and no other database's.
    #[inline]
    fn typed(&self) -> u64 {
        match self.typed.load(Ordering::Relaxed) {
            0 => self.drawn(),
            typed => typed,
        }
    }

    #[cold]
    fn drawn(&self) -> u64 {
        static LAST: AtomicU64 = AtomicU64::new(0);
        let typed = LAST.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        let drawn = (self.typed).compare_exchange(0, typed, Ordering::Relaxed, Ordering::Relaxed);
        drawn.err().unwrap_or(typed)
    }
}

impl Database {
    /// [`Self::kinds_held`] of `stmt`, whose text compares what `text` says:
    /// once for each set of kinds its parameters are of, until a collection's
    /// types change.
    #[inline]
    pub fn kinds_settled(&self, text: Compares, stmt: &Statement, params: &[Value]) -> Result<()> {
        match text.any() {
            true => self.settled(text, stmt, params),
            false => Ok(()),
        }
    }

    #[inline(never)]
    fn settled(&self, text: Compares, stmt: &Statement, params: &[Value]) -> Result<()> {
        let handed = match text.0 {
            ONCE => 0,
            _ => handed(params),
        };
        if handed == 0 {
            return self.kinds_held(stmt, params);
        }
        let key = [text.0, self.collections.typed(), handed];
        if kept(key) {
            debug_assert_eq!(self.kinds_held(stmt, params), Ok(()), "{stmt:?} {params:?}");
            return Ok(());
        }
        if self.kinds_told(stmt, params)? {
            keep(key);
        }
        Ok(())
    }

    /// Whether the body `text` is the number of is let through by its types,
    /// whatever a call hands it, as `asked` answers once until a collection's
    /// types change.
    #[cfg(feature = "statements")]
    pub(super) fn body_settled(&self, text: Compares, asked: impl Fn() -> bool) -> bool {
        const BY_TYPES: u64 = 1;
        const BY_VALUES: u64 = 2;
        let typed = self.collections.typed();
        if kept([text.0, typed, BY_TYPES]) {
            debug_assert!(asked(), "body {text:?}");
            return true;
        }
        if text.0 == ONCE || kept([text.0, typed, BY_VALUES]) {
            return false;
        }
        let by_types = asked();
        keep([text.0, typed, if by_types { BY_TYPES } else { BY_VALUES }]);
        by_types
    }
}
