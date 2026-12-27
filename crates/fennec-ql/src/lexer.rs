//! FennecQL lexer. Allocation is kept to a minimum: every token looks into the
//! source slice, and a String is only produced for strings/identifiers.
//!
//! A text is counted with no sum that can wrap: a place in it steps past
//! what a read found there, a few bytes past its length at most, which
//! `isize::MAX` bounds, and a count -- of characters, braces, brackets,
//! lists -- is of bytes the text holds, each bound said beside its sum
//! (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use fennec_core::error::{Error, Result};

mod xor;
pub use xor::xor_operator;

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Ident(String),
    /// `"..."`: text. SQL reads one as a column's name, which is why the
    /// parser is told it apart from a [`Tok::Single`].
    Str(String),
    /// `'...'`: text, as SQL writes it, `''` a quote within it.
    Single(String),
    Int(i64),
    Float(f64),
    /// `$1` -> Param(0)
    Param(usize),
    /// `$from`, `$jwt.sub`: a named statement's parameter, or a claim it
    /// declares, by name -- ASCII letters, digits, `_` and a dot between
    /// two names -- which its definition's parser numbers
    /// (`Parser::named`) and refuses outside one. `$` and anything but a
    /// digit was refused before, so no text that lexed reads otherwise.
    /// Without named statements (the browser module) `$` and a letter is
    /// refused as before.
    #[cfg(feature = "statements")]
    Named(String),
    /// Numbers alone between brackets, read as the parser reads such a
    /// list: into `f32`s, a vector ([`tokenize_vectors`]).
    Vector(Vec<f32>),
    /// Numbers alone between brackets, as written: what [`tokenize_values`]
    /// makes of the list [`Tok::Vector`] stands for, by its place among the
    /// lists it read ([`Listed`]). Natively alone: the browser module reads
    /// them a token a number, and a token holding `Value`s took their
    /// comparison into it with the tokens', 0.4 KB. Held in the token, the
    /// `Value`s made every token's drop a walk of their kinds, some 15
    /// instructions a token of every text (`tools/instr/trace.py`).
    #[cfg(not(target_arch = "wasm32"))]
    Values(usize),
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Colon,
    At,
    Star,
    Plus,
    Minus,
    Slash,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    Tilde,
    /// pgvector's distance, `<->` L2, `<=>` cosine and `<#>` the negative
    /// inner product: what SQL's `order by emb <-> $1` ranks by. No text
    /// that lexed before reads otherwise -- a `<` cannot precede `->` or
    /// `=>` in a statement that parsed -- but for `<#>`, which was a `<`
    /// and a comment.
    Distance(&'static str),
    /// `;`, which ends the statement before it: dropped as white space,
    /// it let a clause go on past it -- `del notes; where id = 3` was one
    /// statement to the parser, which ran it as `-c`, and two to a shell
    /// that ran each statement at its `;`.
    Semi,
    Eof,
    /// `event.metadata."order-id"`: a path with a key FennecQL does not
    /// write as a name, quoted as a policy quotes a claim
    /// (`$jwt."cognito:groups"`) -- its names and keys as written, cut by
    /// dots, which no key holds (`event.metadata.order-id`). A webhook
    /// consumer reads one where it reads its event (a parameter's `from`,
    /// its condition) and every other place refuses it: a dot before a
    /// `"` was no token at all, so no text that lexed reads otherwise.
    /// Without named statements it is that error still. A `String`, as
    /// [`Tok::Ident`]'s: a list of keys made every token's copy and drop
    /// an arm longer, the lexer's loop 0.9 KB. Last but the two after it,
    /// so no other token's discriminant moves.
    #[cfg(feature = "statements")]
    Keys(String),
    /// `o.*`, every column of the table a JOIN's `o` names, which a list
    /// alone takes (`Parser::select_list`): no path, so nothing that takes
    /// one takes it. It was the path of a key `*`: a list's `j.*` a column
    /// of nulls, a document's `{j.*: 0}` a member `*`. A stored definition's
    /// text reads as it did (`crate::stored`).
    Every(String),
    /// `9223372036854775808` after a `-`: one past the most an int is, and
    /// under that `-` the least one. A `-` after a name is a token of its
    /// own, and `has` and `between` are names, so `between
    /// -9223372036854775808 and 5` was refused where `=
    /// -9223372036854775808` was read (`Parser::operand` puts the two
    /// together).
    Least,
}

impl Tok {
    pub fn describe(&self) -> String {
        match self {
            Tok::Ident(s) | Tok::Every(s) => format!("`{s}`"),
            Tok::Str(s) => format!("\"{s}\""),
            Tok::Single(s) => format!("'{s}'"),
            Tok::Int(i) => i.to_string(),
            Tok::Float(f) => {
                let mut text = String::new();
                fennec_core::num::f64_into(&mut text, *f);
                text
            }
            // The lexer alone makes one, of a `$n` read as a `usize` and
            // refused at 0: `n - 1`, short of `usize::MAX`.
            #[allow(clippy::arithmetic_side_effects)]
            Tok::Param(i) => format!("${}", i + 1),
            #[cfg(feature = "statements")]
            Tok::Named(n) => format!("`${n}`"),
            #[cfg(feature = "statements")]
            Tok::Keys(_) => "a path with a quoted key".into(),
            Tok::Vector(v) => format!("a vector of {}", v.len()),
            #[cfg(not(target_arch = "wasm32"))]
            Tok::Values(_) => "a list of numbers".into(),
            Tok::LBrace => "`{`".into(),
            Tok::RBrace => "`}`".into(),
            Tok::LParen => "`(`".into(),
            Tok::RParen => "`)`".into(),
            Tok::LBracket => "`[`".into(),
            Tok::RBracket => "`]`".into(),
            Tok::Comma => "`,`".into(),
            Tok::Colon => "`:`".into(),
            Tok::At => "`@`".into(),
            Tok::Star => "`*`".into(),
            Tok::Plus => "`+`".into(),
            Tok::Minus => "`-`".into(),
            Tok::Slash => "`/`".into(),
            Tok::Lt => "`<`".into(),
            Tok::Le => "`<=`".into(),
            Tok::Gt => "`>`".into(),
            Tok::Ge => "`>=`".into(),
            Tok::Eq => "`=`".into(),
            Tok::Ne => "`!=`".into(),
            Tok::Tilde => "`~`".into(),
            Tok::Distance(op) => format!("`{op}`"),
            Tok::Semi => "`;`".into(),
            Tok::Eof => "end of input".into(),
            Tok::Least => LEAST.into(),
        }
    }
}

/// What [`Tok::Least`] is written as.
pub(crate) const LEAST: &str = "9223372036854775808";

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub pos: usize,
}

/// Whether a `-` after `last` takes something away (`n - 1`, `n-1`)
/// rather than starting a negative number (`= -1`, `[1, -2]`): it does
/// after what ends a value -- a name, a literal, a parameter, a closing
/// bracket. After a keyword, which is a name too, `-1` is a `-` and a `1`,
/// which the parser folds back into the number (`where x > 0 and -1 < y`).
/// `$from`, `$jwt.sub` from `s`, past its `$`, and where it ends: out of
/// the lexer's loop, which every text runs. With this and the parser's
/// paths only a definition takes inline -- in `primary`, `put`'s documents
/// and a `get`'s collection -- the repository's texts, none a definition,
/// parsed 1.6% slower than on main; out of line, as fast
/// (`docs/design/named-statements.md`, *What is built*).
#[cfg(feature = "statements")]
#[cold]
#[inline(never)]
fn named_at(src: &str, s: usize) -> (Tok, usize) {
    let b = src.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut i = s;
    loop {
        while b.get(i).is_some_and(|&c| word(c)) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
        }
        // `i` at most the text's length, where the loop above stops.
        #[allow(clippy::arithmetic_side_effects)]
        let after = b.get(i + 1);
        match (b.get(i), after) {
            // Past the dot `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            (Some(b'.'), Some(&c)) if c.is_ascii_alphabetic() || c == b'_' => i += 1,
            _ => break,
        }
    }
    (Tok::Named(src.get(s..i).unwrap_or_default().to_string()), i)
}

/// What a quoted key is refused with, whatever it holds that no key may:
/// one message, which says what a key holds.
#[cfg(feature = "statements")]
pub(crate) const KEY_HOLDS: &str = "a quoted key is the JSON's as written: a character at least, \
                                    and no `\\`, no control character and no `.`, which cuts a \
                                    path's keys";

/// At a `.` at byte `i`: where it stands right after a name, the last of
/// `out`, and before a `"` (`event.metadata."order-id"`), the path read on
/// into [`Tok::Keys`] in that name's place -- each key in quotes, each name
/// after a dot -- and where it ends; `None` for every other dot, the error
/// it was, but a dot after a name and before a digit (`items.0`), refused
/// naming the key quoted. A quoted key is taken as written, the JSON's
/// own: a character at least, with no `\`, no control character -- a line
/// ends none, so the shell's gate closes one at a line's end
/// ([`Unclosed`]) -- and no `.`, which cuts a path's keys ([`KEY_HOLDS`]).
/// Out of the lexer's loop, every check with it, reached where a dot alone
/// was refused: no text that lexed pays for it.
#[cfg(feature = "statements")]
#[cold]
#[inline(never)]
fn quoted_keys(src: &str, out: &mut [Token], mut i: usize, start: usize) -> Result<Option<usize>> {
    let b = src.as_bytes();
    let after_name = (src.get(..i).and_then(|s| s.chars().next_back()))
        .is_some_and(|c| c.is_alphanumeric() || c == '_');
    let Some(Token { tok: last, .. }) = out.last_mut() else {
        return Ok(None);
    };
    let Tok::Ident(first) = last else {
        return Ok(None);
    };
    // `i` at the dot the lexer found.
    #[allow(clippy::arithmetic_side_effects)]
    if !after_name || !matches!(b.get(i + 1), Some(b'"' | b'0'..=b'9')) {
        return Ok(None);
    }
    let mut path = std::mem::take(first);
    loop {
        // At a `.` before a `"`, a digit or a name's first character.
        path.push('.');
        // Past that dot, inside the text.
        #[allow(clippy::arithmetic_side_effects)]
        let s = i + 1;
        let mut j = s;
        let why = match b.get(s) {
            Some(b'"') => loop {
                // Past the byte found at `j`, the quote's or the last
                // arm's.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    j += 1;
                }
                match b.get(j) {
                    None => break Some(UNTERMINATED),
                    // `s` at the opening quote, inside the text.
                    #[allow(clippy::arithmetic_side_effects)]
                    Some(b'"') if j > s + 1 => break None,
                    Some(&(b'"' | b'\\' | b'.' | ..=0x1f | 0x7f)) => break Some(KEY_HOLDS),
                    Some(_) => {}
                }
            },
            // `items.0`: a key no name reads as, refused naming it quoted.
            // `j` steps over bytes `s` and the text hold.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b'0'..=b'9') => {
                j += (b[s..].iter())
                    .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_')
                    .count();
                return Err(Error::Query(format!(
                    "position {start}: unexpected character `.`: a key that starts with a digit \
                     is quoted, `.\"{}\"`, in a webhook's event, and named by no other path: \
                     read the whole field",
                    src.get(s..j).unwrap_or_default()
                )));
            }
            _ => {
                while let Some(c) = src.get(j..).and_then(|t| t.chars().next()) {
                    if !(c.is_alphanumeric() || c == '_') {
                        break;
                    }
                    // Past the character found at `j`.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        j += c.len_utf8();
                    }
                }
                None
            }
        };
        if let Some(why) = why {
            return Err(Error::Query(format!("position {start}: {why}")));
        }
        i = match b[s] {
            // Past the quotes `s` and `j` stand at, the loop above having
            // found both inside the text.
            #[allow(clippy::arithmetic_side_effects)]
            b'"' => {
                path.push_str(src.get(s + 1..j).unwrap_or_default());
                j + 1
            }
            _ => {
                path.push_str(src.get(s..j).unwrap_or_default());
                j
            }
        };
        // `i` at most the text's length, where the key ends.
        #[allow(clippy::arithmetic_side_effects)]
        match (b.get(i), src.get(i + 1..).and_then(|t| t.chars().next())) {
            (Some(b'.'), Some(c))
                if c == '"' || c.is_ascii_digit() || c.is_alphabetic() || c == '_' => {}
            _ => break,
        }
    }
    *last = Tok::Keys(path);
    Ok(Some(i))
}

/// At a character at byte `i` that begins no token: where it ends after
/// a path with a quoted key ([`quoted_keys`]), else its refusal -- the
/// character as the text holds it, a `char` formatted being 274 bytes of
/// the browser module. The lexer's loop holds a call alone for it: with
/// the quoted key's call and the refusal inline, the loop the texts that
/// are no definition run was laid out anew, its registers spilled,
/// though no text that lexed reached the arm.
#[cfg(feature = "statements")]
#[cold]
#[inline(never)]
fn unlexed(
    src: &str,
    out: &mut [Token],
    i: usize,
    start: usize,
    counted: usize,
    other: char,
) -> Result<usize> {
    if other == '.' {
        if let Some(end) = quoted_keys(src, out, i, start)? {
            return Ok(end);
        }
    }
    // `counted` at the character the lexer found there, inside the text.
    #[allow(clippy::arithmetic_side_effects)]
    let other = src
        .get(counted..counted + other.len_utf8())
        .unwrap_or_default();
    Err(Error::Query(format!(
        "position {start}: unexpected character `{other}`"
    )))
}

