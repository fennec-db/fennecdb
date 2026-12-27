//! PostgreSQL's `#`, its XOR, told from the comment a `#` begins here.
//!
//! Read as a comment without a word, `where flags # 4 = 0` was `where flags`,
//! and `set flags = flags # 4 where id = 1` every row's. Refused wherever an
//! XOR could stand, `status int # 0 = new, 1 = paid` kept a schema file from
//! opening and `owner = $jwt.sub # customers and staff` a server from starting.
//! So an ordinary comment comes first, and only what no comment says is told:
//! an operand of numbers and `$n` alone, between a value of the row and what an
//! expression or a statement goes on with. A comment that begins with a word is
//! one whatever it says, `flags # mask = 0` of two columns too, which the page
//! on SQL tells.
//!
//! Each step is a byte of the line the `#` is on, whose comment is stepped
//! over once told from an XOR: no byte is looked at for two.

use super::{Tok, Token};
use crate::parser::{among, TAKEN};

/// The words a clause after an operand begins with, or a key's direction.
const CLAUSES: [&str; 9] = [
    "where",
    "order",
    "limit",
    "offset",
    "group",
    "having",
    "returning",
    "asc",
    "desc",
];

/// The other words an expression goes on with after a comparison, a policy's
/// `for <role>` among them.
const JOINED: [&str; 8] = ["and", "or", "as", "from", "then", "else", "end", "for"];

/// The words that are no value of a row, but those a clause begins with
/// ([`TAKEN`]): a comment stands after one as after a `,`.
const NO_VALUE: [&str; 9] = [
    "not", "in", "by", "is", "like", "set", "true", "false", "null",
];

fn blank(c: u8) -> bool {
    matches!(c, b' ' | b'\t')
}

/// A letter, a digit, `_` or a byte of a character outside ASCII.
fn part(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || !c.is_ascii()
}

/// A byte of a name, its path, a number or a `$n`.
fn named(c: u8) -> bool {
    part(c) || matches!(c, b'.' | b'$')
}

fn digit(c: u8) -> bool {
    matches!(c, b'0'..=b'9' | b'_' | b'.')
}

/// The byte at `i`, past the text's end as past its line's.
fn at(b: &[u8], i: usize) -> u8 {
    b.get(i).copied().unwrap_or(b'\n')
}

/// The first byte from `i` on that is not `of` it.
#[inline(never)]
fn past(b: &[u8], mut i: usize, of: fn(u8) -> bool) -> usize {
    while b.get(i).is_some_and(|c| of(*c)) {
        i = i.saturating_add(1);
    }
    i
}

/// The word at byte `i`, and where what follows it begins, past the blanks.
fn word(src: &str, i: usize) -> (&str, usize) {
    let b = src.as_bytes();
    let to = past(b, i, named);
    (src.get(i..to).unwrap_or_default(), past(b, to, blank))
}

/// Whether the `#` at byte `i` of `src` is PostgreSQL's XOR and no comment.
pub fn xor_operator(src: &str, i: usize) -> bool {
    let Some(row) = value(src.get(..i).unwrap_or_default()) else {
        return false;
    };
    let operand = constants(src.as_bytes(), i.saturating_add(1));
    operand.is_some_and(|to| goes_on(src, to, row))
}

/// The value `before`, the text before a `#`, ends with on its line: `true` one
/// a row makes, a name or brackets, `false` a number, a `$n` or a claim, which a
/// comment says the meaning of as often ([`goes_on`]). `None` for none an XOR
/// stands after: a text, a list, `in (1, 2) # 1 = new, 2 = paid`, and what a
/// `limit` counts, `limit 100 # 100, as the page shows`.
fn value(before: &str) -> Option<bool> {
    // What follows the last byte that is no part of a name or a number, and
    // what follows the last line's end.
    fn after(b: &[u8], not: fn(&u8) -> bool) -> &[u8] {
        let from = b.iter().rposition(not).map_or(0, |n| n.saturating_add(1));
        b.get(from..).unwrap_or_default()
    }
    let mut b = after(before.as_bytes(), |c| *c == b'\n').trim_ascii_end();
    let closed = b.last() == Some(&b')');
    if closed {
        // Back past the `(` it closes, on this line.
        let mut open = 0usize;
        loop {
            let [rest @ .., last] = b else {
                return None;
            };
            b = rest;
            open = match last {
                b')' => open.saturating_add(1),
                b'(' => open.saturating_sub(1),
                _ => open,
            };
            if open == 0 {
                break;
            }
        }
        b = b.trim_ascii_end();
    }
    let last = |b| std::str::from_utf8(after(b, |c| !named(*c))).unwrap_or_default();
    let name = last(b);
    match name.as_bytes().first() {
        _ if closed => (!among(name, &["in", "values", "any", "all"])).then_some(true),
        None => None,
        Some(b'0'..=b'9' | b'$') => {
            let head = b.get(..b.len().saturating_sub(name.len()));
            let counts = last(head.unwrap_or_default().trim_ascii_end());
            (!among(counts, &["limit", "offset"])).then_some(false)
        }
        _ => {
            let word = [&TAKEN[..], &CLAUSES, &JOINED, &NO_VALUE];
            (!word.iter().any(|w| among(name, w))).then_some(true)
        }
    }
}