/// `why` said at byte `i` of the text, `chars` the characters before the
/// byte `counted`: the refusal of what a token holds, or of what is none,
/// where the lexer stands past its last count. Out of the lexer's loop, as
/// each refusal's words are.
#[cold]
#[inline(never)]
fn refused(src: &str, chars: usize, counted: usize, i: usize, why: &str) -> Error {
    let past = src.get(counted..i).unwrap_or_default().chars().count();
    // Two counts of the characters the text holds.
    #[allow(clippy::arithmetic_side_effects)]
    let at = chars + past;
    Error::Query(format!("position {at}: {why}"))
}

/// Whether the `#` that `rest` starts with begins one of PostgreSQL's
/// operators over json, and no comment: `#>`, `#>>`, and `#-`, which takes a
/// member out, before the path that names it on its line -- a text, a
/// parameter or an `array[..]`. `#-----` and `#- a note` stay comments.
pub fn json_operator(rest: &str) -> bool {
    match rest.as_bytes() {
        [_, b'>', ..] => true,
        [_, b'-', past @ ..] => {
            let blank = past.iter().take_while(|b| matches!(b, b' ' | b'\t'));
            match past.get(blank.count()..).unwrap_or_default() {
                [b'\'' | b'"' | b'$', ..] => true,
                path => (path.get(..6)).is_some_and(|w| w.eq_ignore_ascii_case(b"array[")),
            }
        }
        _ => false,
    }
}

/// Where the comment that begins at byte `i`, a `--`'s or a `#`'s, ends: at
/// its line's end. A `#` that begins none ([`json_operator`],
/// [`xor_operator`]) is refused, but in a stored definition's text, which
/// reads as it did (`crate::stored`), and an XOR where the tokens `out` before
/// it declare fields (`xor::declares`, whose `seen` it is). Out of the lexer's
/// loop: asked in it, the loop had a register less for each token of every
/// text, and a parse took 1% more instructions.
#[inline(never)]
fn comment(
    src: &str,
    (chars, counted): (usize, usize),
    i: usize,
    out: &[Token],
    seen: &mut (usize, bool),
) -> Result<usize> {
    let rest = src.get(i..).unwrap_or_default();
    if rest.as_bytes().first() == Some(&b'#') && !crate::stored() {
        let why = match json_operator(rest) {
            true => Some(crate::parser::JSON_PATH),
            false => (xor_operator(src, i) && !xor::declares(out, seen)).then_some(XOR),
        };
        if let Some(why) = why {
            return Err(refused(src, chars, counted, i, why));
        }
    }
    let line = rest.bytes().take_while(|&c| c != b'\n').count();
    // At most the text's length.
    #[allow(clippy::arithmetic_side_effects)]
    Ok(i + line)
}

/// What PostgreSQL's `#` is refused with.
const XOR: &str = "`#` begins a comment, and the rest of this line would be one: there is no \
                   XOR, and such a comment goes on a line of its own";

/// The character `e` after a `\` at byte `i` of a text between `quote`s, past
/// what the lexer's loop reads itself: the character it says, and how many
/// bytes from it on it takes.
///
/// In double quotes, JSON's `\u00e9` is JSON's, by the one reading of a `\u`
/// ([`fennec_core::json::unicode_escape`]), and so are its `\b` and `\f`. Any
/// other letter was read as the letter, its `\` dropped -- what `json.dumps`
/// wrote for `café` stored as `cafu00e9`, `"C:\Users"` as `C:Users` -- and is
/// refused, `\\` naming the `\` itself. So are `\%` and `\_`, PostgreSQL's in
/// a pattern, where `like '50\%'` took `500 euros`. Any other mark after one
/// stays the mark (`\/`).
///
/// In single quotes nothing but `\\` is an escape. SQL's have none, and a
/// program quotes its values for them by doubling the `'`: `\'` read as a
/// quote let `'\'` run on to the next value's own quote, and what that value
/// held past it was the statement's. `'C:\new'` was a line's end as
/// `'C:\backup'` was a backspace. A stored definition's text reads as it did
/// (`crate::stored`).
#[cold]
#[inline(never)]
fn escape(
    src: &str,
    (chars, counted): (usize, usize),
    i: usize,
    e: char,
    quote: u8,
) -> Result<(char, usize)> {
    let own = e.len_utf8();
    let read = match e {
        _ if crate::stored() => Some((
            match e {
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '0' => '\0',
                e => e,
            },
            0,
        )),
        _ if quote == b'\'' => None,
        'b' => Some(('\u{8}', 0)),
        'f' => Some(('\u{c}', 0)),
        // Past the `u` at `i`, inside the text.
        #[allow(clippy::arithmetic_side_effects)]
        'u' => fennec_core::json::unicode_escape(src.as_bytes().get(i + own..).unwrap_or_default()),
        _ => None,
    };
    match read {
        // The letter, and at most the 10 bytes `unicode_escape` read past it.
        #[allow(clippy::arithmetic_side_effects)]
        Some((c, past)) => Ok((c, own + past)),
        None => {
            // As the text holds it: a `char` formatted was 274 bytes of the
            // browser module for this alone.
            let e = (src.get(i..).and_then(|t| t.get(..own))).unwrap_or_default();
            let hint = match e {
                "%" | "_" => UNESCAPED,
                _ if quote == b'\'' => SINGLE,
                _ => "",
            };
            let why = format!("unknown escape `\\{e}`: a backslash itself is written `\\\\`{hint}");
            // Back over the `\` before it.
            Err(refused(src, chars, counted, i.saturating_sub(1), &why))
        }
    }
}

/// What an escape in single quotes is told beside: how each is written.
const SINGLE: &str = ", and single quotes hold no other: write `''` for a quote, `\"a\\nb\"` for \
                      a line's end, or a parameter";

/// What a `\%` or a `\_` is told beside: how a pattern says the mark itself.
const UNESCAPED: &str = ", and a pattern has no escape but the one it names: `like '50!%' escape \
                         '!'`, or `~ '50%'`, which finds a text as it is";

/// A date with no quotes, the ten bytes from `s`, at the character `at`:
/// refused. `2026-01-01` was a number and two subtractions, 2024 stored as
/// two seconds into 1970; `2026 - 1 - 1` is the subtraction it says. Asked
/// where a number ends at a `-`; a stored definition's text reads as it did
/// (`crate::stored`).
#[cold]
#[inline(never)]
fn unquoted(src: &str, s: usize, at: usize) -> Result<()> {
    let rest = src.get(s..).unwrap_or_default();
    let date = rest.get(..10).unwrap_or_default();
    let shaped = !date.is_empty()
        && date.bytes().enumerate().all(|(k, c)| match k {
            4 | 7 => c == b'-',
            _ => c.is_ascii_digit(),
        });
    if !shaped || rest.as_bytes().get(10).is_some_and(u8::is_ascii_digit) || crate::stored() {
        return Ok(());
    }
    Err(Error::Query(format!(
        "position {at}: `{date}` is a subtraction here: a date is written in quotes, '{date}'"
    )))
}

/// A float literal's number, or its refusal at `at`: a number past a
/// float's range names the range (`num::read_f64`), as an int past its own
/// is refused, where it read as an infinity or 0. A named statement's
/// stored text reads one as it read before -- the infinity, the 0 -- so a
/// definition a file holds reads to the tree its digest was taken of,
/// under the grammar epoch it was stored with (`crate::stored_float`); a
/// text read afresh, a `create statement`'s among them, is refused.
#[inline]
pub(crate) fn float_token(text: &str, at: usize) -> Result<f64> {
    match fennec_core::num::read_f64(text) {
        Ok(x) => Ok(x),
        Err(why) => unread(text, at, why),
    }
}

/// [`float_token`]'s number that is none, apart: a refusal is rare, and its
/// words are not worth a number's registers. Named by its first 40
/// characters past them, a malformed one too (`num::shown`): a statement of
/// one 64 MiB number is not told back whole.
#[cold]
#[inline(never)]
fn unread(text: &str, at: usize, why: fennec_core::num::Unread) -> Result<f64> {
    if let Some(x) = crate::stored_float(text, why) {
        return Ok(x);
    }
    let shown = fennec_core::num::shown(text);
    Err(Error::Query(match why.range() {
        Some(range) => format!("position {at}: number `{shown}` {range}"),
        None => format!("position {at}: invalid decimal number `{shown}`"),
    }))
}

fn subtracts(last: Option<&Token>) -> bool {
    match last.map(|t| &t.tok) {
        Some(
            Tok::Ident(_)
            | Tok::Str(_)
            | Tok::Single(_)
            | Tok::Int(_)
            | Tok::Float(_)
            | Tok::Param(_)
            | Tok::Vector(_)
            | Tok::RParen
            | Tok::RBracket
            | Tok::Least,
        ) => true,
        #[cfg(not(target_arch = "wasm32"))]
        Some(Tok::Values(_)) => true,
        #[cfg(feature = "statements")]
        Some(Tok::Named(_) | Tok::Keys(_)) => true,
        _ => false,
    }
}

/// Whether `b` holds a byte after `i`, and which: a test of the lexer's
/// `if` or `while`, whose body sums on, taken out of it so that it holds
/// no sum of its own. Every caller's `i` is at most the text's length, so
/// each holds its one sum bounded. Inlined always: moved into a `let`
/// instead, the same expression, the tests laid `tokenize`'s loop out
/// anew on x86_64, and as closures, which the browser module kept out of
/// line, they were 103 bytes of it. So, the lexer is main's instruction
/// for instruction on x86_64 and aarch64, and the module 22 bytes more.
#[inline(always)]
#[allow(clippy::arithmetic_side_effects)]
fn byte_after(b: &[u8], i: usize) -> bool {
    i + 1 < b.len()
}

/// [`byte_after`]: the byte after `i` is `want`.
#[inline(always)]
#[allow(clippy::arithmetic_side_effects)]
fn after_is(b: &[u8], i: usize, want: u8) -> bool {
    b.get(i + 1) == Some(&want)
}

/// [`byte_after`]: the byte after `i` is a digit.
#[inline(always)]
#[allow(clippy::arithmetic_side_effects)]
fn digit_after(b: &[u8], i: usize) -> bool {
    b.get(i + 1).is_some_and(u8::is_ascii_digit)
}

pub fn tokenize(src: &str) -> Result<Vec<Token>> {
    lex::<false>(src, false)
}

/// [`tokenize`], with numbers alone between brackets read at once, as
/// written, into the list the parser makes of their tokens (`Tok::Values`)
/// where [`tokenize_vectors`] reads a vector: what `parse_exact` reads,
/// natively. The browser module reads them a token a number, as it did.
pub(crate) fn tokenize_values(src: &str) -> Result<(Vec<Token>, Listed)> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut listed = Listed::new();
        let toks = lex_with(src, false, true, None, Some(&mut listed))?;
        Ok((toks, listed))
    }
    #[cfg(target_arch = "wasm32")]
    Ok((lex::<false>(src, false)?, ()))
}

/// The lists [`tokenize_values`] read as written, each its token's by its
/// place ([`Tok::Values`]); none in the browser module.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Listed = Vec<Vec<fennec_core::value::Value>>;
#[cfg(target_arch = "wasm32")]
pub(crate) type Listed = ();

/// [`tokenize_vectors`], each list read into a vector kept as written
/// beside ([`Kept`]): what a long `put` is read with
/// (`parser::parse_one_listing`). Natively alone.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn tokenize_kept(src: &str) -> Result<(Vec<Token>, Kept)> {
    countable(src.len())?;
    let mut kept = Kept::default();
    let toks = lex_with(src, true, false, Some(&mut kept), None)?;
    Ok((toks, kept))
}

/// The longest text a `put` or an `insert` is read in with its lists kept
/// as written ([`Kept`]), 8 GiB. A list's slot counts its numbers in its low
/// 32 bits and its place among the lists in the high 32, and a number and
/// what parts it from the next take a byte each at least, a list's brackets
/// two: 2^32 numbers in a list, or 2^32 + 1 lists, which would carry into
/// the other half, need a longer text. Refused naming it, as a limit is,
/// never a count carried: no body a server takes comes near it, and asked
/// once a text it costs a `put` a compare.
#[cfg(not(target_arch = "wasm32"))]
pub const KEPT_TEXT: u64 = 1 << 33;

/// A text of `len` bytes, read with its lists kept as written, or the
/// limit it is past ([`KEPT_TEXT`]). The refusal is made out of line: its
/// `format!` in line laid out `parse_one_listing` anew, `num::parse_i64` no
/// longer inlined into it.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn countable(len: usize) -> Result<()> {
    if len as u64 > KEPT_TEXT {
        return Err(past_kept(len));
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[cold]
#[inline(never)]
fn past_kept(len: usize) -> Error {
    Error::Query(format!(
        "a put or an insert is at most {KEPT_TEXT} bytes (8 GiB), its lists counted in 32 bits: \
         this one is {len}"
    ))
}

/// The numbers of the lists a text read into vectors, as written, in one
/// arena: a list that keeps any a slot holding its place among the lists
/// and how many of its numbers follow, then those numbers, an integer's
/// `i64` or a float's `f64` by its bits. Kept only from a list's first
/// number an `f32` does not hold -- one with a fraction or an exponent, or
/// an integer past 2^24 -- those before it the integers their `f32`s are; a
/// list of such integers alone keeps none, and is made from its vector.
/// Pushed in the pass that reads the vector, and read back in the lists'
/// order ([`Kept::next`]). The arena is set aside once, by the text's
/// length, where a list first keeps: kept in a `Vec` a list, in a `Vec` a
/// slot each list, or in one grown as it went, the allocations sent the
/// allocator down its slow paths, some 600 instructions a document
/// (`tools/instr/trace.py`), more than the numbers cost.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Default)]
pub(crate) struct Kept {
    nums: Vec<u64>,
    ints: Vec<bool>,
    /// The lists read into vectors so far.
    lists: u64,
    /// The next slot [`Kept::next`] reads, and the lists it has passed.
    at: usize,
    passed: u64,
}

/// Where a list being read keeps its numbers: its slot once it keeps any.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Default)]
struct Keeping {
    slot: Option<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Kept {
    /// The number just read into `v`'s last `f32`, by its bits, an integer
    /// where `int`: kept from the first an `f32` does not hold on.
    #[inline(always)]
    fn keep(&mut self, at: &mut Keeping, v: &[f32], bits: u64, int: bool, text: usize) {
        if at.slot.is_none() {
            if int && (bits as i64).unsigned_abs() < 1 << 24 {
                return;
            }
            self.start(at, v, text);
        }
        self.nums.push(bits);
        self.ints.push(int);
    }

    /// Keeping from the number just read on: the list's slot, and those
    /// before it the integers their `f32`s are.
    #[cold]
    #[inline(never)]
    fn start(&mut self, at: &mut Keeping, v: &[f32], text: usize) {
        if self.nums.capacity() == 0 {
            // A number and its comma are two bytes at the least, so a text
            // can hold half its length in numbers -- but a list that keeps
            // any holds decimals, `0.123456,` and longer, and the text more
            // than lists: an eighth of its length is room for nearly every
            // page's, and one past it grows the arena, a doubling, once.
            self.nums.reserve(text / 8);
            self.ints.reserve(text / 8);
        }
        at.slot = Some(self.nums.len());
        self.nums.push(self.lists << 32);
        self.ints.push(false);
        // `v` holds the number its caller just pushed.
        #[allow(clippy::arithmetic_side_effects)]
        let before = &v[..v.len() - 1];
        self.nums.extend(before.iter().map(|&f| f as i64 as u64));
        self.ints.extend(before.iter().map(|_| true));
    }

    /// A list read: where it is a vector, counted and its slot told how
    /// many it kept; where it is not, its slot and its numbers given back.
    #[inline(always)]
    fn close(&mut self, at: Keeping, vector: bool) {
        match (vector, at.slot) {
            // The slot is a word `nums` holds, pushed by this list's
            // `start`: the numbers after it are what is left.
            #[allow(clippy::arithmetic_side_effects)]
            (true, Some(slot)) => self.nums[slot] |= (self.nums.len() - slot - 1) as u64,
            (false, Some(slot)) => {
                self.nums.truncate(slot);
                self.ints.truncate(slot);
            }
            _ => {}
        }
        // One a list read, of a `[` the text holds.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.lists += vector as u64;
        }
    }

    /// The numbers of the next list read into a vector, in the text's
    /// order, as written -- made from `quick`, its `f32`s, where it kept
    /// none.
    pub(crate) fn next(&mut self, quick: &[f32]) -> Vec<fennec_core::value::Value> {
        use fennec_core::value::Value;
        let list = self.passed;
        // One a vector token the parser takes, of a `[` the text holds.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.passed += 1;
        }
        let slot = self.nums.get(self.at).copied();
        match slot.filter(|&s| s >> 32 == list) {
            Some(s) => {
                // Past the slot `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                let from = self.at + 1;
                // The numbers `close` counted after the slot, which `nums`
                // holds.
                #[allow(clippy::arithmetic_side_effects)]
                let to = from + (s & 0xffff_ffff) as usize;
                self.at = to;
                self.nums[from..to]
                    .iter()
                    .zip(&self.ints[from..to])
                    .map(|(&n, &int)| match int {
                        true => Value::Int(n as i64),
                        false => Value::Float(f64::from_bits(n)),
                    })
                    .collect()
            }
            None => quick.iter().map(|&f| Value::Int(f as i64)).collect(),
        }
    }
}

/// [`tokenize`], with numbers alone between brackets read at once into
/// the vector the parser makes of them (`Parser::numbers_in_brackets`): a
/// token and a pass over the text for the whole list, where each number and
/// each comma was a token of its own, and each number's text read three
/// times -- for its end, for a `_`, for its value. A `put` of 1 000 rows
/// holding a 128-dim vector each took 5.4 ms to parse, 4.6 of it the lexer.
/// Not after `in`, whose list keeps its numbers as they are written: an
/// integer an integer and a decimal an `f64`. The browser module too, for
/// its memory rather than the time: a token a number, a `put` of 1 000
/// 768-dim rows as text took it from 58 to 130 MB, which it never gives
/// back, for 0.3 KB brotli.
pub fn tokenize_vectors(src: &str) -> Result<Vec<Token>> {
    lex::<true>(src, false)
}

/// The words a text that ends inside a string is refused with, by which
/// `parser::reading` knows its end is what refused it.
pub(crate) const UNTERMINATED: &str = "unterminated string";

/// What a text leaves open, read as the lexer reads its strings, quoted
/// keys, comments and brackets but a piece at a time and with no token
/// made: a string or a key not closed, or more brackets opened than
/// closed. No statement is whole while either holds, so a reader taking a
/// text a line at a time -- the shell -- asks this before it reads the
/// text again: a document written over 10 000 lines is read once, at its
/// last line, where reading it at each was the text lexed and parsed
/// 10 000 times.
///
/// It is the lexer's reading but for texts the lexer refuses anyway: a
/// number whose exponent's sign is followed by a `-` (`1e--2`), where it
/// sees a comment the lexer does not reach; one holding PostgreSQL's
/// `#>`, `#-` or `#`, read on past where the lexer stops (`#- array[..]` and
/// `# 4 = 0` as the comments they are but for its word); and a `\'` in single
/// quotes, read both ways it is written for ([`Self::other`]).
/// `the_gate_reads_as_the_lexer` holds it to the lexer over generated texts.
#[derive(Clone, Debug, Default)]
pub struct Unclosed {
    /// Brackets opened and not closed: `(`, `[` and `{`.
    depth: i64,
    /// The quote of the string the text is inside, 0 outside one.
    quote: u8,
    /// Inside a string, just after a backslash: the next byte is escaped, in
    /// single quotes another backslash alone.
    escape: bool,
    /// The text read with a `\'` in single quotes a quote, as MySQL and
    /// JavaScript write one, from the first on. The lexer refuses it, and
    /// `'C:\'` ends there where `'it\'s'` does not: read one way, the other's
    /// statement took a script's lines after it for its text, none of them run
    /// and none told. It ends where it does in either.
    other: Option<Box<Unclosed>>,
    /// Whether this is that other reading.
    escapes: bool,
    /// Inside a comment, which the line's end closes.
    comment: bool,
    /// Outside a string and a comment, the byte before was a `-`: one more
    /// starts a comment.
    dash: bool,
    /// 1 where the byte before was a `#`: a `>` after it makes no comment of
    /// it -- pgvector's `<#>`, or PostgreSQL's `#>`, which the lexer refuses
    /// -- and anything else is the comment's but a `-`. 2 past that and the
    /// blanks after it: a quote or a `$` is the path of PostgreSQL's `#-`
    /// ([`json_operator`]), and anything else the comment's.
    hash: u8,
    /// The byte before ends a name -- a letter, a digit, `_`, a byte of a
    /// character outside ASCII -- or a quoted key: a `.` after it may lead
    /// a path's quoted key.
    name: bool,
    /// The byte before was a `.` after a name: a `"` after it opens a
    /// quoted key (`event.metadata."order-id"`), which no `\` escapes and
    /// a control character -- a line's end -- closes, as the lexer refuses
    /// it there: a key open at a line's end swallows no line after it.
    dot: bool,
}

/// [`Unclosed::quote`] inside a quoted key.
const KEY: u8 = b'.';

impl Unclosed {
    /// The next piece of the text.
    pub fn feed(&mut self, piece: &str) {
        if let Some(other) = &mut self.other {
            other.feed(piece);
        }
        for (i, b) in piece.bytes().enumerate() {
            if self.comment {
                self.comment = b != b'\n';
                continue;
            }
            if self.quote == KEY {
                if b == b'"' || b < 0x20 || b == 0x7f {
                    self.quote = 0;
                    self.name = b == b'"';
                }
                continue;
            }
            if self.quote != 0 {
                match (std::mem::take(&mut self.escape), b) {
                    (true, b'\\') => {}
                    (true, _) if self.quote == b'"' || self.escapes => {}
                    (_, b'\\') => self.escape = true,
                    (escaped, q) if q == self.quote => {
                        if escaped && self.other.is_none() {
                            let mut other = Box::new(self.clone());
                            other.escapes = true;
                            other.feed(piece.get(i.saturating_add(1)..).unwrap_or_default());
                            self.other = Some(other);
                        }
                        self.quote = 0;
                    }
                    _ => {}
                }
                continue;
            }
            match (std::mem::take(&mut self.hash), b) {
                (0, _) | (2, b'"' | b'\'' | b'$') => {}
                (1, b'>') => continue,
                (1, b'-') | (2, b' ' | b'\t') => {
                    self.hash = 2;
                    continue;
                }
                _ => {
                    self.comment = b != b'\n';
                    continue;
                }
            }
            let dash = std::mem::take(&mut self.dash);
            let name = std::mem::replace(
                &mut self.name,
                b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80,
            );
            let dot = std::mem::replace(&mut self.dot, b == b'.' && name);
            match b {
                b'"' if dot => self.quote = KEY,
                b'"' | b'\'' => self.quote = b,
                b'#' => self.hash = 1,
                b'-' => match dash {
                    true => self.comment = true,
                    false => self.dash = true,
                },
                // One a byte fed since the gate was made, and the shell
                // feeds it what its buffer holds, made anew with it: at
                // most `isize::MAX` bytes either way.
                #[allow(clippy::arithmetic_side_effects)]
                b'(' | b'[' | b'{' => self.depth += 1,
                // As above.
                #[allow(clippy::arithmetic_side_effects)]
                b')' | b']' | b'}' => self.depth -= 1,
                _ => {}
            }
        }
    }

    /// Whether the text so far ends inside a string or with a bracket
    /// open.
    pub fn is_open(&self) -> bool {
        !self.either(|g| g.quote == 0 && g.depth <= 0)
    }

    /// Whether `is` so of the text, or of its [`other`](Self::other) reading.
    fn either(&self, is: fn(&Unclosed) -> bool) -> bool {
        is(self) || self.other.as_deref().is_some_and(is)
    }

    /// Whether a word fed next stands outside every string, bracket and
    /// comment: past a `#` none does, a comment's or an operator's.
    #[cfg(feature = "statements")]
    pub(crate) fn is_outside(&self) -> bool {
        self.either(|g| g.quote == 0 && g.depth <= 0 && !g.comment && g.hash == 0)
    }
}