/// Where the operand of numbers and `$n` alone that begins at byte `i` ends,
/// past the blanks after it: with a sign, a `~`, brackets, a `<<`, a `>>`, a
/// `&` or a `|` in it, or a number in quotes. `None` for anything else.
fn constants(b: &[u8], mut i: usize) -> Option<usize> {
    // Its brackets open, and whether a number was the last thing read.
    let (mut open, mut read) = (0usize, false);
    loop {
        i = past(b, i, blank);
        let c = at(b, i);
        let next = i.saturating_add(1);
        i = match c {
            b'(' if !read => {
                open = open.saturating_add(1);
                next
            }
            b')' if read && open > 0 => {
                open = open.saturating_sub(1);
                next
            }
            b'-' | b'+' | b'~' if !read => next,
            b'&' | b'|' if read => {
                read = false;
                next
            }
            b'<' | b'>' if read && at(b, next) == c => {
                read = false;
                next.saturating_add(1)
            }
            b'\'' | b'$' | b'0'..=b'9' if !read => {
                read = true;
                let to = past(b, next, if c == b'$' { named } else { digit });
                match (c, at(b, to)) {
                    (b'\'', b'\'') if to > next => to.saturating_add(1),
                    (b'\'', _) => return None,
                    // `# 4th`, `# 50kg`, and a `$` alone.
                    (_, after) if part(after) || c == b'$' && to == next => return None,
                    _ => to,
                }
            }
            _ => return (read && open == 0).then_some(i),
        };
    }
}

/// Whether an expression or a statement goes on at byte `i`, past an operand
/// and the blanks after it: with a comparison, a test's word, a `,`, a `)` or a
/// clause; and after `and` and `or`, where a comparison comes further along.
/// Beside a value no `row` made, a comparison, a `,` and a `)` are a comment's,
/// `status = 1 # 1 = paid` and `$jwt.sub # 1, 2 and 3`, and a word is not: read
/// as one, `set flags = $1 # 4 where id = 1` wrote every row.
fn goes_on(src: &str, i: usize, row: bool) -> bool {
    let b = src.as_bytes();
    // `(flags # 4) = 0`: what follows the brackets, or nothing; `# 1) first`
    // is a comment.
    let mut to = past(b, i, |c| blank(c) || c == b')');
    let (mut w, mut next) = word(src, to);
    // One `not`, and no call for it: a line of 100 000 took a frame each, and a
    // server's process with them.
    if among(w, &["not"]) {
        to = next;
        (w, next) = word(src, to);
    }
    match w.to_ascii_lowercase().as_str() {
        "" if !row => false,
        "" => match at(b, to) {
            b',' => true,
            b'\n' | b'\r' | b';' => at(b, i) == b')',
            _ => compares(src, to),
        },
        "and" | "or" => {
            let to = past(b, next, |c| !matches!(c, b'\n' | b'=' | b'<' | b'>'));
            compares(src, to)
        }
        "in" => at(b, next) == b'(',
        "between" | "like" | "ilike" => one(src, next),
        "is" => {
            let (mut w, next) = word(src, next);
            if among(w, &["not"]) {
                w = word(src, next).0;
            }
            among(w, &["null", "true", "false", "distinct"])
        }
        _ => among(w, &CLAUSES),
    }
}

/// Whether a comparison stands at byte `i`, before one operand ([`one`]):
/// `1 => paid` is an arrow's.
fn compares(src: &str, i: usize) -> bool {
    let b = src.as_bytes();
    let next = i.saturating_add(1);
    let to = match (at(b, i), at(b, next)) {
        (b'=', b'>') => return false,
        (b'!', b'=') | (b'=' | b'<' | b'>', b'=' | b'>') => next.saturating_add(1),
        (b'=' | b'<' | b'>', _) => next,
        _ => return false,
    };
    one(src, past(b, to, blank))
}

/// Whether one operand stands at byte `i`, or the line ends there, and no
/// second word beside it: `# 100 = the minimum` is a comment.
fn one(src: &str, i: usize) -> bool {
    let b = src.as_bytes();
    let i = past(b, i, |c| blank(c) || matches!(c, b'-' | b'+' | b'~'));
    let to = match at(b, i) {
        b'(' => return true,
        quote @ (b'\'' | b'"') => {
            let to = past(b, i.saturating_add(1), |c| {
                !matches!(c, b'\n' | b'\'' | b'"')
            });
            if at(b, to) != quote {
                return false;
            }
            to.saturating_add(1)
        }
        _ => past(b, i, named),
    };
    let next = past(b, to, blank);
    match at(b, next) {
        b'\n' | b'\r' => true,
        _ if to == i => false,
        // A call, `power(2, 3)`, and what a comment says beside a word.
        b'(' => next == to,
        b'\'' | b'"' => false,
        _ => {
            let (w, _) = word(src, next);
            w.is_empty() || among(w, &CLAUSES) || among(w, &JOINED)
        }
    }
}

/// Whether what stands after the last of `out` is written in a statement that
/// declares fields, where a `#` beside a type's words is a comment, `status
/// int # 0 = new, 1 = paid`: a `create collection` or `table`, their `alter`
/// or a `create index`, until its `;`. `seen`: how many of the tokens were
/// asked and what was found, as each such line of a schema asks.
pub(super) fn declares(out: &[Token], seen: &mut (usize, bool)) -> bool {
    let words = |t: Option<&Token>, of: &[&str]| matches!(t, Some(Token { tok: Tok::Ident(w), .. }) if among(w, of));
    while let Some(t) = out.get(seen.0) {
        crate::walked(1);
        seen.0 = seen.0.saturating_add(1);
        if matches!(t.tok, Tok::Semi) {
            seen.1 = false;
        } else if words(Some(t), &["create", "alter"]) {
            seen.1 |= words(out.get(seen.0), &["collection", "table", "index", "unique"]);
        }
    }
    seen.1
}