/// At a `[` at byte `i`: the numbers alone up to the `]` that closes it,
/// each read as a token of its own reads it and made an `f32` as the parser
/// makes it, and where the `]` ends. `None` for anything else -- an empty
/// list, a trailing comma, a comment, a `_` in a number, one that does not
/// read -- which the tokens then read as they always did. And `None` for a
/// list whose `f32`s would pass for the whole numbers written where one was
/// another (`[1.00000001]`), which the parser reads as written: a list of
/// numbers takes a vector of whole `f32`s as the integers written
/// (`fennec_core::value::whole_f32s`), so the quick read makes no other.
fn numbers_at(
    src: &str,
    b: &[u8],
    mut i: usize,
    #[cfg(not(target_arch = "wasm32"))] mut kept: Option<&mut Kept>,
    #[cfg(not(target_arch = "wasm32"))] keeping: &mut Keeping,
) -> Option<(Vec<f32>, usize)> {
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let space = |i: usize| matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r'));
    let mut v = Vec::new();
    let start = i;
    // A number written with a fraction or an exponent: only a list holding
    // one can hide a rounding in a whole `f32`.
    let mut floats = false;
    // Natively a request's budget of values is charged one for every
    // eight `f32`s, an eighth of a `Value`; one for every two where each
    // number is kept as written too, eight bytes more, which a json field
    // then takes as a `Value` each (`read_listed`): a vector field's text is
    // not charged as a json field's would be, nor the other way. Sixteen at
    // a time, given back where the tokens read the list instead, a value
    // each (`engine/room.rs`).
    #[cfg(not(target_arch = "wasm32"))]
    let shift = match kept.is_some() {
        true => 1,
        false => 3,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let mut charged = fennec_core::engine::Charged(0);
    let closed = |v: Vec<f32>, end: usize, floats: bool| {
        let hides = floats
            && fennec_core::value::whole_f32s(&v)
            && fennec_core::num::hides_rounding(src.get(start..end)?, &v);
        (!hides).then_some((v, end))
    };
    // Past the `[` the lexer found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    {
        i += 1;
    }
    loop {
        while space(i) {
            // Past the space `space` found: at most the text's length, as
            // each step below past a byte a test found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
        }
        // Natively a number is read in the one pass that finds its end,
        // where Clinger's path takes it (`num::clinger`, the JSON reader's):
        // 3.5 -> 2.3 ms of the 1 000 rows' parse. The browser module goes
        // the general way, and carries no second reader.
        #[cfg(not(target_arch = "wasm32"))]
        let mut float = false;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(x) = fennec_core::num::clinger(b, &mut i, &mut float) {
            floats |= float;
            v.push(x as f32);
            charged.every(v.len(), shift).ok()?;
            if let Some(k) = kept.as_deref_mut() {
                match float {
                    true => k.keep(keeping, &v, x.to_bits(), false, b.len()),
                    false => k.keep(keeping, &v, x as i64 as u64, true, b.len()),
                }
            }
            while space(i) {
                // Past the space `space` found.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
            }
            match b.get(i) {
                // Past the byte `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                Some(b',') => {
                    i += 1;
                    continue;
                }
                // Past the byte `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                Some(b']') => {
                    let len = v.len();
                    let read = closed(v, i + 1, floats);
                    if read.is_some() {
                        charged.rest(len, shift).ok()?;
                    }
                    return read;
                }
                _ => return None,
            }
        }
        let s = i;
        // Past the `-` `get` found, if one.
        #[allow(clippy::arithmetic_side_effects)]
        {
            i += (b.get(i) == Some(&b'-')) as usize;
        }
        if !digit(i) {
            return None;
        }
        while digit(i) {
            // Past the digit `digit` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
        }
        let mut float = false;
        // `i` at most the text's length, where the loop above stops.
        #[allow(clippy::arithmetic_side_effects)]
        let fraction = b.get(i) == Some(&b'.') && digit(i + 1);
        if fraction {
            float = true;
            // Past the dot `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
            while digit(i) {
                // Past the digit `digit` found.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
            }
        }
        if let Some(b'e' | b'E') = b.get(i) {
            float = true;
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
            // Past the sign `get` found, if one.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += matches!(b.get(i), Some(b'+' | b'-')) as usize;
            }
            while digit(i) {
                // Past the digit `digit` found.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
            }
        }
        let text = src.get(s..i)?;
        floats |= float;
        #[cfg(not(target_arch = "wasm32"))]
        let bits;
        v.push(match float {
            true => {
                let x = fennec_core::num::parse_f64(text)?;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    bits = x.to_bits();
                }
                x as f32
            }
            false => {
                let n = fennec_core::num::parse_i64(text)?;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    bits = n as u64;
                }
                n as f32
            }
        });
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(k) = kept.as_deref_mut() {
            k.keep(keeping, &v, bits, !float, b.len());
        }
        #[cfg(not(target_arch = "wasm32"))]
        charged.every(v.len(), shift).ok()?;
        while space(i) {
            // Past the space `space` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
        }
        match b.get(i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => i += 1,
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b']') => {
                #[cfg(not(target_arch = "wasm32"))]
                let len = v.len();
                let read = closed(v, i + 1, floats);
                #[cfg(not(target_arch = "wasm32"))]
                if read.is_some() {
                    charged.rest(len, shift).ok()?;
                }
                return read;
            }
            _ => return None,
        }
    }
}

/// [`numbers_at`] as written, for [`tokenize`]: each number the value its
/// token would be -- an integer an `Int`, one with a fraction or an exponent
/// the `f64` it says -- in one pass, natively. `None` for anything else,
/// which the tokens read as they always did. A number a token at a time
/// was most of what reading a text again as written cost: a `put` of 1 000
/// rows, each an `[int]` and a `[float]` of 16, sent as text and read again
/// for its `[float]`s, took 93.9 M instructions so and 80.6 M this way.
#[cfg(not(target_arch = "wasm32"))]
fn values_at(src: &str, b: &[u8], mut i: usize) -> Option<(Vec<fennec_core::value::Value>, usize)> {
    use fennec_core::value::Value;
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let space = |i: usize| matches!(b.get(i), Some(b' ' | b'\t' | b'\n' | b'\r'));
    let mut v = Vec::new();
    // A value of the request's budget each, sixteen at a time, given back
    // where the tokens read the list instead (`engine/room.rs`).
    let mut charged = fennec_core::engine::Charged(0);
    // Past the `[` the lexer found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    {
        i += 1;
    }
    loop {
        while space(i) {
            // Past the space `space` found: at most the text's length, as
            // each step below past a byte a test found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
        }
        let mut float = false;
        let x = match fennec_core::num::clinger(b, &mut i, &mut float) {
            // Clinger's path takes an integer of no more than 2^53.
            Some(x) if !float => Value::Int(x as i64),
            Some(x) => Value::Float(x),
            None => {
                let s = i;
                // Past the `-` `get` found, if one.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += (b.get(i) == Some(&b'-')) as usize;
                }
                if !digit(i) {
                    return None;
                }
                while digit(i) {
                    // Past the digit `digit` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                }
                // `i` at most the text's length, where the loop above
                // stops.
                #[allow(clippy::arithmetic_side_effects)]
                let fraction = b.get(i) == Some(&b'.') && digit(i + 1);
                if fraction {
                    float = true;
                    // Past the dot `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    while digit(i) {
                        // Past the digit `digit` found.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                    }
                }
                if let Some(b'e' | b'E') = b.get(i) {
                    float = true;
                    // Past the byte `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    // Past the sign `get` found, if one.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += matches!(b.get(i), Some(b'+' | b'-')) as usize;
                    }
                    while digit(i) {
                        // Past the digit `digit` found.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                    }
                }
                let text = src.get(s..i)?;
                match float {
                    true => Value::Float(fennec_core::num::parse_f64(text)?),
                    false => Value::Int(fennec_core::num::parse_i64(text)?),
                }
            }
        };
        v.push(x);
        charged.every(v.len(), 0).ok()?;
        while space(i) {
            // Past the space `space` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
        }
        match b.get(i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => i += 1,
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b']') => {
                charged.rest(v.len(), 0).ok()?;
                return Some((v, i + 1));
            }
            _ => return None,
        }
    }
}

/// One body natively for each way, the flag a constant in each; the browser
/// module keeps one, the flag read at run time: [`tokenize`] is there only
/// for a list a json field is given (`fennec_ql::parse_exact`), and a copy
/// of its own was 2.9 KB of the module.
fn lex<const VECTORS: bool>(src: &str, values: bool) -> Result<Vec<Token>> {
    lex_with(
        src,
        VECTORS,
        values,
        #[cfg(not(target_arch = "wasm32"))]
        None,
        #[cfg(not(target_arch = "wasm32"))]
        None,
    )
}

#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
fn lex_with(
    src: &str,
    vectors: bool,
    values: bool,
    #[cfg(not(target_arch = "wasm32"))] mut kept: Option<&mut Kept>,
    #[cfg(not(target_arch = "wasm32"))] mut listed: Option<&mut Listed>,
) -> Result<Vec<Token>> {
    // The browser module reads a list as written a token a number, and
    // carries no code for the other way (`tokenize_values`).
    #[cfg(target_arch = "wasm32")]
    let values = {
        let _ = values;
        false
    };
    // Walked a byte at a time, a character read whole only where one
    // outside ASCII stands. Collected into a `Vec<char>` first, and each
    // number copied into a `String` of its own to parse, a query holding a
    // 128-dim vector took 16.9 us to parse. The text is sliced with `get`,
    // always at a character's edge: an index that can panic kept its
    // panic's formatting of a `char` in the browser module, 2.7 KB brotli.
    let b = src.as_bytes();
    let mut i = 0usize;
    // A token's position is its character's, as the errors count it: the
    // bytes stepped past are counted as they are left, each but a UTF-8
    // continuation byte.
    let (mut chars, mut counted) = (0usize, 0usize);
    // A token about every four bytes, but no more than 65 536 ahead: a
    // list of numbers is one token, and a `put` of 1 000 768-dim rows had
    // 39 MB set aside for 7 000 -- in the browser module, whose memory is
    // never given back, for good. A slice's length is at most `isize::MAX`.
    #[allow(clippy::arithmetic_side_effects)]
    let mut out = Vec::with_capacity((b.len() / 4 + 2).min(1 << 16));
    // The character at byte `i`, and its length in bytes.
    let at = |i: usize| -> (char, usize) {
        match b[i] {
            c if c < 0x80 => (c as char, 1),
            _ => {
                let c = src.get(i..).and_then(|t| t.chars().next()).unwrap_or('\0');
                (c, c.len_utf8())
            }
        }
    };
    // Braces open: a document's are the first, an object literal's inside.
    let mut braces = 0usize;
    // How far the tokens were asked whether they declare fields ([`comment`]).
    let mut declared = (0usize, false);
    let next_is = |i: usize, want: u8| b.get(i) == Some(&want);
    let digit_at = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);

    while i < b.len() {
        let (c, len) = at(i);
        // whitespace
        if c.is_whitespace() {
            // Past the character `at` read, under the length the loop's
            // test holds `i` to: at most the text's length, as each step
            // below past what a test found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += len;
            }
            continue;
        }
        // comment: -- to end of line, # is accepted too -- but PostgreSQL's
        // `j #> '{k}'`, `#>>`, `#-` and `flags # 4`, which as a comment left
        // `del docs where j`, every row.
        if c == '#' || (c == '-' && after_is(b, i, b'-')) {
            i = comment(src, (chars, counted), i, &out, &mut declared)?;
            continue;
        }
        // The characters before `i`, which the text holds.
        #[allow(clippy::arithmetic_side_effects)]
        {
            chars += b[counted..i].iter().filter(|&&x| x & 0xC0 != 0x80).count();
        }
        counted = i;
        let start = chars;
        let tok = match c {
            '{' => {
                // Past the brace found at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                // One a brace the text holds.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    braces += 1;
                }
                Tok::LBrace
            }
            // Past the brace found at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '}' => {
                i += 1;
                braces = braces.saturating_sub(1);
                Tok::RBrace
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '(' => {
                i += 1;
                Tok::LParen
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            ')' => {
                i += 1;
                Tok::RParen
            }
            // Not inside an object literal, two braces down: only a json
            // field holds one, and its numbers stay as they are written.
            '[' if braces < 2 && (vectors || values) => {
                // `in [..]` and `facet f ranges [..]` keep their integers and
                // `f64`s: a bound past 2^24 is not an `f32`.
                let after_in = matches!(out.last(), Some(Token { tok: Tok::Ident(w), .. }) if w.eq_ignore_ascii_case("in") || w.eq_ignore_ascii_case("ranges"));
                match !after_in {
                    true if vectors => {
                        #[cfg(not(target_arch = "wasm32"))]
                        let mut keeping = Keeping::default();
                        let read = numbers_at(
                            src,
                            b,
                            i,
                            #[cfg(not(target_arch = "wasm32"))]
                            kept.as_deref_mut(),
                            #[cfg(not(target_arch = "wasm32"))]
                            &mut keeping,
                        );
                        #[cfg(not(target_arch = "wasm32"))]
                        if let Some(k) = kept.as_deref_mut() {
                            k.close(keeping, read.is_some());
                        }
                        match read {
                            Some((v, end)) => {
                                i = end;
                                Tok::Vector(v)
                            }
                            // Past the `[` the outer arm matched at `i`.
                            #[allow(clippy::arithmetic_side_effects)]
                            None => {
                                i += 1;
                                Tok::LBracket
                            }
                        }
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    true => match (values_at(src, b, i), listed.as_deref_mut()) {
                        // The list just pushed is the last.
                        #[allow(clippy::arithmetic_side_effects)]
                        (Some((v, end)), Some(listed)) => {
                            i = end;
                            listed.push(v);
                            Tok::Values(listed.len() - 1)
                        }
                        // Past the `[` the outer arm matched at `i`.
                        #[allow(clippy::arithmetic_side_effects)]
                        _ => {
                            i += 1;
                            Tok::LBracket
                        }
                    },
                    // Past the `[` the outer arm matched at `i`.
                    #[allow(clippy::arithmetic_side_effects)]
                    _ => {
                        i += 1;
                        Tok::LBracket
                    }
                }
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '[' => {
                i += 1;
                Tok::LBracket
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            ']' => {
                i += 1;
                Tok::RBracket
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            ',' => {
                i += 1;
                Tok::Comma
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            ':' => {
                i += 1;
                Tok::Colon
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '@' => {
                i += 1;
                Tok::At
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '*' => {
                i += 1;
                Tok::Star
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '~' => {
                i += 1;
                Tok::Tilde
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '+' => {
                i += 1;
                Tok::Plus
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '/' => {
                i += 1;
                Tok::Slash
            }
            // SQL's `||` joins two texts, as FennecQL's `+` does: the same
            // operator, a text and a number refused alike. Past the `|` at
            // `i` and the one the guard found after it.
            #[allow(clippy::arithmetic_side_effects)]
            '|' if next_is(i + 1, b'|') => {
                i += 2;
                Tok::Plus
            }
            // `i` at the `-` the arm matched, inside the text.
            #[allow(clippy::arithmetic_side_effects)]
            '-' if !digit_at(i + 1) || subtracts(out.last()) => {
                i += 1;
                Tok::Minus
            }
            // Past the character the arm matched at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            ';' => {
                i += 1;
                Tok::Semi
            }
            '=' => {
                // Past the character the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                if next_is(i, b'=') {
                    // Past the byte `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                }
                Tok::Eq
            }
            '!' => {
                // Past the character the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                if next_is(i, b'=') {
                    // Past the byte `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    Tok::Ne
                } else {
                    return Err(Error::Query(format!(
                        "position {start}: `!` alone is invalid"
                    )));
                }
            }
            // pgvector's `<->`, `<=>` and `<#>`, before `<=` and the `#`
            // that begins a comment. Within and past the three bytes the
            // guard found from the `<` at `i`.
            #[allow(clippy::arithmetic_side_effects)]
            '<' if matches!(b.get(i + 1), Some(b'-' | b'=' | b'#')) && next_is(i + 2, b'>') => {
                let op = match b[i + 1] {
                    b'-' => "<->",
                    b'=' => "<=>",
                    _ => "<#>",
                };
                i += 3;
                Tok::Distance(op)
            }
            '<' => {
                // Past the character the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                if next_is(i, b'=') {
                    // Past the byte `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    Tok::Le
                } else if next_is(i, b'>') {
                    // Past the byte `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    Tok::Ne
                } else {
                    Tok::Lt
                }
            }
            '>' => {
                // Past the character the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                if next_is(i, b'=') {
                    // Past the byte `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    Tok::Ge
                } else {
                    Tok::Gt
                }
            }
            // `$from`, `$jwt.sub`: in ASCII alone, as a named statement's
            // names are, a dot between two names. Past the `$` at `i`.
            #[cfg(feature = "statements")]
            #[allow(clippy::arithmetic_side_effects)]
            '$' if b.get(i + 1).is_some_and(u8::is_ascii_alphabetic) => {
                let (tok, end) = named_at(src, i + 1);
                i = end;
                tok
            }
            '$' => {
                // Past the character the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                let s = i;
                while digit_at(i) {
                    // Past the digit `digit_at` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                }
                // `$from` in the module, which reads no definition: its
                // refusal is the module's, not a number's.
                #[cfg(not(feature = "statements"))]
                if s == i && b.get(i).is_some_and(u8::is_ascii_alphabetic) {
                    return Err(Error::Query(format!(
                        "position {start}: {}",
                        crate::parser::UNBUILT
                    )));
                }
                if s == i {
                    return Err(Error::Query(format!(
                        "position {start}: expected a number after `$`"
                    )));
                }
                // Unwrapped, a number past `usize` was a panic.
                let n = fennec_core::num::parse_i64(src.get(s..i).unwrap_or_default())
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        Error::Query(format!(
                            "position {start}: no parameter is numbered that high"
                        ))
                    })?;
                if n == 0 {
                    return Err(Error::Query("parameters start at $1".into()));
                }
                // 1 at the least, the test above refusing 0.
                #[allow(clippy::arithmetic_side_effects)]
                let place = n - 1;
                Tok::Param(place)
            }
            '"' | '\'' => {
                let quote = b[i];
                // Past the quote the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
                let mut s = String::new();
                loop {
                    if i >= b.len() {
                        return Err(Error::Query(format!("position {start}: {UNTERMINATED}")));
                    }
                    if b[i] == b'\\' && byte_after(b, i) {
                        // To the byte the test found after the backslash.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                        let (e, mut elen) = at(i);
                        s.push(match e {
                            '\\' => '\\',
                            'n' if quote == b'"' => '\n',
                            't' if quote == b'"' => '\t',
                            'r' if quote == b'"' => '\r',
                            '0' if quote == b'"' => '\0',
                            e if quote == b'\''
                                || e.is_alphanumeric()
                                || matches!(e, '%' | '_') =>
                            {
                                let read = escape(src, (chars, counted), i, e, quote)?;
                                elen = read.1;
                                read.0
                            }
                            other => other,
                        });
                        // Past the character `at` read, or what `escape` read
                        // from it on.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += elen;
                        }
                        continue;
                    }
                    if b[i] == quote {
                        // Past the quote found at `i`.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                        // SQL's `'it''s'`: two quotes in a single-quoted
                        // text are one. Two texts side by side were never
                        // FennecQL, so no text that parsed reads otherwise.
                        if quote == b'\'' && next_is(i, b'\'') {
                            s.push('\'');
                            // Past the byte `next_is` found.
                            #[allow(clippy::arithmetic_side_effects)]
                            {
                                i += 1;
                            }
                            continue;
                        }
                        break;
                    }
                    // A run of plain characters at once, a backslash that
                    // ends the text among them.
                    let run = i;
                    while i < b.len() && b[i] != quote && !(b[i] == b'\\' && byte_after(b, i)) {
                        // Under the length the loop's test holds `i` to.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                    }
                    s.push_str(src.get(run..i).unwrap_or_default());
                }
                match quote {
                    b'"' => Tok::Str(s),
                    _ => Tok::Single(s),
                }
            }
            c if c.is_ascii_digit() || (c == '-' && digit_after(b, i)) => {
                let s = i;
                if b[i] == b'-' {
                    // Past the `-` the arm matched at `i`.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                }
                let mut is_float = false;
                while i < b.len() && (b[i].is_ascii_digit() || b[i] == b'_') {
                    // Under the length the loop's test holds `i` to.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                }
                if next_is(i, b'-') {
                    unquoted(src, s, start)?;
                }
                if next_is(i, b'.') && digit_after(b, i) {
                    is_float = true;
                    // Past the dot `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    while digit_at(i) {
                        // Past the digit `digit_at` found.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                    }
                }
                if next_is(i, b'e') || next_is(i, b'E') {
                    is_float = true;
                    // Past the byte `next_is` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    if next_is(i, b'+') || next_is(i, b'-') {
                        // Past the byte `next_is` found.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                    }
                    while digit_at(i) {
                        // Past the digit `digit_at` found.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 1;
                        }
                    }
                }
                // Read where it stands: a copy only to drop `_`s.
                let raw = src.get(s..i).unwrap_or_default();
                let owned;
                let text = match raw.contains('_') {
                    true => {
                        owned = raw.replace('_', "");
                        owned.as_str()
                    }
                    false => raw,
                };
                if is_float {
                    Tok::Float(float_token(text, start)?)
                } else {
                    let least = |t: &Token| matches!(t.tok, Tok::Minus) && text == LEAST;
                    match fennec_core::num::parse_i64(text) {
                        Some(n) => Tok::Int(n),
                        None if out.last().is_some_and(least) => Tok::Least,
                        None => {
                            return Err(Error::Query(format!(
                                "position {start}: invalid integer `{text}`"
                            )))
                        }
                    }
                }
            }
            c if c.is_alphabetic() || c == '_' => 'name: {
                let s = i;
                // Past the character the arm matched at `i`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += len;
                }
                loop {
                    while i < b.len() {
                        let (c, l) = at(i);
                        if !(c.is_alphanumeric() || c == '_') {
                            break;
                        }
                        // Past the character `at` read.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += l;
                        }
                    }
                    // `meta.source.rank`: a dot between two names is a path,
                    // one token, which the parser takes where a field goes.
                    // A dot was read only inside a number before, so no text
                    // that parsed reads differently.
                    let next = match b.get(i) {
                        // A byte after the dot, which the guard holds the
                        // text to.
                        #[allow(clippy::arithmetic_side_effects)]
                        Some(b'.') if i + 1 < b.len() => at(i + 1).0,
                        _ => break,
                    };
                    // SQL's `o.*`, every column of the table `o` names, a
                    // token of its own, made here so that a name pays
                    // nothing for it: a dot before a `*` was no token at all.
                    if next == '*' {
                        // Past the dot and the `*` after it.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            i += 2;
                        }
                        if !crate::stored() {
                            let every = src.get(s..i).unwrap_or_default();
                            break 'name Tok::Every(every.to_string());
                        }
                        break;
                    }
                    if !(next.is_alphabetic() || next == '_') {
                        break;
                    }
                    // Past the dot.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                }
                Tok::Ident(src.get(s..i).unwrap_or_default().to_string())
            }
            // A character no token begins, refused out of line -- but a
            // dot right after a name before a `"`, a path with a quoted key
            // (`event.metadata."order-id"`), read on into `Tok::Keys`.
            #[cfg(feature = "statements")]
            other => {
                i = unlexed(src, &mut out, i, start, counted, other)?;
                continue;
            }
            #[cfg(not(feature = "statements"))]
            other => {
                // The character as the text holds it: a `char` formatted
                // was 274 bytes of the browser module for this alone. The
                // one found at `counted`, inside the text.
                #[allow(clippy::arithmetic_side_effects)]
                let other = src
                    .get(counted..counted + other.len_utf8())
                    .unwrap_or_default();
                return Err(Error::Query(format!(
                    "position {start}: unexpected character `{other}`"
                )));
            }
        };
        room(&mut out)?;
        out.push(Token { tok, pos: start });
    }
    // The characters the text holds, at most its length.
    #[allow(clippy::arithmetic_side_effects)]
    {
        chars += b[counted..].iter().filter(|&&x| x & 0xC0 != 0x80).count();
    }
    room(&mut out)?;
    out.push(Token {
        tok: Tok::Eof,
        pos: chars,
    });
    Ok(out)
}

/// The browser module's token list grown by one place as it doubles, or the
/// statement refused before it runs: where the memory has no room to double
/// it -- doubled past it, the list of 8 000 rows' `put` trapped at 24 MiB
/// of 32, going to 262 144 places -- and once the call gave the module's
/// reserve up (`fennec_core`'s `engine/room.rs`), to the tokens' own text.
/// The list is the largest array a reading makes: the parser's hold fewer
/// places, each no larger.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
fn room(out: &mut Vec<Token>) -> Result<()> {
    if out.len() == out.capacity() && out.try_reserve(1).is_err() {
        fennec_core::engine::set_short(true);
    }
    fennec_core::engine::read_on()
}

/// The request's budget of values charged for the tokens (`fennec_core`'s
/// `engine/room.rs`), sixteen ahead -- at most fifteen more than a text
/// holds -- a thread-local being a call on macOS: natively the list grows
/// as a `Vec` does, and a request stops reading where its budget is spent.
// The browser module's grows the list, and both are called alike.
#[allow(clippy::ptr_arg)]
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn room(out: &mut Vec<Token>) -> Result<()> {
    match out.len() & 15 {
        0 => fennec_core::engine::charge(16),
        _ => Ok(()),
    }
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn basics() {
        let t = tokenize(r#"get docs where year >= 2020 and title ~ "rust" limit 10"#).unwrap();
        assert!(matches!(t[0].tok, Tok::Ident(ref s) if s == "get"));
        assert!(t.iter().any(|t| t.tok == Tok::Ge));
        assert!(t.iter().any(|t| t.tok == Tok::Tilde));
    }

    #[test]
    fn a_dot_between_names_is_one_path() {
        let t = tokenize("where meta.source.rank >= 2.5 and x.y_1 = a.").unwrap_err();
        assert!(t.to_string().contains('.'), "{t}");
        let t = tokenize("where meta.source.rank >= 2.5 and x.y_1 = a").unwrap();
        assert_eq!(t[1].tok, Tok::Ident("meta.source.rank".into()));
        assert_eq!(t[3].tok, Tok::Float(2.5));
        assert_eq!(t[5].tok, Tok::Ident("x.y_1".into()));
        // Not before a digit: `a.5` is no path.
        assert!(tokenize("a.5").is_err());
    }

    /// A `-` after what ends a value takes away; anywhere else it is a
    /// number's sign, as it always was.
    #[test]
    fn a_minus_after_a_value_subtracts() {
        let toks =
            |s: &str| -> Vec<Tok> { tokenize(s).unwrap().into_iter().map(|t| t.tok).collect() };
        let n = || Tok::Ident("n".into());
        assert_eq!(toks("n-1"), [n(), Tok::Minus, Tok::Int(1), Tok::Eof]);
        assert_eq!(toks("n - 1"), [n(), Tok::Minus, Tok::Int(1), Tok::Eof]);
        assert_eq!(
            toks("$1-2"),
            [Tok::Param(0), Tok::Minus, Tok::Int(2), Tok::Eof]
        );
        assert_eq!(
            toks("(n)-2.5")[3..],
            [Tok::Minus, Tok::Float(2.5), Tok::Eof]
        );
        assert_eq!(toks("n = -1"), [n(), Tok::Eq, Tok::Int(-1), Tok::Eof]);
        assert_eq!(
            toks("[1, -2]")[3..],
            [Tok::Int(-2), Tok::RBracket, Tok::Eof]
        );
        assert_eq!(toks("-n"), [Tok::Minus, n(), Tok::Eof]);
        assert_eq!(
            toks("n+1*2/3")[1..6],
            [Tok::Plus, Tok::Int(1), Tok::Star, Tok::Int(2), Tok::Slash]
        );
        // A comment is still a comment.
        assert_eq!(toks("n -- 1"), [n(), Tok::Eof]);
        // The least int's digits are one past the most an int is: a token
        // of their own after a `-`, and no int anywhere else.
        let least = [n(), Tok::Minus, Tok::Least, Tok::Minus, Tok::Int(1)];
        assert_eq!(toks("n -9223372036854775808 -1")[..5], least);
        assert_eq!(toks("n - 9_223_372_036_854_775_808 - 1")[..5], least);
        assert_eq!(toks("= -9223372036854775808")[1], Tok::Int(i64::MIN));
        for (text, at) in [
            ("9223372036854775808", 0),
            ("n 9223372036854775808", 2),
            ("n - 9223372036854775809", 4),
            ("= -9223372036854775809", 2),
        ] {
            let e = tokenize(text).unwrap_err().to_string();
            assert!(
                e.starts_with(&format!("query error: position {at}: invalid integer `")),
                "{text}: {e}"
            );
        }
    }

    /// `$` and a letter is a name, a path of names among them; `$` and a
    /// digit a number, as it was; `$` and anything else refused, as it was.
    #[cfg(feature = "statements")]
    #[test]
    fn a_named_parameter_is_one_token() {
        let toks =
            |s: &str| -> Vec<Tok> { tokenize(s).unwrap().into_iter().map(|t| t.tok).collect() };
        let named = |n: &str| Tok::Named(n.into());
        assert_eq!(toks("$from"), [named("from"), Tok::Eof]);
        assert_eq!(
            toks("$jwt.sub=$a_1"),
            [named("jwt.sub"), Tok::Eq, named("a_1"), Tok::Eof]
        );
        // A path of names is one; a dot before no name is the lexer's
        // refusal, as after a field's name.
        assert_eq!(toks("$a.b.c_2")[..1], [named("a.b.c_2")]);
        assert!(tokenize("$a.5").is_err() && tokenize("a.5").is_err());
        assert_eq!(toks("$a-1")[..3], [named("a"), Tok::Minus, Tok::Int(1)]);
        assert_eq!(toks("$1")[..1], [Tok::Param(0)]);
        assert!(tokenize("$_a").is_err() && tokenize("$").is_err() && tokenize("$ a").is_err());
        assert_eq!(tokenize("$ş").unwrap_err(), tokenize("$_").unwrap_err());
    }

    /// A dot right after a name and before a `"` reads the name on as a
    /// path whose keys may be quoted (a webhook consumer's), names and
    /// quoted keys after it; every other dot is the error it was.
    #[cfg(feature = "statements")]
    #[test]
    fn a_quoted_key_reads_a_path_on() {
        let toks =
            |s: &str| -> Vec<Tok> { tokenize(s).unwrap().into_iter().map(|t| t.tok).collect() };
        let keys = |k: &[&str]| Tok::Keys(k.join("."));
        assert_eq!(
            toks("event.metadata.\"order-id\""),
            [keys(&["event", "metadata", "order-id"]), Tok::Eof]
        );
        assert_eq!(
            toks("event.\"a b\".c.\"0\".şehir=1"),
            [
                keys(&["event", "a b", "c", "0", "şehir"]),
                Tok::Eq,
                Tok::Int(1),
                Tok::Eof
            ]
        );
        assert_eq!(
            toks("x.\"k\"-1")[..3],
            [keys(&["x", "k"]), Tok::Minus, Tok::Int(1)]
        );
        // Placed where the name began, as every token is.
        let t = tokenize("get e where EVENT.\"x-y\" = 1").unwrap();
        assert_eq!((t[3].pos, &t[3].tok), (12, &keys(&["EVENT", "x-y"])));
        // Unclosed is a string unclosed, which the shell reads on past.
        let e = tokenize("event.\"order").unwrap_err().to_string();
        assert!(e.ends_with(UNTERMINATED), "{e}");
        for (text, words) in [
            // What no key holds, one message, at the path's first dot.
            (
                "event.\"\"",
                "position 5: a quoted key is the JSON's as written",
            ),
            ("event.\"a.b\"", KEY_HOLDS),
            ("event.\"a\\\"b\"", KEY_HOLDS),
            ("x.y.\"a\nb\" = 1", "position 3: a quoted key"),
            ("event.\"a\tb\"", KEY_HOLDS),
            ("event.\"a\u{7f}\"", KEY_HOLDS),
            ("event.\"ok\".\"\r\"", KEY_HOLDS),
            // A dot after a space, a `*` or a text is no path's.
            ("event .\"a\"", "unexpected character `.`"),
            ("o.*.\"a\"", "unexpected character `.`"),
            ("\"a\".\"b\"", "unexpected character `.`"),
            // A key no name reads as, after a name or a key, quoted.
            (
                "event.items.0.price",
                "position 11: unexpected character `.`: a key that starts with a digit is \
                 quoted, `.\"0\"`",
            ),
            (
                "event.\"a\".5x = 1",
                "starts with a digit is quoted, `.\"5x\"`",
            ),
            ("x.ş.2", "`.\"2\"`"),
        ] {
            let e = tokenize(text).unwrap_err().to_string();
            assert!(e.contains(words), "{text}: {e}");
        }
        // A control character never reaches the words.
        let e = tokenize("event.\"a\nb\"").unwrap_err().to_string();
        assert!(!e.contains('\n'), "{e}");
        // `1.5`, `$a.5`, `a .5` and `x.*.5` stay what they were.
        assert_eq!(toks("1.5")[..1], [Tok::Float(1.5)]);
        for text in ["$a.5", "a .5", "x.*.5"] {
            let e = tokenize(text).unwrap_err().to_string();
            assert!(!e.contains("digit"), "{text}: {e}");
        }
    }

    /// The shell's gate closes a quoted key where the lexer does: at its
    /// `"`, and at a line's end, where the lexer refuses it -- an open key
    /// leaves the text open only at the text's end -- while a `"` after
    /// no name's dot is a string still, which a line's end leaves open.
    #[test]
    fn the_gate_closes_a_key_at_a_line_s_end() {
        let open = |t: &str| {
            let mut g = Unclosed::default();
            g.feed(t);
            g.is_open()
        };
        assert!(open("get t where event.\"order"));
        assert!(!open("get t where event.\"order\n"));
        assert!(!open("get t where event.\"order-id\" = 1"));
        assert!(!open("get t where event.\"a\".\"b\".c.\"d\" = 'x'"));
        assert!(open("get t where event.\"a\".\"b"));
        assert!(
            !open("get t where event.\"a\\\" = 1"),
            "no `\\` escapes a key"
        );
        assert!(open("get t where x = .\"a\nb"), "a string after a lone dot");
        assert!(
            open("get t where x = \"a\".\"b\nc"),
            "a string after a text's dot"
        );
        assert!(open("get t where ş.\"a"));
    }

    #[test]
    fn numbers_and_params() {
        let t = tokenize("[-0.5, 1e-3, 42] $2").unwrap();
        assert_eq!(t[1].tok, Tok::Float(-0.5));
        assert_eq!(t[3].tok, Tok::Float(1e-3));
        assert_eq!(t[5].tok, Tok::Int(42));
        assert_eq!(t[7].tok, Tok::Param(1));
    }

    /// A line's words, texts and marks in turn, each where it begins and with
    /// whether a blank stands before it.
    fn pieces(line: &str) -> Vec<(&str, usize, bool)> {
        let named = |c: char| c.is_ascii_alphanumeric() || !c.is_ascii() || "_.$".contains(c);
        let (mut out, mut at, mut apart) = (Vec::new(), 0, false);
        while let Some(c) = line[at..].chars().next() {
            let rest = &line[at..];
            if c == ' ' || c == '\t' {
                (at, apart) = (at + 1, true);
                continue;
            }
            let len = match c {
                '\'' | '"' => match rest[1..].find(['\'', '"']) {
                    Some(end) if rest.as_bytes()[end + 1] == c as u8 => end + 2,
                    _ => 1,
                },
                c if named(c) => rest.find(|c| !named(c)).unwrap_or(rest.len()),
                c => c.len_utf8(),
            };
            out.push((&rest[..len], at, std::mem::take(&mut apart)));
            at += len;
        }
        out
    }

    /// Whether a `#` between `before` and `line` is an XOR by the pieces of its
    /// line: what [`xor_operator`] reads off its bytes.
    fn xors(before: &[char], line: &str) -> bool {
        type Pieces<'a> = [(&'a str, usize, bool)];
        fn mark<'a>(p: &Pieces<'a>, i: usize) -> &'a str {
            p.get(i).map_or("", |p| p.0)
        }
        fn is(p: &str, words: &str) -> bool {
            words.split_whitespace().any(|w| p.eq_ignore_ascii_case(w))
        }
        fn word(p: &str) -> bool {
            p.starts_with(|c: char| c.is_ascii_alphanumeric() || !c.is_ascii() || "_.$".contains(c))
        }
        // One operand from the piece `i` on, and no second word.
        fn one(p: &Pieces, mut i: usize) -> bool {
            while matches!(mark(p, i), "-" | "+" | "~") {
                i += 1;
            }
            let (this, next) = (mark(p, i), mark(p, i + 1));
            let text = this.len() > 1 && this.starts_with(['\'', '"']);
            match this {
                "(" | "" | "\r" => true,
                _ if !text && !word(this) => false,
                _ if next == "(" => !p[i + 1].2,
                _ if next.starts_with(['\'', '"']) => false,
                _ if word(next) => is(
                    next,
                    "where order limit offset group having returning asc desc and or as from then \
                     else end for",
                ),
                _ => true,
            }
        }
        // `=`, `==`, `!=`, `<=`, `>=`, `<>`, `<` or `>` at the piece `i`, and one.
        fn compares(p: &Pieces, i: usize) -> bool {
            let beside = p.get(i + 1).filter(|p| !p.2).map_or("", |p| p.0);
            match (mark(p, i), beside) {
                ("=", ">") => false,
                ("!", "=") | ("=" | "<" | ">", "=" | ">") => one(p, i + 2),
                ("=" | "<" | ">", _) => one(p, i + 1),
                _ => false,
            }
        }
        fn goes_on(line: &str, p: &Pieces, mut i: usize, row: bool) -> bool {
            let closed = mark(p, i) == ")";
            while mark(p, i) == ")" {
                i += 1;
            }
            i += usize::from(is(mark(p, i), "not"));
            match mark(p, i).to_ascii_lowercase().as_str() {
                w if !row && !word(w) => false,
                "," => true,
                "" | "\r" | ";" => closed,
                "=" | "!" | "<" | ">" => compares(p, i),
                "in" => mark(p, i + 1) == "(",
                "between" | "like" | "ilike" => one(p, i + 1),
                "is" => {
                    let not = usize::from(is(mark(p, i + 1), "not"));
                    is(mark(p, i + 1 + not), "null true false distinct")
                }
                // Before the first comparison's mark on the line.
                word @ ("and" | "or") => {
                    let rest = &line[p[i].1 + word.len()..];
                    let at = rest.find(['=', '<', '>']);
                    at.is_some_and(|at| compares(&pieces(&rest[at..]), 0))
                }
                word => is(
                    word,
                    "where order limit offset group having returning asc desc",
                ),
            }
        }
        // The value before it: a name or brackets that hold no list, a row's,
        // or a number or a parameter no `limit` counts by.
        let text: String = before.iter().collect();
        let text = text.rsplit('\n').next().unwrap().trim_ascii_end();
        let row = if text.ends_with(')') {
            let mut open = 0;
            let first = text.char_indices().rev().find(|(_, c)| {
                open += i32::from(*c == ')') - i32::from(*c == '(');
                open == 0
            });
            let Some((first, _)) = first else {
                return false;
            };
            let head = pieces(text[..first].trim_ascii_end());
            let list = head.last().is_some_and(|p| is(p.0, "in values any all"));
            (!list).then_some(true)
        } else {
            let words = "select facet group having where near match fuse rerank order count limit \
                         offset require lookup join inner left right full cross natural on using \
                         union returning from asc desc and or as then else end for not in by is \
                         like set true false null";
            let ahead = pieces(text);
            let back = |n: usize| ahead.len().checked_sub(n).map_or("", |i| ahead[i].0);
            let (this, counts) = (back(1), is(back(2), "limit offset"));
            let constant = this.starts_with(|c: char| c.is_ascii_digit() || c == '$');
            let none = !word(this) || is(this, words) || constant && counts;
            (!none).then_some(!constant)
        };
        let Some(row) = row else {
            return false;
        };
        // The operand: numbers, with an operator between each two.
        let after = pieces(line);
        let (mut i, mut open, mut read) = (0, 0, false);
        loop {
            let digits = |p: &str| p.chars().all(|c| c.is_ascii_digit() || "_.".contains(c));
            let number = |p: &str| {
                p.starts_with(|c: char| c.is_ascii_digit()) && digits(p)
                    || p.starts_with('$') && p.len() > 1
                    || p.starts_with('\'') && p.len() > 2 && digits(&p[1..p.len() - 1])
            };
            let this = mark(&after, i);
            match this {
                "(" if !read => open += 1,
                ")" if read && open > 0 => open -= 1,
                "-" | "+" | "~" if !read => {}
                "&" | "|" if read => read = false,
                "<" | ">" if read && after.get(i + 1).is_some_and(|p| p.0 == this && !p.2) => {
                    (read, i) = (false, i + 1)
                }
                p if !read && number(p) => read = true,
                _ => break,
            }
            i += 1;
        }
        read && open == 0 && goes_on(line, &after, i, row)
    }

    /// Whether the tokens so far declare fields: from the `create` or the
    /// `alter` of a collection, a table or an index to its `;`.
    fn fields_declared(out: &[Token]) -> bool {
        let from = out
            .iter()
            .rposition(|t| t.tok == Tok::Semi)
            .map_or(0, |at| at + 1);
        let words: Vec<String> = out[from..]
            .iter()
            .map(|t| t.tok.describe().to_lowercase())
            .collect();
        words.windows(2).any(|w| {
            ["`create`", "`alter`"].contains(&w[0].as_str())
                && ["`collection`", "`table`", "`index`", "`unique`"].contains(&w[1].as_str())
        })
    }

    /// The tokenizer as it was, over a `Vec<char>`: what the byte walk is
    /// held to.
    fn tokenize_chars(src: &str) -> Result<Vec<Token>> {
        let b: Vec<char> = src.chars().collect();
        let mut i = 0usize;
        let mut out = Vec::new();

        while i < b.len() {
            let c = b[i];
            // whitespace
            if c.is_whitespace() {
                i += 1;
                continue;
            }
            // comment: -- to end of line, # is accepted too
            if c == '#' || (c == '-' && i + 1 < b.len() && b[i + 1] == '-') {
                // PostgreSQL's `#>`, `#>>` and `#-` before a path, refused
                // since a comment lost what followed one.
                let line: String = b[i..].iter().take_while(|c| **c != '\n').collect();
                let path = line
                    .strip_prefix("#-")
                    .map(|p| p.trim_start_matches([' ', '\t']));
                let deletes = path.is_some_and(|p| {
                    p.starts_with(['\'', '"', '$']) || p.to_lowercase().starts_with("array[")
                });
                if deletes || line.starts_with("#>") {
                    let why = crate::parser::JSON_PATH;
                    return Err(Error::Query(format!("position {i}: {why}")));
                }
                // Its XOR, refused since a comment lost what followed that.
                if c == '#' && xors(&b[..i], &line[1..]) && !fields_declared(&out) {
                    return Err(Error::Query(format!("position {i}: {XOR}")));
                }
                while i < b.len() && b[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            let start = i;
            let tok = match c {
                '{' => {
                    i += 1;
                    Tok::LBrace
                }
                '}' => {
                    i += 1;
                    Tok::RBrace
                }
                '(' => {
                    i += 1;
                    Tok::LParen
                }
                ')' => {
                    i += 1;
                    Tok::RParen
                }
                '[' => {
                    i += 1;
                    Tok::LBracket
                }
                ']' => {
                    i += 1;
                    Tok::RBracket
                }
                ',' => {
                    i += 1;
                    Tok::Comma
                }
                ':' => {
                    i += 1;
                    Tok::Colon
                }
                '@' => {
                    i += 1;
                    Tok::At
                }
                '*' => {
                    i += 1;
                    Tok::Star
                }
                '~' => {
                    i += 1;
                    Tok::Tilde
                }
                '+' => {
                    i += 1;
                    Tok::Plus
                }
                '/' => {
                    i += 1;
                    Tok::Slash
                }
                '|' if i + 1 < b.len() && b[i + 1] == '|' => {
                    i += 2;
                    Tok::Plus
                }
                '-' if !(i + 1 < b.len() && b[i + 1].is_ascii_digit()) || subtracts(out.last()) => {
                    i += 1;
                    Tok::Minus
                }
                ';' => {
                    i += 1;
                    Tok::Semi
                }
                '=' => {
                    i += 1;
                    if i < b.len() && b[i] == '=' {
                        i += 1;
                    }
                    Tok::Eq
                }
                '!' => {
                    i += 1;
                    if i < b.len() && b[i] == '=' {
                        i += 1;
                        Tok::Ne
                    } else {
                        return Err(Error::Query(format!(
                            "position {start}: `!` alone is invalid"
                        )));
                    }
                }
                // pgvector's distances, read since SQL's spellings were.
                '<' if matches!(b.get(i + 1), Some('-' | '=' | '#'))
                    && b.get(i + 2) == Some(&'>') =>
                {
                    let op = match b[i + 1] {
                        '-' => "<->",
                        '=' => "<=>",
                        _ => "<#>",
                    };
                    i += 3;
                    Tok::Distance(op)
                }
                '<' => {
                    i += 1;
                    if i < b.len() && b[i] == '=' {
                        i += 1;
                        Tok::Le
                    } else if i < b.len() && b[i] == '>' {
                        i += 1;
                        Tok::Ne
                    } else {
                        Tok::Lt
                    }
                }
                '>' => {
                    i += 1;
                    if i < b.len() && b[i] == '=' {
                        i += 1;
                        Tok::Ge
                    } else {
                        Tok::Gt
                    }
                }
                // A named statement's `$from`, since named statements.
                #[cfg(feature = "statements")]
                '$' if b.get(i + 1).is_some_and(char::is_ascii_alphabetic) => {
                    i += 1;
                    let s = i;
                    let word = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
                    loop {
                        while b.get(i).is_some_and(word) {
                            i += 1;
                        }
                        match (b.get(i), b.get(i + 1)) {
                            (Some('.'), Some(c)) if c.is_ascii_alphabetic() || *c == '_' => i += 1,
                            _ => break,
                        }
                    }
                    Tok::Named(b[s..i].iter().collect())
                }
                '$' => {
                    i += 1;
                    let s = i;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                    if s == i {
                        return Err(Error::Query(format!(
                            "position {start}: expected a number after `$`"
                        )));
                    }
                    let n: usize = b[s..i].iter().collect::<String>().parse().unwrap();
                    if n == 0 {
                        return Err(Error::Query("parameters start at $1".into()));
                    }
                    Tok::Param(n - 1)
                }
                '"' | '\'' => {
                    let quote = c;
                    i += 1;
                    let mut s = String::new();
                    loop {
                        if i >= b.len() {
                            return Err(Error::Query(format!(
                                "position {start}: unterminated string"
                            )));
                        }
                        if b[i] == '\\' && i + 1 < b.len() {
                            i += 1;
                            // JSON's escapes, and any other letter or digit
                            // refused, since `\u00e9` was read as `u00e9`.
                            let four = |k: usize| {
                                let hex: String = b.get(k..k + 4)?.iter().collect();
                                let digits = hex.bytes().all(|c| c.is_ascii_hexdigit());
                                digits.then(|| u32::from_str_radix(&hex, 16).unwrap())
                            };
                            // In single quotes nothing but `\\`, since
                            // `'\'` ended where SQL's does not.
                            let hint = match b[i] {
                                '%' | '_' => UNESCAPED,
                                _ if quote == '\'' => SINGLE,
                                _ => "",
                            };
                            let unknown = Err(Error::Query(format!(
                                "position {}: unknown escape `\\{}`: a backslash itself is written \
                                 `\\\\`{hint}",
                                i - 1,
                                b[i]
                            )));
                            s.push(match b[i] {
                                '\\' => '\\',
                                _ if quote == '\'' => return unknown,
                                'n' => '\n',
                                't' => '\t',
                                'r' => '\r',
                                '0' => '\0',
                                'b' => '\u{8}',
                                'f' => '\u{c}',
                                'u' => {
                                    let Some(mut code) = four(i + 1) else {
                                        return unknown;
                                    };
                                    i += 4;
                                    let next = (b.get(i + 1), b.get(i + 2));
                                    if (0xD800..0xDC00).contains(&code)
                                        && next == (Some(&'\\'), Some(&'u'))
                                    {
                                        if let Some(low @ 0xDC00..=0xDFFF) = four(i + 3) {
                                            code = 0x10000 + ((code - 0xD800) << 10) + low - 0xDC00;
                                            i += 6;
                                        }
                                    }
                                    char::from_u32(code).unwrap_or('\u{FFFD}')
                                }
                                other if other.is_alphanumeric() => return unknown,
                                '%' | '_' => return unknown,
                                other => other,
                            });
                            i += 1;
                            continue;
                        }
                        if b[i] == quote {
                            i += 1;
                            if quote == '\'' && i < b.len() && b[i] == '\'' {
                                s.push('\'');
                                i += 1;
                                continue;
                            }
                            break;
                        }
                        s.push(b[i]);
                        i += 1;
                    }
                    match quote {
                        '"' => Tok::Str(s),
                        _ => Tok::Single(s),
                    }
                }
                c if c.is_ascii_digit()
                    || (c == '-' && i + 1 < b.len() && b[i + 1].is_ascii_digit()) =>
                {
                    let s = i;
                    if b[i] == '-' {
                        i += 1;
                    }
                    let mut is_float = false;
                    while i < b.len() && (b[i].is_ascii_digit() || b[i] == '_') {
                        i += 1;
                    }
                    // A date with no quotes, refused since it read as two
                    // subtractions.
                    let date: String = b[s..].iter().take(11).collect();
                    let shape: String = date
                        .chars()
                        .map(|c| if c.is_ascii_digit() { '0' } else { c })
                        .collect();
                    if shape.starts_with("0000-00-00") && shape != "0000-00-000" {
                        let date = &date[..10];
                        return Err(Error::Query(format!(
                            "position {s}: `{date}` is a subtraction here: a date is written in \
                             quotes, '{date}'"
                        )));
                    }
                    if i < b.len() && b[i] == '.' && i + 1 < b.len() && b[i + 1].is_ascii_digit() {
                        is_float = true;
                        i += 1;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                    if i < b.len() && (b[i] == 'e' || b[i] == 'E') {
                        is_float = true;
                        i += 1;
                        if i < b.len() && (b[i] == '+' || b[i] == '-') {
                            i += 1;
                        }
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                    let text: String = b[s..i].iter().filter(|c| **c != '_').collect();
                    if is_float {
                        Tok::Float(float_token(&text, s)?)
                    } else {
                        let last = out.last().map(|t: &Token| &t.tok);
                        match text.parse() {
                            Ok(n) => Tok::Int(n),
                            Err(_) if text == LEAST && last == Some(&Tok::Minus) => Tok::Least,
                            Err(_) => {
                                return Err(Error::Query(format!(
                                    "position {s}: invalid integer `{text}`"
                                )))
                            }
                        }
                    }
                }
                c if c.is_alphabetic() || c == '_' => {
                    let s = i;
                    loop {
                        while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                            i += 1;
                        }
                        // A path, `meta.lang`, since paths were read, and
                        // SQL's `o.*` since its spellings were.
                        match (b.get(i), b.get(i + 1)) {
                            (Some('.'), Some('*')) => {
                                i += 2;
                                break;
                            }
                            (Some('.'), Some(&n)) if n.is_alphabetic() || n == '_' => i += 1,
                            _ => break,
                        }
                    }
                    // A quoted key, since a webhook consumer's paths were
                    // read: the path read on, names and quoted keys; and a
                    // key no name reads as, `items.0`, refused naming it
                    // quoted.
                    #[cfg(feature = "statements")]
                    if b.get(i) == Some(&'.') && b[i - 1] != '*' {
                        let dot = i;
                        let refused =
                            |why: String| Err(Error::Query(format!("position {dot}: {why}")));
                        let digit = |i: usize| {
                            let key: String = b[i + 1..]
                                .iter()
                                .take_while(|c| c.is_ascii_alphanumeric() || **c == '_')
                                .collect();
                            format!(
                                "unexpected character `.`: a key that starts with a digit is \
                                 quoted, `.\"{key}\"`, in a webhook's event, and named by no \
                                 other path: read the whole field"
                            )
                        };
                        if b.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                            return refused(digit(i));
                        }
                        if b.get(i + 1) == Some(&'"') {
                            let mut path: String = b[s..i].iter().collect();
                            loop {
                                path.push('.');
                                if b.get(i + 1) == Some(&'"') {
                                    let mut j = i + 2;
                                    loop {
                                        match b.get(j) {
                                            None => return refused(UNTERMINATED.into()),
                                            Some('"') if j > i + 2 => break,
                                            Some(&c)
                                                if matches!(c, '"' | '\\' | '.' | '\u{7f}')
                                                    || (c as u32) < 0x20 =>
                                            {
                                                return refused(KEY_HOLDS.into())
                                            }
                                            Some(_) => j += 1,
                                        }
                                    }
                                    path.extend(&b[i + 2..j]);
                                    i = j + 1;
                                } else {
                                    let k = i + 1;
                                    let mut j = k;
                                    while j < b.len() && (b[j].is_alphanumeric() || b[j] == '_') {
                                        j += 1;
                                    }
                                    path.extend(&b[k..j]);
                                    i = j;
                                }
                                match (b.get(i), b.get(i + 1)) {
                                    (Some('.'), Some(&n))
                                        if n == '"' || n.is_alphabetic() || n == '_' => {}
                                    (Some('.'), Some(n)) if n.is_ascii_digit() => {
                                        return refused(digit(i))
                                    }
                                    _ => break,
                                }
                            }
                            out.push(Token {
                                tok: Tok::Keys(path),
                                pos: start,
                            });
                            continue;
                        }
                    }
                    // `j.*`, a token of its own since a path of it was read
                    // as a key `*`.
                    let name: String = b[s..i].iter().collect();
                    match name.ends_with('*') {
                        true => Tok::Every(name),
                        false => Tok::Ident(name),
                    }
                }
                other => {
                    return Err(Error::Query(format!(
                        "position {start}: unexpected character `{other}`"
                    )))
                }
            };
            out.push(Token { tok, pos: start });
        }
        out.push(Token {
            tok: Tok::Eof,
            pos: b.len(),
        });
        Ok(out)
    }

    /// Generated texts of every kind of token, whitespace, comment and
    /// mistake, ASCII and not: the byte walk gives the tokens, positions
    /// and errors the character walk gave.
    #[test]
    fn the_byte_walk_reads_as_the_char_walk_did() {
        let pieces = [
            "get",
            "docs",
            "şehir",
            "名前",
            "_x1",
            "a_b",
            "Ω",
            " ",
            "  ",
            "\t",
            "\n",
            "\u{0B}",
            "\u{A0}",
            "\u{3000}",
            "\u{2028}",
            "{",
            "}",
            "(",
            ")",
            "[",
            "]",
            ",",
            ":",
            "@",
            "*",
            "~",
            ";",
            "=",
            "==",
            "!=",
            "!",
            "<",
            "<=",
            "<>",
            ">",
            ">=",
            "$1",
            "$23",
            "$",
            "$0",
            "12",
            "-3",
            "-3.5",
            "1_000",
            "1e5",
            "2.5E-3",
            "7e",
            "1.",
            "-",
            "+",
            "/",
            "n-1",
            "-x",
            // After a space, so that no `$` before it makes a parameter.
            " 9223372036854775808",
            " -9223372036854775808",
            "--c\n",
            "-- c",
            "#c\n",
            "#",
            "\"s\"",
            "'q'",
            "''",
            "'a''b'",
            "||",
            "\"a\\\"b\"",
            "'x\\\\n'",
            "\"x\\n\"",
            "\"ü\\ğ\"",
            "\"\\u00e9\"",
            "\"\\ud83d\\ude00\"",
            "\"\\ud83d\\u0041\"",
            "\"\\ude00\\ud83d\"",
            "\"\\u00g0\"",
            "\"\\u12\"",
            "\"\\b\\f\\/\"",
            "'50\\%'",
            "\"a\\_\"",
            "\"\\1\"",
            "'ü\\d'",
            "'x\\n'",
            "'\\'",
            "'\\u00e9'",
            "# 4 =",
            "# 4",
            "#4,",
            "# $1\n",
            "# x and",
            "# (4)",
            "# -4 <",
            "# ~4 ",
            "# '4' ",
            "# 4 << 2 ",
            "# 4) ",
            "f # 4 ",
            "in (1) # 4 ",
            "g(f) # $1 ",
            "= 1 # 4 ",
            "= $1 # $2 ",
            "limit 5 # 4 ",
            "offset $1 ",
            " and ",
            " or b = ",
            " is ",
            " not ",
            " null",
            " in (",
            " like ",
            " between ",
            " desc ",
            " where ",
            " limit ",
            "create collection ",
            "alter table ",
            "create index ",
            "#>",
            "#>>",
            "#-",
            "#- 'a'",
            "#-$1",
            "#-\t Array[",
            "#- a",
            "2026-01-01",
            "2026-1-1",
            "2026",
            "-01",
            "\"unterminated",
            "'",
            "\\",
            "\"a\\",
            "é",
            "\u{301}",
            "𝔸",
            "%",
            "^",
            "&",
            "|",
            "+",
            "/",
            "?",
            ".",
            "0.5",
            "-0",
            "99999999999999999999",
            "1e400",
            "_",
            "x",
            "\u{0}",
        ];
        let mut x = 0x2545_F491_4F6C_DD1Du64;
        for _ in 0..40_000 {
            let mut text = String::new();
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            for _ in 0..(x % 12) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                text.push_str(pieces[(x % pieces.len() as u64) as usize]);
            }
            // The character walk unwrapped a parameter's number, and a
            // number past `usize` was a panic; the byte walk refuses it.
            let b = match std::panic::catch_unwind(|| tokenize_chars(&text)) {
                Ok(b) => b,
                Err(_) => {
                    assert!(tokenize(&text).is_err(), "{text:?}");
                    continue;
                }
            };
            let a = tokenize(&text);
            match (&a, &b) {
                (Ok(a), Ok(b)) => assert_eq!(a, b, "{text:?}"),
                (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string(), "{text:?}"),
                _ => panic!("{text:?}: {a:?} against {b:?}"),
            }
        }
    }

    /// [`Unclosed`] fed a generated text in pieces, cut anywhere: where
    /// the lexer reads the text it agrees on the brackets left open and on
    /// the string, and where the lexer finds a string unterminated it is in
    /// one -- over quotes, escapes, comments and brackets, ASCII and not.
    #[test]
    fn the_gate_reads_as_the_lexer() {
        let pieces = [
            "get",
            " ",
            "\n",
            "\t",
            "(",
            ")",
            "[",
            "]",
            "{",
            "}",
            "\"",
            "'",
            "\\",
            "\\\"",
            "--",
            "-",
            "#",
            ";",
            "a",
            "1",
            "1e5",
            "7e",
            "-3",
            "x - 1",
            "[1, 2]",
            "\"a;b\"",
            "'it''s'",
            "-- it's\n",
            "# \"\n",
            "ş",
            "名",
            "\u{A0}",
            ",",
            ":",
            "\r\n",
            // pgvector's `<#>`, no comment, beside the `#` that begins one.
            "<",
            ">",
            "<#>",
            "<#",
            "#>",
            "#-",
            "#- \t",
            "$",
            "<->",
            // A quoted key, after a name's dot, and a dot after anything.
            ".",
            "\u{1}",
        ];
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        let mut rnd = |n: usize| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x % n as u64) as usize
        };
        for _ in 0..50_000 {
            let mut text = String::new();
            for _ in 0..rnd(14) {
                text.push_str(pieces[rnd(pieces.len())]);
            }
            let mut gate = Unclosed::default();
            let mut at = 0;
            while at < text.len() {
                let mut to = (at + 1 + rnd(6)).min(text.len());
                while !text.is_char_boundary(to) {
                    to += 1;
                }
                gate.feed(&text[at..to]);
                at = to;
            }
            match tokenize(&text) {
                Ok(toks) => {
                    let depth: i64 = toks
                        .iter()
                        .map(|t| match t.tok {
                            Tok::LParen | Tok::LBracket | Tok::LBrace => 1,
                            Tok::RParen | Tok::RBracket | Tok::RBrace => -1,
                            _ => 0,
                        })
                        .sum();
                    assert_eq!(gate.quote, 0, "{text:?}");
                    assert_eq!(gate.depth, depth, "{text:?}");
                }
                Err(e) if e.to_string().ends_with(UNTERMINATED) => {
                    assert!(gate.quote != 0, "{text:?}")
                }
                Err(_) => {}
            }
        }
    }

    /// What follows an operand is read by no call for each of its words: a line
    /// of `not`s after `flags # 4` took a frame each, and 390 KB of them, in a
    /// statement whoever may ask a server anything sends, ended its process.
    #[test]
    fn a_line_of_nots_after_an_operand_takes_no_frame_each() {
        for (nots, xor) in [(0, true), (1, true), (2, false), (400_000, false)] {
            let line = format!("flags # 4 {}in (1, 2)", "not ".repeat(nots));
            assert_eq!(xor_operator(&line, 6), xor, "{nots}");
        }
    }

    #[test]
    fn comments_skipped() {
        let t = tokenize("get docs -- comment\n# another comment\nlimit 1").unwrap();
        let idents: Vec<String> = t
            .iter()
            .filter_map(|x| match &x.tok {
                Tok::Ident(s) => Some(s.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(idents, vec!["get", "docs", "limit"]);
    }

    /// A `put`'s text is read with its lists kept to 8 GiB, a list's
    /// numbers and its place among the lists counted in 32 bits each, which
    /// no shorter text can carry past; one byte more is refused naming the
    /// bound, where a list of 2^32 numbers carried into its place, and the
    /// 2^32 + 1st list's place out of the word. Driven where it is decided,
    /// as no test makes a text of 8 GiB.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_put_s_text_is_counted_to_8_gib_and_refused_past() {
        assert_eq!(KEPT_TEXT, 8 << 30);
        assert!(countable(KEPT_TEXT as usize).is_ok());
        let past = countable(KEPT_TEXT as usize + 1).unwrap_err().to_string();
        assert!(
            past.contains("a put or an insert is at most 8589934592 bytes (8 GiB)")
                && past.contains("this one is 8589934593"),
            "{past}"
        );
        assert!(tokenize_kept("put t [1, 2.5]").is_ok());
    }

    /// Each place the lexer steps to is past what a test found there, at
    /// most the text's length, and each count is of what the text holds
    /// (docs/design/conventions.md#arithmetic): a text cut anywhere, its
    /// head or its tail, is lexed or refused every way it is read -- tokens,
    /// vectors, lists as written, vectors kept as written and read back,
    /// the shell's gate -- none panicking, in a test build, whose overflow
    /// checks panic at a sum past its bound. A name's dot read on into a
    /// path asks for a byte after it (`a.` at the text's end), and a list
    /// kept as written reads back the numbers its slot counted.
    #[test]
    fn a_text_cut_anywhere_is_lexed_or_refused_every_way() {
        let texts = [
            r#"put docs {"v": [0.5, -1e-3, 2, 16777217, 1.00000001], "w": [3, 4], "tags": ["a", 'it''s', "x\"y\\n"], n: -3} returning *"#,
            "get docs where a.b.c = $1 and x <-> [1, 2.5e+3, -4] < 0.5 and y in [1, 2] and z <= $2 and w <> 3 and v >= 4 and u != 5 and t == 6 -- note\n limit 10",
            r#"get t where meta."order-id" = 'x' and o.* != 1 and $from = 2 and $jwt.sub = 'a' and items.0 = 1 # end"#,
            "select a || b, -x, n-1, 1_000, 7e5, 1.5E-3, @x, ~y, *, a/b; get \"名前\" where şehir = 'İ' and k <=> [1] and q <#> [2]",
            r#"facet f ranges [1, 2.5] {"a": {"b": [1, 2]}} ( ) : ! != $0 $9223372036854775808 'a\"#,
        ];
        let lex_every_way = |t: &str| {
            let _ = tokenize(t);
            let _ = tokenize_values(t);
            if let Ok(toks) = tokenize_vectors(t) {
                assert!(matches!(toks.last(), Some(Token { tok: Tok::Eof, .. })));
            }
            if let Ok((toks, mut kept)) = tokenize_kept(t) {
                for tok in &toks {
                    if let Tok::Vector(v) = &tok.tok {
                        assert_eq!(kept.next(v).len(), v.len(), "{t:?}");
                    }
                }
            }
            let mut gate = Unclosed::default();
            gate.feed(t);
            let _ = gate.is_open();
        };
        for t in texts {
            for (k, _) in t.char_indices().chain([(t.len(), ' ')]) {
                lex_every_way(&t[..k]);
                lex_every_way(&t[k..]);
            }
        }
        // A parameter's number read as a `usize`: the highest an `i64`
        // holds is one, named back as it was written; past it, and 0, are
        // refused.
        let top = tokenize("$9223372036854775807").unwrap();
        assert_eq!(top[0].tok, Tok::Param(9_223_372_036_854_775_806));
        assert_eq!(top[0].tok.describe(), "$9223372036854775807");
        let past = tokenize("$9223372036854775808").unwrap_err().to_string();
        assert!(
            past.contains("no parameter is numbered that high"),
            "{past}"
        );
        assert!(tokenize("$0").is_err());
    }
}
