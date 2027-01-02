//! Full-text index: a tokenizer, an inverted index and BM25.
//!
//! **Why a sparse structure instead of reusing the vector index.** Measured on
//! BEIR SciFact (5 183 documents, 300 queries): this index scores nDCG@10
//! 0.662 against 0.645 for a 90 MB transformer, a gap a paired bootstrap
//! cannot separate from zero (p = 0.18). It gets there out of 9.1 MB of
//! postings over 7.8 MB of documents. The same corpus encoded as
//! 4096-dimensional hashed term vectors reaches the same 0.662 and costs
//! 85 MB of arena, or 21 MB quantised to int8 -- and in a database whose
//! whole file is resident that is the whole argument. Lexical retrieval is a
//! sparse problem and wants a sparse structure.
//!
//! Queries are answered with MaxScore pruning, so a common term with a long
//! postings list costs its walk only while it can still change the answer.
//!
//! **What it is not: semantic.** On BEIR FiQA, where questions share little
//! vocabulary with the answers that resolve them, this index scores 0.232
//! against the same transformer's 0.368 -- a gap that *is* significant. No
//! amount of tuning closes it, because no amount of counting words recovers a
//! meaning the words do not carry. That is what `rerank` is for: this index
//! chooses the candidates, stored vectors order them.

// Without the `text` feature the index's code is here but unused: the index
// is a type of no value (`off.rs`), and the compiler drops the rest. The
// tokenizer stays, for what else splits text.
#![cfg_attr(not(feature = "text"), allow(dead_code, unused_imports))]

use crate::error::{Error, Result};
#[cfg(feature = "text")]
use crate::fuzzy::{typos, Dictionary};
use crate::maps::Map;
use crate::schema::TextIndexSpec;
#[cfg(feature = "text")]
use crate::store::DocMap;
use crate::value::DocId;
pub use charge::{Charge, Work, FREE, IDLE};
use std::cmp::Ordering;
use std::collections::BinaryHeap;
#[cfg(feature = "text")]
use {
    charge::{Meter, Sorts, Tally},
    terms::{List, Postings, Terms},
};

// What a `match` is charged, where a budget holds it.
pub(crate) mod charge;
#[cfg(feature = "text")]
mod terms;

// Written by `tools/fold/gen.py`: what a Latin or Greek letter folds to.
mod fold;

/// How loosely a `match` reads its query's words: `match body $1 fuzzy`,
/// `fuzzy 1`, `prefix`. Plain -- no edits, no prefix -- is a `match` as it
/// always was, down the same code.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loose {
    /// The most edits a word may take, 0 to 2, each word held besides to
    /// what its length allows ([`crate::fuzzy::typos`]): `fuzzy` alone is
    /// 2, so the length decides.
    pub fuzzy: u8,
    /// The query's last word also matches the words it begins: what a
    /// search box sends as it is typed into.
    pub prefix: bool,
}

impl Loose {
    pub fn is_plain(&self) -> bool {
        self.fuzzy == 0 && !self.prefix
    }
}

/// The rows a statement reads, where it reads fewer than the index holds,
/// as whether it reads one of a list's: a scoped token's `match`, the rows
/// its filter selects ([`crate::query::Match::within`]). `None`: every row. Under
/// `@text(accents)` it decides whether a word typed with accents reads its
/// spelling, which only a row the statement reads may decide
/// (`TextIndex::holds`).
pub type Reads<'a> = Option<&'a dyn Fn(&[DocId]) -> bool>;

/// `test`, where the statement reads `within` alone: never in the browser,
/// which holds no scoped token, so that none of it is built there.
#[cfg(feature = "text")]
#[inline(always)]
fn those_of<'a>(within: Option<&[DocId]>, test: &'a dyn Fn(&[DocId]) -> bool) -> Reads<'a> {
    match cfg!(target_arch = "wasm32") {
        true => None,
        false => within.map(|_| test),
    }
}

/// The most words of an index one word of a query may reach through
/// `fuzzy` or `prefix`, itself among them. Past it the query is refused,
/// never cut: a word read as the first 10 000 of its 30 000 completions is
/// a wrong answer believed right. 10 000 as `near` and `match` answer at
/// most 10 000 rows: FiQA's 80 426 words hold no prefix of one letter
/// reaching more (`s` reaches 7 020, `co` 2 245, `con` 794), so a search
/// box is refused only at a first letter over a larger vocabulary. Each
/// word reached is a list merged into its word's: over 100 000 documents of
/// 60 000 made-up words a word's first two letters took 3.0 ms, its first
/// three 0.44 (`make fuzzy-bench`).
pub const MAX_EXPANSIONS: usize = 10_000;

/// The most characters a word `fuzzy` or `prefix` reads loosely holds:
/// Lucene's and Elasticsearch's longest token, over five times English's
/// longest dictionary word. Past it the query is refused, never cut
/// (`TextIndex::loose_read`). It bounds the walk (`Dictionary::near`),
/// which goes a level a character of its path, two stack frames each, and
/// keeps a row of the query's length and one a level: never deeper than
/// the word and its edits, 258 levels -- `prefix`'s words below a node it
/// reaches read in a loop -- and 66 KB of rows, whatever the index holds.
/// Unbounded, a fuzzy word as long as one a row held walked it to its end:
/// 13 800 letters overflowed a server connection's 8 MiB stack, an abort
/// of every tenant on the node.
pub const MAX_LOOSE_CHARS: usize = 255;

/// What a word found near a query's word counts for, by its distance: one
/// it begins (`prefix`), one edit away, two. Of the weight the word's
/// variants of that distance carry together, as one term (`Reach`).
/// Measured on BEIR with a typo in each query (`make beir`, nDCG@10), a
/// word one edit away is the word meant -- at the whole weight SciFact's
/// typed queries went 0.636 -> 0.663, at half 0.657 -- and two away is as
/// often another word: at the whole weight FiQA's went 0.2125 -> 0.2261, at
/// a quarter 0.2292.
#[cfg(feature = "text")]
const NEAR_WEIGHT: [f32; 3] = [1.0, 1.0, 0.25];

/// What a derived index of the text index's is held in: a lock natively,
/// a second reader waiting for the first one's build, a cell in the
/// browser, which has one thread -- as `engine::Derived` holds an index.
#[cfg(all(feature = "text", not(target_arch = "wasm32")))]
type Lazy<T> = std::sync::OnceLock<T>;
#[cfg(all(feature = "text", target_arch = "wasm32"))]
type Lazy<T> = std::cell::OnceCell<T>;

/// Calls `f` with every term in `text`, lowercased, I-folded and its
/// accents folded.
///
/// The ASCII path hands out a borrowed slice and allocates nothing; anything
/// else folds through the Unicode default case mapping into a reused buffer.
/// That is the same trade `query::like_match` makes and for the same reason --
/// dropping the folding path would lose `ÇALIŞMA` matching `çalışma`, which
/// every non-English corpus depends on.
///
/// **The dotted and dotless I are folded together**, and that is not what the
/// default mapping does. Unicode is locale-blind, so `İ` (U+0130) lowercases
/// to `i` followed by a COMBINING DOT ABOVE -- a two-code-point term nobody
/// can type, so `İstanbul` was unreachable from `istanbul`. `I` went to `i`
/// while `ı` stayed, so `IŞIK` missed `ışık` as well.
///
/// `I`, `İ`, `ı` and `i` therefore all index as `i`, and a stray combining dot
/// is dropped. The cost is the `kız`/`kiz` distinction, a real Turkish minimal
/// pair; the gain is that case stops deciding whether a word is findable.
///
/// Measured on the Turkish WebFAQ retrieval set (144 846 documents, 10 000
/// queries), nDCG@10 moves 0.4823 -> 0.4841 when the queries are capitalised
/// the way the corpus is, and 0.4729 -> 0.4841 when they are typed in
/// lowercase the way a person actually types them. Small both times, because
/// in that corpus query and document mostly break the same way and so still
/// meet; the point is the second column, where after the fold the two are the
/// same number. Case no longer decides.
///
/// **A Latin or Greek letter folds to its base letter** (`fold.rs`, written
/// by `tools/fold/gen.py`): `Sütlaç`, `sütlaç` and `sutlac` are one term,
/// so a word typed on a keyboard without the letters finds the word
/// written with them. nDCG@10 by BM25 over WebFAQ's queries typed without
/// accents went 0.4095 -> 0.4835 in Turkish, 0.2113 -> 0.6005 in
/// Vietnamese and 0.3119 -> 0.6002 in Greek. A combining mark after such a
/// letter, or after ASCII, is the accent the fold drops; after a letter of
/// a script that stays as written it stays in the word with it. Under
/// `@text(accents)` a word whose accents make it another is indexed as
/// written as well (`WRITTEN`, [`indexed_terms`]), which a query typed with
/// accents reads (`TextIndex::read_words`).
///
/// **A script written without spaces is indexed in runs of characters.** Han,
/// kana and Hangul, and Thai, Lao, Khmer and Myanmar, run their words
/// together or hang particles on them, so a run of them is indexed as its
/// overlapping pairs of characters -- `東京都に` is `東京`, `京都`, `都に` --
/// or triples for the four whose characters are letters rather than
/// syllables, and a query's find the documents that hold them anywhere.
/// Whole, a run was one term no query repeated. nDCG@10 by BM25, before and
/// after: C-MTEB's EcomRetrieval 0.006 -> 0.439 and CovidRetrieval 0.162 ->
/// 0.868, WebFAQ's Chinese 0.146 -> 0.686, JaGovFaqs 0.119 -> 0.582, WebFAQ's
/// Korean 0.537 -> 0.682 and its Thai 0.448 -> 0.547 -- pairs of Thai
/// letters were 0.495 at a query three times as slow, too common to tell
/// documents apart.
pub fn for_each_term(text: &str, mut f: impl FnMut(&str)) {
    terms(text, false, &mut |t, _, _| f(t));
}

/// What a word's term as written starts with, beside its fold, where its
/// accents make it another word and the index keeps them
/// (`TextIndexSpec::accents`): `Sütlaç` is `sutlac` and `~sütlaç`. A term
/// is letters and digits by construction, so the mark is free, as `^` is
/// for a prefix.
pub(crate) const WRITTEN: char = '~';

/// [`for_each_term`], each character of a run of Han, kana or Hangul handed
/// out as well as each pair when `chars` is set (`TextIndexSpec::chars`).
///
/// `f` is a trait object: generic over it, the tokenizer was compiled once
/// for every caller -- insert, remove and search, with prefixes and without
/// -- six copies and 8 KB of the browser module.
///
/// Each term comes with where it stands in `text`, its first byte and the
/// one past its last: what highlighting marks (`highlight.rs`), so that a
/// marked span is exactly the text a term the index matched was read from.
/// The index passes them over.
///
/// It knows no `accents`: a word as written is handed out by
/// [`indexed_terms`] around it, so the tokenizer every index runs tests no
/// flag for it. With the flag tested here a word at a time, an index
/// without the option paid for it: Russian 21.84 -> 22.68 ns a byte against
/// main, and 22.18 without it (docs/design/text.md#tokenizer).
///
/// A letter of a script the fold never reaches takes the path it took
/// before anything folded: one test of its range ([`stays`]) and the
/// standard library's lowercase, called from this loop once, so that the
/// compiler inlines its tables here as it did then. With a second call in
/// the fold's arm both went out of line, and Russian retired 2.5 to 3.7%
/// more instructions tokenizing than main.
pub(crate) fn terms(text: &str, chars: bool, f: &mut dyn FnMut(&str, usize, usize)) {
    let mut buf = String::new();
    // A combining mark is not alphanumeric, so a plain `is_alphanumeric`
    // split would cut `I\u{307}stanbul` -- the decomposed spelling of
    // `İstanbul`, and what the default mapping leaves behind -- or a
    // decomposed `re\u{301}sume\u{301}` into two terms. Keep it inside the
    // word; it is dropped below. So are a Thai or a Khmer word's marks, some
    // of which are not letters: split at them, `ไม่` lost its tone mark.
    for raw in text.split(splits_words) {
        if raw.is_empty() || raw.chars().all(combining) {
            continue;
        }
        // `split` hands out slices of `text`, so where one starts is how far
        // its pointer is past the text's.
        let base = raw.as_ptr() as usize - text.as_ptr() as usize;
        // ASCII is its own answer lowercased -- `I` folds to `i` -- and never
        // reaches the fold's table, so English pays nothing for it.
        if raw.is_ascii() {
            if raw.bytes().any(|b| b.is_ascii_uppercase()) {
                buf.clear();
                buf.push_str(raw);
                buf.make_ascii_lowercase();
                f(&buf, base, base + raw.len());
            } else {
                f(raw, base, base + raw.len());
            }
            continue;
        }
        // A run of a script written without spaces is its runs of characters
        // (`grams`), what is between them a word as any other.
        let mut rest = raw;
        while let Some(first) = rest.chars().next() {
            let n = gram(first);
            let end = rest
                .char_indices()
                .find(|&(_, c)| gram(c) != n)
                .map_or(rest.len(), |(i, _)| i);
            // Checked, though `end` is a boundary: `split_at`'s panic formats
            // the character it would cut into.
            let (run, after) = rest.split_at_checked(end).unwrap_or((rest, ""));
            let at = base + (raw.len() - rest.len());
            rest = after;
            if n > 0 {
                grams(run, at, n, chars && n == 2, f);
                continue;
            }
            buf.clear();
            // Whether a combining mark here is an accent the fold drops: one
            // after ASCII or a Latin or Greek letter is (`e\u{301}` is `é`,
            // so `e`; U+0307 is what the default mapping leaves behind for
            // `İ`); one after a letter of a script that stays as written
            // stays with it -- `е\u{308}` is `ё` written decomposed, which
            // folds to `е` no more than `ё` does.
            let mut drops = true;
            for c in run.chars() {
                if c.is_ascii() {
                    buf.push(c.to_ascii_lowercase());
                    drops = true;
                    continue;
                }
                // Cyrillic and every other script the fold leaves as
                // written: lowercased as before anything folded.
                if stays(c) {
                    buf.extend(c.to_lowercase());
                    drops = false;
                    continue;
                }
                match c {
                    '\u{0300}'..='\u{036F}' => {
                        if !drops {
                            buf.push(c);
                        }
                    }
                    'İ' | 'ı' => {
                        buf.push('i');
                        drops = true;
                    }
                    // Latin-1's signs, IPA and the modifier letters (`ə`,
                    // `ʻ`), outside the table and each its own lowercase:
                    // as written, a mark after them dropped as after any
                    // Latin letter (`KEPT`).
                    KEPT_LO..=KEPT_HI | KEPT_IPA_LO..=KEPT_IPA_HI => {
                        buf.push(c);
                        drops = true;
                    }
                    // A full-width Latin letter or digit, as Japanese and
                    // Chinese text writes them (`ＩＴ`, `２０２３`), is the
                    // ASCII one.
                    '\u{FF01}'..='\u{FF5E}' => {
                        buf.push(full_width(c));
                        drops = true;
                    }
                    // A Latin or Greek letter: the table's byte, whether it
                    // folds, stays or is a capital of a letter that stays
                    // (`Α` is `α`), one lookup; the rare one it says to
                    // lowercase first, lowercased and looked up again. Latin
                    // and Greek drop the marks after them, folded or not.
                    _ => {
                        if !fold_into(&mut buf, c) {
                            lower_folded(&mut buf, c);
                        }
                        drops = true;
                    }
                }
            }
            // A run of marks alone is no word.
            if buf.is_empty() {
                continue;
            }
            f(&buf, at, at + run.len());
        }
    }
}

/// Every overlapping run of `n` characters in `run` -- the whole of it when it
/// is shorter -- and each character as well with `chars`. The starts of the
/// last `n` characters are held in a ring, so a run allocates nothing.
/// `at` is where the run starts in the text the spans are of.
fn grams(run: &str, at: usize, n: usize, chars: bool, f: &mut dyn FnMut(&str, usize, usize)) {
    let mut starts = [0usize; 3];
    let mut seen = 0;
    for (i, c) in run.char_indices() {
        let end = i + c.len_utf8();
        // `get`: the ends are the characters' own, and an index would keep
        // its panic's formatting of a `char` in the browser module.
        if chars {
            f(run.get(i..end).unwrap_or(""), at + i, at + end);
        }
        starts[seen % n] = i;
        seen += 1;
        if seen >= n {
            // The oldest of the last `n` characters: the one `n` back.
            let from = starts[seen % n];
            f(run.get(from..end).unwrap_or(""), at + from, at + end);
        }
    }
    if seen < n && !(chars && seen == 1) {
        f(run, at, at + run.len());
    }
}

/// The letters below the table and between its first range and Greek
/// that the tokenizer keeps as written, each its own lowercase
/// (`what_the_table_leaves_is_its_own_lowercase`): handed to the cold path
/// with the rest the table holds no byte for, Azerbaijani's `ə` and
/// Uzbek's `ʻ` were a call each.
const KEPT_LO: char = '\u{0080}';
const KEPT_HI: char = '\u{00BF}';
const KEPT_IPA_LO: char = '\u{0250}';
const KEPT_IPA_HI: char = '\u{02FF}';

/// Whether `c`, not ASCII, is of a script the fold leaves as written: a
/// letter neither the table nor its lowercase reaches -- Cyrillic and every
/// block up to the Latin and Greek extensions, and every one past them but
/// the Angström sign (its lowercase is `å`) and the full-width forms.
/// `every_character_folds_as_its_lowercase_and_once` holds the ranges to
/// the table. A `match`, a range tested a branch: written as a `matches!`
/// of the four ranges, the compiler tested them together in vector
/// registers, a dozen instructions a Cyrillic letter.
#[inline(always)]
fn stays(c: char) -> bool {
    let u = c as u32;
    match u {
        0x0400..=0x1DFF => true,
        0x2000.. => u != 0x212B && !(0xFF01..=0xFF5E).contains(&u),
        _ => false,
    }
}

/// `c`, which the table says to lowercase first or does not hold,
/// lowercased and each letter of that folded: a capital whose lowercase no
/// byte holds (`Þ`, `Ŋ`), one whose lowercase is outside the table, the
/// Angström sign. Out of the
/// loop, which keeps its one call of the lowercase for the scripts that
/// stay ([`terms`]).
#[cold]
#[inline(never)]
fn lower_folded(buf: &mut String, c: char) {
    for l in c.to_lowercase() {
        if !fold_into(buf, l) {
            buf.push(l);
        }
    }
}

/// A full-width Latin letter or digit (`ＩＴ`, `２０２３`, U+FF01 to U+FF5E)
/// as the ASCII one, lowercase.
fn full_width(c: char) -> char {
    char::from_u32(c as u32 - 0xFEE0)
        .unwrap_or(c)
        .to_ascii_lowercase()
}

/// `run`, a word `terms` folded to `fold`, as written into `out`, behind
/// [`WRITTEN`] -- lowercased, the `I` forms folded and a full-width letter
/// its ASCII one, as the index read every word before it folded accents, a
/// combining accent kept -- and whether its accents make it another word
/// than its fold. ASCII is its fold already. A run of a script written
/// without spaces never reaches it: its terms are slices of the text,
/// which [`indexed_terms`] asks nothing of.
///
/// Case decides no more than it does for the fold: a letter whose
/// uppercase lowercases to another letter is that letter, as the fold
/// reads it -- the final `ς` is `σ`, which `Σ` lowercases to wherever it
/// stands, `ſ` is `s` and the Greek symbol forms their letters. Kept as it
/// is, `ς` made every Greek word ending in it a term as written with no
/// accent to it, and `οδος` found what `ΟΔΟΣ` did not.
///
/// A second pass over a word the first folded, made only under
/// `@text(accents)`: in the one pass, beside the fold, every index paid
/// for a second buffer it never handed out.
fn as_written(run: &str, fold: &str, out: &mut String) -> bool {
    if run.is_ascii() {
        return false;
    }
    out.clear();
    out.push(WRITTEN);
    for c in run.chars() {
        match c {
            _ if c.is_ascii() => out.push(c.to_ascii_lowercase()),
            'İ' | 'ı' => out.push('i'),
            // What the default mapping leaves behind for `İ`.
            '\u{0307}' => {}
            '\u{FF01}'..='\u{FF5E}' => out.push(full_width(c)),
            'ς' => out.push('σ'),
            'ſ' => out.push('s'),
            'ϐ' => out.push('β'),
            'ϑ' => out.push('θ'),
            'ϕ' => out.push('φ'),
            'ϖ' => out.push('π'),
            'ϰ' => out.push('κ'),
            'ϱ' => out.push('ρ'),
            'ϵ' => out.push('ε'),
            // A long s with a dot above, and the prosgegrammeni, `ι` apart.
            'ẛ' => out.push('ṡ'),
            '\u{1FBE}' => out.push('ι'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out.len() != fold.len() + 1 || !out.ends_with(fold)
}

/// Where text is cut into words: at what is neither a letter nor a digit,
/// a combining mark or a mark a word of a script holds.
pub(crate) fn splits_words(c: char) -> bool {
    !c.is_alphanumeric() && !combining(c) && !marked(c)
}

/// A combining diacritical mark (U+0300 to U+036F): the accents a letter
/// written decomposed carries after it, kept inside its word and dropped
/// from its term after a Latin or Greek letter.
pub(crate) fn combining(c: char) -> bool {
    matches!(c, '\u{0300}'..='\u{036F}')
}

/// Pushes what the table folds `c` to (`fold.rs`, written by
/// `tools/fold/gen.py`), its base letter or letters lowercase -- `Ş` and `ş`
/// are `s`, `ǽ` is `ae`, `ά` is `α`, `α` and `Α` are `α`, `ð` is `ð` -- and
/// says whether it held one: not for a code point outside it, nor for one
/// it says to lowercase first (`LOWER`, `Þ`). Inlined into the tokenizer's loop, a call apart cost Greek
/// 4% and Turkish 1% of the instructions tokenizing; one `push` of the
/// letter it reads, not one an arm, keeps the copy small. The browser
/// module, built for size, keeps it a function of its own.
#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
fn fold_into(buf: &mut String, c: char) -> bool {
    let Some(&byte) = fold::at(c as u32).and_then(|at| fold::TABLE.get(at)) else {
        return false;
    };
    let one = match byte {
        0 => c,
        fold::LOWER => return false,
        1..=0x1F => {
            buf.push_str(fold::PAIRS.get(byte as usize - 1).copied().unwrap_or(""));
            return true;
        }
        0x20..=0x7F => byte as char,
        _ => char::from_u32(0x300 + byte as u32).unwrap_or(c),
    };
    buf.push(one);
    true
}

/// How a run of `c`'s script is indexed: in overlapping runs of 2
/// characters for Han, kana and Hangul, whose characters are syllables or
/// words, and of 3 for Thai, Lao, Khmer and Myanmar, whose are letters; 0
/// for a script that spaces its words, whose words are the terms.
pub(crate) fn gram(c: char) -> usize {
    match c as u32 {
        0x0E00..=0x0EFF      // Thai, Lao
        | 0x1000..=0x109F    // Myanmar
        | 0x1780..=0x17FF => 3, // Khmer
        0x1100..=0x11FF      // Hangul jamo
        | 0x3005..=0x3007    // 々, 〆, 〇
        | 0x3041..=0x30FF    // Hiragana, Katakana
        | 0x3131..=0x318E    // Hangul compatibility jamo
        | 0x31F0..=0x31FF    // Katakana phonetic extensions
        | 0x3400..=0x4DBF    // Han, extension A
        | 0x4E00..=0x9FFF    // Han
        | 0xA960..=0xA97F    // Hangul jamo extended-A
        | 0xAC00..=0xD7FF    // Hangul syllables, jamo extended-B
        | 0xF900..=0xFAFF    // Han compatibility
        | 0xFF66..=0xFFDC    // half-width katakana and Hangul
        | 0x20000..=0x3FFFF => 2, // Han of the other planes
        _ => 0,
    }
}

/// A mark of a script whose words hold marks that are not letters -- a Thai
/// tone mark, a Khmer or Myanmar sign -- kept inside the word.
fn marked(c: char) -> bool {
    matches!(c as u32, 0x0E31..=0x0E4E | 0x0EB1..=0x0ECD | 0x102B..=0x103E | 0x17B4..=0x17D3)
}

/// `for_each_term` collected. For queries and tests, where the allocation is
/// noise next to the postings walk that follows.
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for_each_term(text, |t| out.push(t.to_string()));
    out
}

/// Every term a document contributes under `spec`: the words, and their
/// prefixes when the index asks for them.
///
/// The prefixes are marked with a leading `^` so they cannot collide with a
/// real word of the same length -- a term is alphanumeric by construction, so
/// the marker is free. They count towards the document length as well, which
/// is what keeps BM25's normalisation meaningful: every document grows by
/// roughly the same factor, so `dl / avgdl` is where it was.
pub fn for_each_indexed_term(text: &str, spec: &TextIndexSpec, mut f: impl FnMut(&str)) {
    indexed_terms(text, spec, &mut |t, _, _| f(t));
}

/// [`for_each_indexed_term`], each term with the span of `text` it was read
/// from: a prefix the span of its whole word, which is what it matched.
///
/// With `accents` (`TextIndexSpec::accents`), a word whose accents make it
/// another word is handed out twice, on the same span: its fold, then its
/// form as written behind [`WRITTEN`] ([`as_written`]), its prefixes after
/// them -- a word's prefixes are its fold's. Around the tokenizer, so that
/// an index without the option, or prefixes, hands it `f` as it is, and
/// one with either pays one call a word for both: nested, one closure for
/// each, `@text(accents)` paid two.
pub(crate) fn indexed_terms(
    text: &str,
    spec: &TextIndexSpec,
    f: &mut dyn FnMut(&str, usize, usize),
) {
    let (prefixes, accents) = (spec.prefixes(), spec.accents);
    if prefixes.is_none() && !accents {
        return terms(text, spec.chars, f);
    }
    let (mut buf, mut written) = (String::new(), String::new());
    let start = text.as_ptr() as usize;
    terms(text, spec.chars, &mut |w, from, to| {
        f(w, from, to);
        // A term handed out as the text itself -- a word of lowercase
        // ASCII, a run of Han or Thai, every gram of which is a slice of
        // it -- is its own spelling: asked no more, as the tokenizer's
        // ASCII path asked nothing before the second pass moved out of it.
        if accents
            && w.as_ptr() as usize != start + from
            && as_written(text.get(from..to).unwrap_or(""), w, &mut written)
        {
            f(&written, from, to);
        }
        let Some(prefixes) = &prefixes else {
            return;
        };
        // `chars`, not bytes: a Turkish word is not one byte per letter, and
        // slicing it as if it were would panic on a boundary.
        let n = w.chars().count();
        for k in prefixes.clone() {
            if n <= k {
                break; // the whole word is already indexed above
            }
            buf.clear();
            buf.push('^');
            buf.extend(w.chars().take(k));
            f(&buf, from, to);
        }
    });
}

/// An inverted index with BM25 scoring.
///
/// Like the HNSW graph this is derived data -- it is built from the
/// documents by the first statement that reads it after an open. Unlike the
/// graph it is *not* persisted: building it measures 16 us per document
/// (SciFact, 85 ms for 5 183) against the graph's ~44 us. A second record
/// kind, and the validation path that would have to come with it, was not
/// worth ~2 s per 100 000 documents.
#[cfg(feature = "text")]
pub struct TextIndex {
    pub spec: TextIndexSpec,
    /// term -> postings, kept ascending by document id so `search` can merge
    /// them without sorting ([`terms`]). Its table grows a shard at a time:
    /// a field whose rows bring terms of their own -- an id, a code, a name
    /// -- took its doublings whole under the write lock, 125-132 ms at 1.8
    /// million terms and 276-324 at 3.7 million.
    postings: Terms,
    /// document -> term count, for the length normalisation.
    /// Each document's number of terms: none is indexed without one, so
    /// 0 is none.
    lengths: DocMap,
    total_terms: u64,
    /// The words in order, for `fuzzy` and `prefix`: sorted by the first
    /// `match` that asks either, kept up by the writes from then on, as a
    /// derived index is ([`crate::fuzzy`]). An index no `match` reads
    /// loosely never makes it.
    words: Lazy<Dictionary>,
    /// The longest document, below what a word adds to which its variants are
    /// scaled (`Reach`): looked for by the first `match` that scales by it,
    /// kept up by the writes from then on, and let go of with the last
    /// document as long, for the next such `match` to look again. Only ever
    /// raised, it left a row of 5 000 words, written and deleted, dividing
    /// every variant's score by ten and more until the index was built again.
    longest: Lazy<Longest>,
}

/// The most terms a document holds, and how many documents hold as many.
#[cfg(feature = "text")]
#[derive(Default)]
struct Longest {
    terms: u32,
    docs: u64,
}

#[cfg(feature = "text")]
impl Longest {
    fn of(lengths: &DocMap) -> Longest {
        let mut it = Longest::default();
        lengths.each(&mut |n| it.add(n));
        it
    }

    /// One document of `n` terms more.
    fn add(&mut self, n: u32) {
        match n.cmp(&self.terms) {
            Ordering::Greater => *self = Longest { terms: n, docs: 1 },
            Ordering::Equal => self.docs += 1,
            Ordering::Less => {}
        }
    }
}

#[cfg(feature = "text")]
impl TextIndex {
    pub fn new(spec: TextIndexSpec) -> TextIndex {
        TextIndex {
            spec,
            postings: Terms::default(),
            lengths: DocMap::default(),
            total_terms: 0,
            words: Lazy::new(),
            longest: Lazy::new(),
        }
    }

    /// The words in order, sorted the first time they are asked for.
    fn dictionary(&self) -> &Dictionary {
        self.words
            .get_or_init(|| Dictionary::of_bytes(self.postings.words()))
    }

    pub fn len(&self) -> usize {
        self.lengths.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lengths.len() == 0
    }

    /// The terms it keeps: its words, and their prefixes (`^`) and, under
    /// `accents`, their forms as written (`~`) where it keeps them.
    pub fn terms(&self) -> usize {
        self.postings.len()
    }

    pub fn postings_count(&self) -> usize {
        self.postings.postings()
    }

    /// Postings, the term dictionary and the length table, as they sit in
    /// memory -- each list's arrays with what an allocator takes past
    /// them -- and the sorted words once a `match` has asked for them. Not
    /// RSS, the same caveat as `Database::memory_bytes`, but within a tenth
    /// of what musl's allocator holds for them (`make text-memory`), where
    /// the count of a map, its table and its allocations left out, was a
    /// third of it for a tenant's notes and four fifths for FiQA.
    pub fn memory_bytes(&self) -> usize {
        self.postings.bytes() + self.lengths.bytes() + self.words.get().map_or(0, Dictionary::bytes)
    }

    /// The lengths, for a test to read their layout.
    #[cfg(test)]
    pub(crate) fn lengths(&self) -> &DocMap {
        &self.lengths
    }

    /// The lengths' empty run cut where due (`DocMap::cut_before`), where
    /// no write that may yet be put back is in the index.
    #[inline]
    pub(crate) fn cut_before(&mut self, next_id: DocId) {
        self.lengths.cut_before(next_id);
    }

    /// Each of the document's terms goes straight into its list, a word at
    /// a time. Counted first in a map of the document's own, with a `String`
    /// for each term, SciFact's 5 183 documents took 160 ms to index against
    /// 85, and 20 000 short texts 21.9 ms in the browser module against 8.0.
    pub fn insert(&mut self, doc: DocId, text: &str) {
        let spec = self.spec;
        let mut n = 0u32;
        for_each_indexed_term(text, &spec, |t| {
            // A word as written (`accents`) is the word again: its fold is
            // counted, so a document is as long as it is without them.
            n += u32::from(!t.starts_with(WRITTEN));
            if self.postings.bump(t, doc) {
                if let Some(words) = self.words.get_mut() {
                    words.add(t);
                }
            }
            // Part way: a term in, the rest and the length not.
            #[cfg(test)]
            crate::engine::unwinding::panic_at("+text-term");
        });
        if n == 0 {
            return;
        }
        // Left out as a word is, where a Durable Object's memory has no room
        // for the map of ids far apart to double in.
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        if !self.lengths.room_apart(1) {
            self.postings.miss();
            return;
        }
        let old = self.lengths.insert(doc, n);
        if let Some(longest) = self.longest.get_mut() {
            longest.add(n);
        }
        if let Some(old) = old {
            self.total_terms -= old as u64;
            self.shorter(old);
        }
        self.total_terms += n as u64;
    }

    /// A document of `n` terms has gone, or holds another number now.
    fn shorter(&mut self, n: u32) {
        if let Some(l) = self.longest.get_mut().filter(|l| l.terms == n) {
            l.docs -= 1;
            if l.docs == 0 {
                self.longest = Lazy::new();
            }
        }
    }

    /// Removes a document. `text` must be what was indexed -- every caller
    /// reads the stored document first, so the terms are the right ones.
    ///
    /// A list the document leaves empty goes as the document leaves it:
    /// `retain` over the dictionary afterwards walked every term, 0.38 ms a
    /// delete -- or an update of any field -- at 200 000 documents.
    pub fn remove(&mut self, doc: DocId, text: &str) {
        let spec = self.spec;
        for_each_indexed_term(text, &spec, |t| {
            if self.postings.drop_doc(t, doc) {
                if let Some(words) = self.words.get_mut() {
                    words.remove(t);
                }
            }
            #[cfg(test)]
            crate::engine::unwinding::panic_at("-text-term");
        });
        if let Some(n) = self.lengths.remove(doc) {
            self.total_terms -= n as u64;
            self.shorter(n);
        }
    }

    /// Whether a write since this was asked last left a word of its document
    /// out, or in, for want of memory ([`terms`]).
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub(crate) fn missed(&mut self) -> bool {
        self.postings.missed()
    }

    /// Each term's documents and counts, the length of each of `ids` it
    /// holds, how many it holds and their terms: the same for two indexes
    /// holding the same rows, however each was grown. The sorted words,
    /// where made, are held to the terms' own.
    #[cfg(test)]
    pub(crate) fn dump(&self, ids: impl Iterator<Item = DocId>) -> String {
        if let Some(d) = self.words.get() {
            let mut words = self.postings.words();
            words.sort_unstable();
            assert_eq!(d.sound(), words, "the sorted words are the terms' own");
        }
        let lengths: Vec<_> = ids
            .map(|id| (id, self.lengths.get(id)))
            .filter(|(_, n)| *n != 0)
            .collect();
        format!(
            "{:?} lengths {lengths:?} of {} total {}",
            self.postings.dump(),
            self.lengths.len(),
            self.total_terms
        )
    }

    /// Lets go of the sorted words, which the next `match` that reads
    /// loosely sorts again: what a panic in the middle of a write may have
    /// left them as ([`crate::fuzzy::Dictionary`]) no one can tell, and a
    /// write keeping them up or a walk reading them could panic again. A
    /// build that aborts on a panic has nothing to put back.
    #[cfg(panic = "unwind")]
    pub(crate) fn forget_words(&mut self) {
        self.words = Lazy::new();
        self.longest = Lazy::new();
    }

    /// Gives back the growth slack of every postings list, of the table
    /// and of the arrays the terms are in.
    ///
    /// `Vec` grows by doubling, so a list built one document at a time sits
    /// at ~1.5x the bytes it needs -- 3.8 MB of the 13.0 MB SciFact index.
    /// That slack is the price of cheap appends and it is worth paying while
    /// documents are still arriving; it is not worth paying afterwards.
    /// Called where the index is known to be complete: its build from the
    /// documents, and `create index`.
    pub fn shrink_to_fit(&mut self) {
        self.postings.shrink_to_fit();
        self.lengths.shrink_to_fit();
    }

    pub fn clear(&mut self) {
        self.postings = Terms::default();
        self.lengths.clear();
        self.total_terms = 0;
        self.words = Lazy::new();
        self.longest = Lazy::new();
    }

    fn avgdl(&self) -> f32 {
        if self.lengths.len() == 0 {
            return 1.0;
        }
        (self.total_terms as f32 / self.lengths.len() as f32).max(1.0)
    }

    /// How many documents BM25 counts and their mean length: the index's,
    /// or those of `within` (ascending), each length summed as the index
    /// sums its own, so a set scores as an index holding it alone would --
    /// which holds no document without a word: a scoped token's rows whose
    /// field is null were counted among its own, and every score of theirs
    /// went up with their number.
    fn counted(&self, within: Option<&[DocId]>) -> (usize, f32) {
        let Some(w) = within else {
            return (self.lengths.len(), self.avgdl());
        };
        let (mut n, mut total) = (0usize, 0u64);
        for &d in w {
            let length = self.lengths.get(d);
            n += usize::from(length > 0);
            total += length as u64;
        }
        let mean = match n {
            0 => 1.0,
            n => (total as f32 / n as f32).max(1.0),
        };
        (n, mean)
    }

    /// Every document `query` scores above zero, ascending: the rows a
    /// `match` beside `order`, `count` or an aggregate selects, a filter
    /// there rather than a ranking, and the rows `facet` counts beside
    /// either. Its terms are the cursors a ranking walks, weighed as
    /// [`Self::search_within`] and [`Self::search_loose`] weigh them --
    /// BM25's statistics over `within`, a scoped token's rows, where it is
    /// given -- and a document is in the set where a term weighing more
    /// than nothing holds it: a ranking keeps a document whose score is
    /// above zero, and its score is the sum of its terms' contributions,
    /// each its weight times a factor above zero. So the set is the
    /// ranking's to the document, a term so common its idf rounds to 0 in
    /// `f32` -- every one of 2^23 documents or more holding it -- adding
    /// none, as it adds none to a ranking.
    ///
    /// Its memory is bounded by the documents the index holds, never by
    /// the lists' sum (`ids_of`): never more than twice their count in
    /// ids -- where copying every list first held a query of 200 words,
    /// each in half of a million documents, as 100 million ids: 800 MB.
    ///
    /// Charged, where a budget holds it, the documents its terms' lists
    /// hold, its variants' among them, before any is walked: the set is
    /// made of every one; and `work` is told what reading the query takes
    /// ([`Self::reading`]).
    #[cfg_attr(not(feature = "statements"), allow(unused_variables))]
    pub fn scored(
        &self,
        query: &str,
        loose: Loose,
        within: Option<&[DocId]>,
        charge: Charge,
        work: Work,
    ) -> Result<Vec<DocId>> {
        let within = within.filter(|_| cfg!(not(target_arch = "wasm32")));
        #[cfg(feature = "statements")]
        let mut asked = charge::Asked::among(work, within);
        let test = |docs: &[DocId]| {
            let mine = |d| within.is_some_and(|w| w.binary_search(&d).is_ok());
            #[cfg(feature = "statements")]
            let read = asked.any(docs, mine);
            #[cfg(not(feature = "statements"))]
            let read = docs.iter().any(|&d| mine(d));
            read
        };
        let reads = those_of(within, &test);
        #[cfg(feature = "statements")]
        self.reading(query, work)?;
        let read = match loose.is_plain() {
            true => None,
            false => Some(self.loose_read(query, loose, reads)?),
        };
        #[cfg(feature = "statements")]
        self.walked(read.as_ref(), loose, work)?;
        let most = self.lengths.len();
        if most == 0 {
            return Ok(Vec::new());
        }
        let qtf = self.query_terms(query, reads);
        #[cfg(feature = "statements")]
        asked.told()?;
        let (n, avgdl) = self.counted(within);
        // A plain query's cursors are its terms' alone, as `search_within`
        // makes them; `loose_cursors` makes those first.
        let reach = match &read {
            None => Vec::new(),
            Some(read) => self.reach(read, loose, &qtf)?,
        };
        let mut meter = Meter::new(charge);
        self.reached(&qtf, &reach, within, &mut meter)?;
        meter.rest()?;
        let unions = unions(&reach);
        #[allow(unused_mut)]
        let mut cursors = self.loose_cursors(&qtf, &reach, &unions, n, avgdl, within);
        // Many lists a budget holds are put together from the rarest: as
        // few sorts as they take, and as many in every process, where the
        // query's map hands its words over in an order of its own.
        #[cfg(feature = "statements")]
        if !meter.is_free() && cursors.len() >= charge::WIDE {
            cursors = by_ceiling(&cursors);
            cursors.reverse();
        }
        let mut sorts = Sorts::new(charge);
        let ids = ids_of(&cursors, most, &mut sorts);
        sorts.told()?;
        Ok(ids)
    }

    /// Top `k` documents for `query`, best first.
    ///
    /// `accept` is the filter membership test; it is applied while the
    /// postings are merged, so a `where` clause never costs a second pass.
    pub fn search<F>(&self, query: &str, k: usize, accept: F) -> Vec<(DocId, f32)>
    where
        F: Fn(DocId) -> bool,
    {
        self.search_within(query, k, accept, None)
    }

    /// [`Self::search`], BM25's statistics taken over `within` (ascending)
    /// when it is given: its documents counted, their mean length, and each
    /// term's documents among them. A scoped token's `match` is scored so
    /// ([`crate::query::Match::within`]): over the collection a score said
    /// how many rows the token could not read held a term. A term none of
    /// them holds is passed over, its list unwalked; and a word typed with
    /// accents reads as `within` decides ([`Self::holds`]).
    pub fn search_within<F>(
        &self,
        query: &str,
        k: usize,
        accept: F,
        within: Option<&[DocId]>,
    ) -> Vec<(DocId, f32)>
    where
        F: Fn(DocId) -> bool,
    {
        // Charged nothing, it is refused nothing.
        self.search_charged(query, k, accept, within, FREE)
            .unwrap_or_default()
    }

    /// [`Self::search_within`], charged the documents it reads off its
    /// terms' lists as it reads them ([`charge::Read`]). The rows it hands over
    /// say nothing of them -- `the`, in every row of a million, took 20 ms
    /// for its 10 -- nor do the lists' lengths: beside a rarer word the
    /// walk is that word's, `the` looked up in once a document of it, and
    /// the same million rows took 0.4 ms.
    pub fn search_charged<F>(
        &self,
        query: &str,
        k: usize,
        accept: F,
        within: Option<&[DocId]>,
        charge: Charge,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        if k == 0 || self.lengths.len() == 0 {
            return Ok(Vec::new());
        }
        // The browser holds no scoped token to ask for it: left in, the
        // counting was 151 bytes brotli of its module.
        let within = within.filter(|_| cfg!(not(target_arch = "wasm32")));
        let test = |docs: &[DocId]| {
            within.is_some_and(|w| docs.iter().any(|d| w.binary_search(d).is_ok()))
        };
        let reads = those_of(within, &test);
        let qtf = self.query_terms(query, reads);
        let (n, avgdl) = self.counted(within);
        let mut cursors: Vec<Cursor> = Vec::with_capacity(qtf.len());
        let mut meter = Meter::new(charge);
        for (term, count) in &qtf {
            if let Some(list) = self.postings.get(term) {
                meter.list(list.len(), within)?;
                cursors.extend(self.cursor(list, *count as f32, n, within));
            }
        }
        self.walk(cursors, k, accept, avgdl, meter)
    }

    /// The terms of `query` as the index reads them ([`Self::read_words`]),
    /// each with how often the query holds it. Repeated query terms fold
    /// into a weight: scoring the same postings list twice would give the
    /// same answer for twice the walk. One pass over the query, its
    /// prefixes among its terms.
    fn query_terms(&self, query: &str, reads: Reads) -> Map<String, u32> {
        let mut qtf: Map<String, u32> = Map::default();
        self.read_words(query, reads, &mut |t, _| match qtf.get_mut(t) {
            Some(c) => *c += 1,
            None => {
                qtf.insert(t.to_string(), 1);
            }
        });
        qtf
    }

    /// Each term of `query` as the index reads it, with its word's fold:
    /// the index's terms -- a word's fold, its prefixes -- but, under
    /// `@text(accents)`, a word written with accents as written where a row
    /// the statement reads holds it so ([`Self::holds`]). A word typed
    /// without them finds every spelling of it, and one typed with them
    /// finds what was written as it was typed, as the index found it before
    /// accents folded -- on Vietnamese, whose tones tell its syllables
    /// apart, the fold took nDCG@10 0.6471 -> 0.6006 -- unless no row the
    /// statement reads was: typed with an accent no such row writes it
    /// with, it finds every spelling.
    ///
    /// Ranking, `facet`, `highlight()` and `fuzzy` all read a query here,
    /// so a statement reads a word one way wherever it reads it.
    fn read_words(&self, query: &str, reads: Reads, f: &mut dyn FnMut(&str, &str)) {
        if !self.spec.accents {
            indexed_terms(query, &self.spec, &mut |t, _, _| f(t, t));
            return;
        }
        // A word's fold comes first, its form as written after it where it
        // has one, then the fold's prefixes.
        let mut fold = String::new();
        indexed_terms(query, &self.spec, &mut |t, _, _| {
            if t.starts_with('^') {
                f(t, t);
                return;
            }
            if t.starts_with(WRITTEN) {
                match self.holds(t, reads) {
                    true => f(t, &fold),
                    false => f(&fold, &fold),
                }
                fold.clear();
                return;
            }
            if !fold.is_empty() {
                f(&fold, &fold);
            }
            fold.clear();
            fold.push_str(t);
        });
        if !fold.is_empty() {
            f(&fold, &fold);
        }
    }

    /// Whether a row `reads` passes -- any row, without it -- holds the
    /// term `t`: what decides whether a word typed with accents reads its
    /// spelling or its fold. Asked of the rows a statement reads alone: a
    /// scoped token's `match` that read a spelling because a row it cannot
    /// read held it told it so -- its own `sutlac tarifi` found by
    /// `sütlaç` once bob wrote a row of `sütlaç`, and found no more once
    /// he did.
    fn holds(&self, t: &str, reads: Reads) -> bool {
        self.postings
            .get(t)
            .is_some_and(|l| reads.is_none_or(|r| r(l.docs)))
    }

    /// The terms `query` reads (`query_terms`), what `highlight()` marks.
    pub fn read_terms(&self, query: &str, reads: Reads) -> Map<String, u32> {
        self.query_terms(query, reads)
    }

    /// A walk through `list` weighted `times` its idf, or none where
    /// `within` holds none of its documents and the term is passed over,
    /// its list unwalked.
    fn cursor<'a>(
        &self,
        list: Postings<'a>,
        times: f32,
        n: usize,
        within: Option<&[DocId]>,
    ) -> Option<Cursor<'a>> {
        let df = match within {
            None => list.len(),
            Some(w) => held_by(list.docs, w),
        };
        if df == 0 {
            return None;
        }
        let (k1, b) = (self.spec.k1(), self.spec.b());
        let weight = times * idf(n, df);
        // The most this term can ever add to a document: its largest `tf`,
        // against the most generous length normalisation there is (`dl` ->
        // 0). An over-estimate is what makes it safe, but for its rounding
        // ([`ROUNDED`]).
        let tf = list.max_tf as f32;
        Some(Cursor {
            at: 0,
            list,
            weight,
            ceiling: weight * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b)),
        })
    }

    /// [`Self::search_within`] with the query's words read loosely
    /// ([`Loose`]): each word's variants of one distance -- the words
    /// `fuzzy` finds within its edits, the words `prefix` finds the last
    /// word begins -- ranked as one more term, a list of the documents any
    /// of them holds, each document's counts summed ([`union`]). A
    /// document holding three spellings of a word scores as one holding
    /// the word three times, BM25's saturation and all, not three words
    /// over; and the term's idf is the union's, so a rare misspelling the
    /// corpus holds twice ranks no higher than the word it misspells.
    ///
    /// **A word's own term outranks its variants.** Their weights are
    /// scaled, where they would reach it, below the least the word itself
    /// adds to a document -- one occurrence in the longest document there
    /// is -- so of two documents, one holding a word of the query as typed
    /// and one only a variant of it, the first scores more from that word:
    /// a one-word query ranks every document holding it above every
    /// document holding only what is near it. A word no document holds
    /// as typed -- the typo, the half-typed word -- ranks by its variants
    /// alone: a completion of a prefix and a word one edit away at the
    /// whole weight, two edits away at a quarter (`NEAR_WEIGHT`).
    ///
    /// The variants are cursors as any term's, their ceilings their own,
    /// so MaxScore is as safe over them as over a plain query, which
    /// `pruning_never_changes_a_loose_answer` holds it to.
    ///
    /// Charged as a plain query is ([`Self::search_charged`]), and the
    /// lists it merges before it merges them.
    pub fn search_loose<F>(
        &self,
        query: &str,
        k: usize,
        accept: F,
        within: Option<&[DocId]>,
        loose: Loose,
        charge: Charge,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        if loose.is_plain() {
            return self.search_charged(query, k, accept, within, charge);
        }
        let within = within.filter(|_| cfg!(not(target_arch = "wasm32")));
        let test = |docs: &[DocId]| {
            within.is_some_and(|w| docs.iter().any(|d| w.binary_search(d).is_ok()))
        };
        let reads = those_of(within, &test);
        let read = self.loose_read(query, loose, reads)?;
        if k == 0 || self.lengths.len() == 0 {
            return Ok(Vec::new());
        }
        let qtf = self.query_terms(query, reads);
        let reach = self.reach(&read, loose, &qtf)?;
        let mut meter = Meter::new(charge);
        self.reached(&qtf, &reach, within, &mut meter)?;
        let (n, avgdl) = self.counted(within);
        let unions = unions(&reach);
        let cursors = self.loose_cursors(&qtf, &reach, &unions, n, avgdl, within);
        self.walk(cursors, k, accept, avgdl, meter)
    }

    /// What reading `query` takes before a list of its words is walked, told
    /// before it is read where a budget holds it: its text, each word looked
    /// up.
    #[cfg(feature = "statements")]
    pub fn reading(&self, query: &str, work: Work) -> Result<()> {
        let Some(work) = work else {
            return Ok(());
        };
        // A word no list holds is 115 to 200 ns, its prefixes and its
        // spelling each a word more: a row for four bytes.
        let spec = &self.spec;
        let terms = 1 + usize::from(spec.accents) + spec.prefixes().map_or(0, |p| p.count());
        work.work((query.len() / 4).saturating_mul(terms))
    }

    /// The walks of the dictionary `fuzzy` makes for the words `read`, told
    /// before one is made. A walk is told by the words the index holds,
    /// whatever it reaches: 8 of the fourth root of their number for one
    /// edit and 4 of the square root for two came within 1.6 times of what
    /// 1 000 to 1 000 000 words took, random ones, English's and numbers.
    #[cfg(feature = "statements")]
    fn walked(&self, read: Option<&LooseRead>, loose: Loose, work: Work) -> Result<()> {
        let (Some(read), Some(work)) = (read, work) else {
            return Ok(());
        };
        let mut walks = [0; 3];
        for (w, ..) in &read.words {
            walks[typos(w.chars().count()).min(loose.fuzzy) as usize] += 1;
        }
        let root = self.postings.len().isqrt();
        // The dearer first, as the first of a budget's are not charged.
        work.walks(walks[2], 4 * root)?;
        work.walks(walks[1], 8 * root.isqrt())
    }

    /// Whether a budget that holds `query` is told more of it than its text
    /// and the documents its lists hold: [`Self::told`]'s.
    #[cfg(feature = "statements")]
    pub fn is_told(&self, query: &str, loose: Loose, within: Option<&[DocId]>) -> bool {
        // A word is asked of a scoped token's rows where it holds accents.
        !loose.is_plain() || (self.spec.accents && within.is_some() && !query.is_ascii())
    }

    /// [`Self::search_loose`] where a budget holds a query it is told more
    /// of than its lists ([`Self::is_told`]): what reading it takes, the
    /// dictionary's walks and the rows asked how a word is spelled. Apart,
    /// so that every other `match` runs the machine code it ran.
    #[cfg(feature = "statements")]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    pub fn told<F>(
        &self,
        query: &str,
        k: usize,
        accept: F,
        within: Option<&[DocId]>,
        loose: Loose,
        charge: Charge,
        work: Work,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        self.reading(query, work)?;
        let mut asked = charge::Asked::among(work, within);
        let mine = |d| within.is_some_and(|w| w.binary_search(&d).is_ok());
        let test = |docs: &[DocId]| asked.any(docs, mine);
        let reads = those_of(within, &test);
        let read = match loose.is_plain() {
            true => None,
            false => Some(self.loose_read(query, loose, reads)?),
        };
        self.walked(read.as_ref(), loose, work)?;
        if k == 0 || self.lengths.len() == 0 {
            return Ok(Vec::new());
        }
        let qtf = self.query_terms(query, reads);
        asked.told()?;
        let mut meter = Meter::new(charge);
        let (n, avgdl) = self.counted(within);
        let Some(read) = &read else {
            // Each word looked up once, as `search_charged` does.
            let mut cursors: Vec<Cursor> = Vec::new();
            for (term, count) in &qtf {
                if let Some(list) = self.postings.get(term) {
                    meter.list(list.len(), within)?;
                    cursors.extend(self.cursor(list, *count as f32, n, within));
                }
            }
            return self.budgeted(cursors, k, accept, avgdl, meter);
        };
        let reach = self.reach(read, loose, &qtf)?;
        self.reached(&qtf, &reach, within, &mut meter)?;
        let unions = unions(&reach);
        let cursors = self.loose_cursors(&qtf, &reach, &unions, n, avgdl, within);
        self.budgeted(cursors, k, accept, avgdl, meter)
    }

    /// The words of `query` a loose reading reads: each word's fold, what
    /// it reads and how often -- its variants are its fold's, scaled below
    /// what it reads -- and the last of them, which `prefix` reads as
    /// begun. A word the walk would read past [`MAX_LOOSE_CHARS`] refuses
    /// the query here, before a word is walked and whatever the index
    /// holds, an empty one too: what a query is refused for is its own.
    fn loose_read(&self, query: &str, loose: Loose, reads: Reads) -> Result<LooseRead> {
        // A prefix of an index of them is no word.
        let mut words: Vec<(String, String, u32)> = Vec::new();
        // Where each stands in `words`, once those are too many to look
        // through at each word the query holds. A Durable Object's module
        // keeps it too: 50 000 words, which a call's budget lets a caller
        // send, were 2.5 s of it.
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        let mut at = crate::maps::Places::default();
        // There what the words take is asked of the memory as they come, and
        // a refusal kept past the rest of them.
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        let mut told = Ok(());
        let mut last = 0;
        self.read_words(query, reads, &mut |t, fold| {
            if t.starts_with('^') {
                return;
            }
            #[cfg(all(target_arch = "wasm32", feature = "statements"))]
            if told.is_err() {
                return;
            }
            #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
            let found = words.iter().position(|w| w.1 == t);
            #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
            let found = at.find(&words, t, |w| &w.1);
            last = match found {
                Some(i) => {
                    words[i].2 += 1;
                    i
                }
                None => {
                    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
                    {
                        told = crate::engine::one_more(&mut words).and_then(|()| at.room());
                        if told.is_err() {
                            return;
                        }
                    }
                    words.push((fold.to_string(), t.to_string(), 1));
                    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
                    at.add(&words, |w| &w.1);
                    words.len() - 1
                }
            };
        });
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        told?;
        for (i, (w, ..)) in words.iter().enumerate() {
            // Past 255 characters a word takes two edits, so `fuzzy` walks
            // it, and `prefix` the last; its bytes are no fewer.
            let walked = loose.fuzzy > 0 || (loose.prefix && i == last);
            if walked && w.len() > MAX_LOOSE_CHARS {
                let n = w.chars().count();
                if n > MAX_LOOSE_CHARS {
                    let how = if loose.fuzzy > 0 { "fuzzy" } else { "prefix" };
                    return Err(Error::Query(format!(
                        "`match ... {how}` reads a word of {n} characters, and a \
                         word read loosely holds {MAX_LOOSE_CHARS} at most: refused rather than cut"
                    )));
                }
            }
        }
        Ok(LooseRead { words, last })
    }

    /// What each word [`Self::loose_read`] read reaches, the words the
    /// query holds as terms of its own left out; a word whose variants
    /// pass [`MAX_EXPANSIONS`] refuses the query.
    fn reach<'a>(
        &'a self,
        read: &LooseRead,
        loose: Loose,
        qtf: &Map<String, u32>,
    ) -> Result<Vec<Reach<'a>>> {
        let LooseRead { words, last } = read;
        let last = *last;
        let mut out = Vec::new();
        let mut near: Vec<(&str, u8)> = Vec::new();
        for (i, (w, read, count)) in words.iter().enumerate() {
            let k = typos(w.chars().count()).min(loose.fuzzy);
            let prefix = loose.prefix && i == last;
            if k == 0 && !prefix {
                continue;
            }
            near.clear();
            if !self
                .dictionary()
                .near(w, k, prefix, MAX_EXPANSIONS, &mut near)
            {
                let how = if prefix { "prefix" } else { "fuzzy" };
                return Err(Error::Query(format!(
                    "`match ... {how}` reads `{w}` as more than {MAX_EXPANSIONS} words of the \
                     index, and a word reaches {MAX_EXPANSIONS} at most: refused rather than cut"
                )));
            }
            let own = self.postings.get(read);
            let mut found = Vec::new();
            for &(t, d) in &near {
                // A word read as written has its fold, its other
                // spellings, among its variants, as near as a word it
                // begins.
                if (t == w && read == w) || qtf.contains_key(t) {
                    continue;
                }
                // Scaled beside a word the index holds (`loose_cursors`), a
                // variant's score is made of its greatest count: the one
                // there is, never the bound a plain `match` prunes by.
                if let Some(list) = self.postings.held(t, own.is_some()) {
                    found.push((t, d, list));
                }
            }
            out.push(Reach {
                count: *count,
                own,
                found,
            });
        }
        Ok(out)
    }

    /// The lists of `qtf`'s terms and of `reach`'s variants told to
    /// `meter`, the variants of one distance charged where they are merged
    /// (`unions`), before one is.
    fn reached(
        &self,
        qtf: &Map<String, u32>,
        reach: &[Reach],
        within: Option<&[DocId]>,
        meter: &mut Meter,
    ) -> Result<()> {
        if meter.is_free() {
            return Ok(());
        }
        for list in qtf.keys().filter_map(|t| self.postings.get(t)) {
            meter.list(list.len(), within)?;
        }
        for r in reach {
            let mut at = [0; NEAR_WEIGHT.len()];
            r.found.iter().for_each(|f| at[f.1 as usize] += 1);
            for f in &r.found {
                match at[f.1 as usize] {
                    1 => meter.list(f.2.len(), within)?,
                    _ => meter.merged(f.2.len())?,
                }
            }
        }
        Ok(())
    }

    /// The query's own terms' cursors, then each word's variants', a
    /// distance a cursor, scaled below the word's own (`search_loose`).
    #[allow(clippy::too_many_arguments)]
    fn loose_cursors<'a>(
        &'a self,
        qtf: &Map<String, u32>,
        reach: &[Reach<'a>],
        unions: &'a [List],
        n: usize,
        avgdl: f32,
        within: Option<&[DocId]>,
    ) -> Vec<Cursor<'a>> {
        let mut cursors: Vec<Cursor> = Vec::with_capacity(qtf.len() + 3 * reach.len());
        for (term, count) in qtf {
            if let Some(list) = self.postings.get(term) {
                cursors.extend(self.cursor(list, *count as f32, n, within));
            }
        }
        let (k1, b) = (self.spec.k1(), self.spec.b());
        let mut next = unions.iter().map(List::view);
        let mut longest = 0;
        for r in reach {
            let mark = cursors.len();
            let own = r
                .own
                .and_then(|l| self.cursor(l, r.count as f32, n, within));
            for (d, scale) in NEAR_WEIGHT.iter().enumerate() {
                let lists = r.of(d as u8);
                let list = match lists.len() {
                    0 => continue,
                    1 => lists[0],
                    _ => match next.next() {
                        Some(u) => u,
                        None => continue,
                    },
                };
                // Among the rows counted alone, where not every one is.
                #[cfg(not(target_arch = "wasm32"))]
                let list = match (within, &own) {
                    (Some(w), Some(_)) => Postings {
                        max_tf: most_in(list, w),
                        ..list
                    },
                    _ => list,
                };
                cursors.extend(self.cursor(list, r.count as f32 * scale, n, within));
            }
            let Some(own) = own else {
                continue;
            };
            // The least the word's own term adds to a document holding it:
            // once, in the longest document there is. A hundredth below it
            // survives the scores' rounding to `f32`.
            if longest == 0 {
                longest = self.longest(within).max(1);
            }
            let longest = longest as f32;
            let floor =
                0.99 * own.weight * (k1 + 1.0) / (1.0 + k1 * (1.0 - b + b * longest / avgdl));
            let most: f32 = cursors[mark..].iter().map(|c| c.ceiling).sum();
            if most > floor {
                for c in &mut cursors[mark..] {
                    c.weight *= floor / most;
                    c.ceiling *= floor / most;
                }
            }
        }
        cursors
    }

    /// The most terms a document holds, of the index's or of `within`.
    fn longest(&self, within: Option<&[DocId]>) -> u32 {
        match within {
            // The browser module counts over the collection, as `counted`.
            Some(w) if cfg!(not(target_arch = "wasm32")) => {
                w.iter().map(|&d| self.lengths.get(d)).max().unwrap_or(0)
            }
            _ => {
                let look = || Longest::of(&self.lengths);
                self.longest.get_or_init(look).terms
            }
        }
    }

    /// The words `query` reaches read loosely besides its own terms: what
    /// `highlight()` marks beside them, its words read as `reads` decides,
    /// `work` told the dictionary's walks.
    #[cfg_attr(not(feature = "statements"), allow(unused_variables))]
    pub fn loose_words(
        &self,
        query: &str,
        loose: Loose,
        reads: Reads,
        work: Work,
    ) -> Result<Vec<&str>> {
        if loose.is_plain() {
            return Ok(Vec::new());
        }
        let read = self.loose_read(query, loose, reads)?;
        #[cfg(feature = "statements")]
        self.walked(Some(&read), loose, work)?;
        let qtf = self.query_terms(query, reads);
        let reach = self.reach(&read, loose, &qtf)?;
        let mut out = Vec::new();
        for r in &reach {
            for f in &r.found {
                out.push(f.0);
            }
        }
        Ok(out)
    }

    /// The ranking `cursors` make, charged to `meter` where a budget holds
    /// it: by a walk of its own there ([`Self::budgeted`]), so that one no
    /// budget holds counts nothing and takes no instruction more.
    #[inline(always)]
    fn walk<F>(
        &self,
        cursors: Vec<Cursor>,
        k: usize,
        accept: F,
        avgdl: f32,
        meter: Meter,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        #[cfg(feature = "statements")]
        if !meter.is_free() {
            return self.budgeted(cursors, k, accept, avgdl, meter);
        }
        #[cfg(not(feature = "statements"))]
        let _ = meter;
        let Ok(hits) = self.ranked(cursors, k, accept, avgdl, ());
        Ok(hits)
    }

    /// The walk a budget holds, of [`charge::WIDE`] lists or more
    /// ([`charge::Wide`]) or of fewer.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn budgeted<F>(
        &self,
        cursors: Vec<Cursor>,
        k: usize,
        accept: F,
        avgdl: f32,
        meter: Meter,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        match cursors.len() < charge::WIDE {
            true => self.held(cursors, k, accept, avgdl, meter),
            false => self.wide(cursors, k, accept, avgdl, meter),
        }
    }

    /// The walk a budget holds ([`charge::Read`]): one copy, called, that
    /// neither caller's own walk makes room for.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn held<F>(
        &self,
        cursors: Vec<Cursor>,
        k: usize,
        accept: F,
        avgdl: f32,
        meter: Meter,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        self.ranked(cursors, k, accept, avgdl, charge::Read::new(meter))
    }

    /// [`Self::held`] over many lists.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn wide<F>(
        &self,
        cursors: Vec<Cursor>,
        k: usize,
        accept: F,
        avgdl: f32,
        meter: Meter,
    ) -> Result<Vec<(DocId, f32)>>
    where
        F: Fn(DocId) -> bool,
    {
        self.ranked(cursors, k, accept, avgdl, charge::Wide::new(meter))
    }

    /// The first `k` documents `cursors` reach, best first. Natively in
    /// line with each caller, as the walk was before a loose `match` shared
    /// it: called, FiQA's `match` took 0.261 -> 0.269 ms p50; in line, 0.257.
    /// The browser module's `match` moved by noise alone either way, so it
    /// keeps one copy.
    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    fn ranked<F, T: Tally>(
        &self,
        cursors: Vec<Cursor>,
        k: usize,
        accept: F,
        avgdl: f32,
        mut tally: T,
    ) -> std::result::Result<Vec<(DocId, f32)>, T::Refusal>
    where
        F: Fn(DocId) -> bool,
    {
        if cursors.is_empty() {
            return Ok(Vec::new());
        }
        let (k1, b) = (self.spec.k1(), self.spec.b());

        // MaxScore (Turtle & Flood). Sorted by ceiling, `reach[i]` is the most
        // the first `i` terms can contribute together. Once the heap is full,
        // any term set whose reach falls short of the worst kept score can no
        // longer *start* a candidate: a document holding only those terms
        // cannot get in. Those terms stay scorable, they just stop driving the
        // frontier -- which is the whole saving, because the terms with the
        // lowest ceilings are the common ones with the longest postings.
        //
        // Worth doing because the exhaustive walk is not selective at all: on
        // BEIR FiQA the average query reaches 86% of the corpus, 50 000 of
        // 57 638 documents, almost all of it through terms that carry no
        // information. Measured, same answers throughout: SciFact 179 -> 47
        // us, FiQA 1918 -> 311 us, Turkish WebFAQ 401 -> 82 us. The rows it
        // returns are exactly the exhaustive ones, which is what
        // `pruning_never_changes_the_answer` holds it to.
        let mut cursors = by_ceiling(&cursors);
        let mut reach: Vec<f32> = Vec::with_capacity(cursors.len() + 1);
        reach.push(0.0);
        // In `f64`: added up in `f32` ten thousand terms' came out more than a
        // term too low.
        let mut most = 0.0f64;
        for c in &cursors {
            most += c.ceiling as f64 * ROUNDED;
            reach.push(most as f32);
        }

        let mut heap: BinaryHeap<ByScore> = BinaryHeap::with_capacity(k + 1);
        // Nothing is pruned until the heap is full; `-inf` says so without a
        // second flag to keep in step.
        let mut worst_kept = f32::NEG_INFINITY;
        let mut pivot = 0usize;
        loop {
            // Strictly less, never "less or equal": a document that ties the
            // worst kept score still has to be compared against it, or the
            // tie-break on document id would depend on the pruning.
            while pivot < cursors.len() && reach[pivot + 1] < worst_kept {
                tally.passed(&cursors, pivot);
                pivot += 1;
            }
            if pivot == cursors.len() {
                break; // nothing left that could beat what is already held
            }

            // The lists are ascending, so the frontier is the smallest head
            // among the terms that can still start a candidate. With a
            // handful of them a linear scan beats a heap over the cursors:
            // fewer branches, no allocation.
            let mut doc = DocId::MAX;
            for c in &cursors[pivot..] {
                if let Some(d) = c.list.docs.get(c.at) {
                    if *d < doc {
                        doc = *d;
                    }
                }
            }
            if doc >= tally.until() {
                if doc == DocId::MAX {
                    break;
                }
                tally.turn(&cursors, pivot)?;
                continue;
            }
            tally.seen(cursors.len() - pivot);
            let dl = self.lengths.get(doc).max(1) as f32;
            let denom_len = k1 * (1.0 - b + b * dl / avgdl);
            let mut score = 0.0f64;
            let mut driving = cursors[pivot..].iter_mut();
            if T::APART {
                for c in driving.by_ref() {
                    if c.list.docs.get(c.at) == Some(&doc) {
                        score += c.contribution(c.at, k1, denom_len);
                        c.at += 1;
                        break;
                    }
                }
            }
            for c in driving {
                if c.list.docs.get(c.at) == Some(&doc) {
                    score += c.contribution(c.at, k1, denom_len);
                    c.at += 1;
                }
            }
            // The rest can only add. Walk them from the largest ceiling down
            // and stop as soon as everything still unread cannot carry the
            // score to where it would matter.
            let mut gave_up = false;
            for j in (0..pivot).rev() {
                // What is still unread cannot carry this document to where it
                // would matter. Stop, and do not offer the partial score --
                // it would be popped straight back out, but saying so here is
                // cheaper than relying on that.
                if score + (reach[j + 1] as f64) < (worst_kept as f64) {
                    gave_up = true;
                    break;
                }
                tally.looked();
                let c = &mut cursors[j];
                // These are only ever asked about increasing document ids, so
                // the search starts where the last one left off.
                c.at += c.list.docs[c.at..].partition_point(|d| *d < doc);
                if c.list.docs.get(c.at) == Some(&doc) {
                    score += c.contribution(c.at, k1, denom_len);
                }
            }
            if !gave_up && score > 0.0 && accept(doc) {
                heap.push(ByScore(score as f32, doc));
                if heap.len() > k {
                    heap.pop();
                }
                if heap.len() == k {
                    worst_kept = heap.peek().map(|s| s.0).unwrap_or(f32::NEG_INFINITY);
                }
            }
        }
        tally.turn(&cursors, pivot)?;

        let mut out: Vec<(DocId, f32)> = heap.into_iter().map(|s| (s.1, s.0)).collect();
        out.sort_by(best_first);
        Ok(out)
    }
}

/// A query's words as [`TextIndex::loose_read`] read them: each one's
/// fold, what it reads and how often, and which is last.
#[cfg(feature = "text")]
struct LooseRead {
    words: Vec<(String, String, u32)>,
    last: usize,
}

/// One word of a loose `match`'s query and what it reaches.
#[cfg(feature = "text")]
struct Reach<'a> {
    /// How often the query holds the word.
    count: u32,
    /// The word's own list, where the index holds it.
    own: Option<Postings<'a>>,
    /// Each variant, its distance and its list.
    found: Vec<(&'a str, u8, Postings<'a>)>,
}

#[cfg(feature = "text")]
impl<'a> Reach<'a> {
    /// The lists of its variants `d` edits away.
    fn of(&self, d: u8) -> Vec<Postings<'a>> {
        self.found
            .iter()
            .filter(|f| f.1 == d)
            .map(|f| f.2)
            .collect()
    }
}

/// The documents the cursors weighing more than nothing hold, ascending,
/// each once: [`TextIndex::scored`]'s set, `most` the documents the index
/// holds.
///
/// Lists that hold more ids than their span has 64-id words, and no more
/// words than there are documents, are marked in a bitmap of that span and
/// read out in id order: a pass over the postings and one over the words,
/// no sort. Other lists -- few ids over a wide span, or ids far apart --
/// are laid end to end and put together through the engine's one sort
/// whenever they pass `most`, the one sort they always had where they hold
/// fewer; one list alone is copied. Either holds twice `most` ids at most:
/// the bitmap's words and the set, or the lists laid end to end. The sort
/// alone put a facet beside the 100 commonest words of 200 000 titles, two
/// sorts of 200 000 ids and more, 5% behind the one sort main made of
/// every list; marked, `count` over them retires a twelfth of what it did.
#[cfg(feature = "text")]
fn ids_of(cursors: &[Cursor], most: usize, sorts: &mut Sorts) -> Vec<DocId> {
    let (mut count, mut held, mut lo, mut hi) = (0, 0, DocId::MAX, 0);
    let mut one: &[DocId] = &[];
    for c in cursors {
        let l = c.list.docs;
        if let (true, Some(&first), Some(&last)) = (c.weight > 0.0, l.first(), l.last()) {
            (count, held, one) = (count + 1, held + l.len(), l);
            (lo, hi) = (lo.min(first), hi.max(last));
        }
    }
    if count < 2 {
        return one.to_vec();
    }
    let words = (hi - lo) / 64 + 1;
    let mut out: Vec<DocId> = Vec::new();
    if words <= held.min(most) as u64 {
        let mut bits = vec![0u64; words as usize];
        for c in cursors.iter().filter(|c| c.weight > 0.0) {
            for &d in c.list.docs {
                let at = d - lo;
                bits[(at / 64) as usize] |= 1 << (at % 64);
            }
        }
        out.reserve_exact(bits.iter().map(|w| w.count_ones() as usize).sum());
        for (i, &w) in bits.iter().enumerate() {
            let mut w = w;
            while w != 0 {
                out.push(lo + i as u64 * 64 + w.trailing_zeros() as u64);
                w &= w - 1;
            }
        }
        return out;
    }
    // How many ascending lists `out` holds laid end to end.
    let mut laid = 0;
    for c in cursors.iter().filter(|c| c.weight > 0.0) {
        out.extend_from_slice(c.list.docs);
        laid += 1;
        if laid > 1 && out.len() > most {
            if sorts.past(out.len()) {
                return out;
            }
            out.sort_unstable();
            out.dedup();
            laid = 1;
        }
    }
    if laid > 1 {
        out.sort_unstable();
        out.dedup();
    }
    out
}

/// Each word's variants of one distance as one list where there are
/// several, in the order [`TextIndex::loose_cursors`] takes them.
#[cfg(feature = "text")]
fn unions(reach: &[Reach]) -> Vec<List> {
    let mut out = Vec::new();
    for r in reach {
        for d in 0..NEAR_WEIGHT.len() as u8 {
            let lists = r.of(d);
            if lists.len() > 1 {
                out.push(union(&lists));
            }
        }
    }
    out
}

/// The documents any of `lists` holds, ascending, each with its counts
/// there summed: merged two at a time, a level at a time, so a word
/// reaching `n` lists costs the postings `log n` times over.
#[cfg(feature = "text")]
fn union(lists: &[Postings]) -> List {
    let none = List::default();
    let mut level: Vec<List> = Vec::with_capacity(lists.len().div_ceil(2));
    for p in lists.chunks(2) {
        level.push(merged(p[0], p.get(1).copied().unwrap_or(none.view())));
    }
    while level.len() > 1 {
        let mut up = Vec::with_capacity(level.len().div_ceil(2));
        for p in level.chunks(2) {
            up.push(merged(p[0].view(), p.get(1).unwrap_or(&none).view()));
        }
        level = up;
    }
    level.pop().unwrap_or_default()
}

#[cfg(feature = "text")]
fn merged(a: Postings, b: Postings) -> List {
    let mut out = List::with_capacity(a.len() + b.len());
    let (mut i, mut j, mut most) = (0, 0, 0);
    loop {
        let (doc, tf) = match (a.docs.get(i), b.docs.get(j)) {
            (Some(&x), Some(&y)) if x == y => {
                i += 1;
                j += 1;
                (x, a.tfs[i - 1] + b.tfs[j - 1])
            }
            (Some(&x), Some(&y)) if x < y => {
                i += 1;
                (x, a.tfs[i - 1])
            }
            (Some(&x), None) => {
                i += 1;
                (x, a.tfs[i - 1])
            }
            (_, Some(&y)) => {
                j += 1;
                (y, b.tfs[j - 1])
            }
            (None, None) => break,
        };
        out.docs.push(doc);
        out.tfs.push(tf);
        most = most.max(tf);
    }
    out.raise(most);
    out
}

/// Robertson/Sparck-Jones idf of a term `df` of `n` documents hold, the
/// `ln(1 + ...)` form: always positive, so a term occurring in every
/// document contributes ~0 rather than pushing the score negative the way
/// the unsmoothed form does.
///
/// By [`crate::num::ln`], never `f32::ln`: the platform's differs in its
/// last bit from one target to another, and a page and its server then
/// scored one row two ways. It is the one step of a score that did.
fn idf(n: usize, df: usize) -> f32 {
    let (n, df) = (n as f32, df as f32);
    crate::num::ln(1.0 + (n - df + 0.5) / (df + 0.5))
}

/// What a walk takes a term's ceiling times: a share and its ceiling are each
/// rounded in four steps, up or down, and in a fifth where a variant is scaled, by
/// a 2^24th at the most. Under `@text(k1=0)`, where every document that holds a
/// term reaches its ceiling, a `match` answered a row whose share was rounded down
/// for the best one.
const ROUNDED: f64 = 1.0 + 1.0 / (1u32 << 20) as f64;

/// How many of `docs` are in `within`, both ascending: the shorter walked,
/// each looked for in the longer from where the last was found -- `|short|
/// log |long|`, which for a user's rows against a common term's list is a
/// few hundred steps.
fn held_by(docs: &[DocId], within: &[DocId]) -> usize {
    let (short, long) = if docs.len() <= within.len() {
        (docs, within)
    } else {
        (within, docs)
    };
    let mut at = 0;
    let mut n = 0;
    for d in short {
        at += long[at..].partition_point(|x| x < d);
        if long.get(at) == Some(d) {
            n += 1;
            at += 1;
        }
    }
    n
}

/// The greatest count of a term among the documents of `within`.
#[cfg(all(feature = "text", not(target_arch = "wasm32")))]
fn most_in(list: Postings, within: &[DocId]) -> u32 {
    let (mut most, mut at) = (0, 0);
    if list.docs.len() <= within.len() {
        // Only a count above the greatest so far is asked whose it is.
        for (d, &tf) in list.docs.iter().zip(list.tfs) {
            if tf > most {
                at += within[at..].partition_point(|x| x < d);
                if within.get(at) == Some(d) {
                    most = tf;
                }
            }
        }
    } else {
        for d in within {
            at += list.docs[at..].partition_point(|x| x < d);
            if list.docs.get(at) == Some(d) {
                most = most.max(list.tfs[at]);
            }
        }
    }
    most
}

/// Highest score first, ties to the lower id. A function rather than a
/// closure so that every ranking sorted this way -- `fuse`'s too -- shares
/// one copy of the sort: a closure inside the generic `search` is a type of
/// its own for every `accept` it is given.
pub(crate) fn best_first(a: &(DocId, f32), b: &(DocId, f32)) -> Ordering {
    b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0))
}

/// `cursors` by ceiling, lowest first, ties in the order they came -- put in
/// that order by `best_first` as `(position, -ceiling)`, since the browser
/// module holds that sort anyway: a sort of `Cursor`s of its own was 4.2 KB
/// of it.
///
/// The vector index's candidates keep theirs: this way a build of 30 000 x
/// 128 took 2.5% longer, for 0.4 KB brotli.
#[cfg(feature = "text")]
fn by_ceiling<'a>(cursors: &[Cursor<'a>]) -> Vec<Cursor<'a>> {
    let mut order: Vec<(DocId, f32)> = cursors
        .iter()
        .enumerate()
        .map(|(i, c)| (i as DocId, -c.ceiling))
        .collect();
    order.sort_by(best_first);
    order.iter().map(|&(i, _)| cursors[i as usize]).collect()
}

/// One query term's walk through its postings.
#[cfg(feature = "text")]
#[derive(Clone, Copy)]
struct Cursor<'a> {
    at: usize,
    list: Postings<'a>,
    /// idf, times how often the term occurs in the query.
    weight: f32,
    /// The most this term can contribute to any single document.
    ceiling: f32,
}

#[cfg(feature = "text")]
impl charge::Place for Cursor<'_> {
    #[inline(always)]
    fn at(&self) -> usize {
        self.at
    }
    #[inline(always)]
    fn docs(&self) -> &[DocId] {
        self.list.docs
    }
}

#[cfg(feature = "text")]
impl Cursor<'_> {
    /// One term's BM25 contribution, accumulated in `f64`.
    ///
    /// The terms are summed in whatever order the walk reaches them, and that
    /// order is not the same with pruning as without it. In `f32` the
    /// difference lands at ~1e-7, which is enough to reorder two documents
    /// that score exactly the same and so to make the tie-break depend on the
    /// plan rather than on the document id. Summing in `f64` puts the
    /// difference at ~1e-16, which the cast back to `f32` absorbs.
    #[inline]
    fn contribution(&self, at: usize, k1: f32, denom_len: f32) -> f64 {
        let tf = self.list.tfs[at] as f32;
        (self.weight * (tf * (k1 + 1.0)) / (tf + denom_len)) as f64
    }
}

/// Ordered so that the *worst* candidate sits at the top of the max-heap --
/// that is the one a better score evicts. Ties break on the document id so
/// the same query always returns the same rows in the same order. The
/// sparse index keeps its best the same way, through this one type.
#[derive(PartialEq)]
pub(crate) struct ByScore(pub(crate) f32, pub(crate) DocId);

impl Eq for ByScore {}

impl Ord for ByScore {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .0
            .total_cmp(&self.0)
            .then_with(|| self.1.cmp(&other.1))
    }
}

impl PartialOrd for ByScore {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(not(feature = "text"))]
pub use crate::off::TextIndex;

#[cfg(all(test, feature = "text"))]
impl TextIndex {
    /// The same walk with the pruning switched off: every term drives the
    /// frontier, every matching document is scored. Only `search`'s
    /// equivalence test uses it -- it is the thing MaxScore has to agree with.
    fn search_unpruned<F>(&self, query: &str, k: usize, accept: F) -> Vec<(DocId, f32)>
    where
        F: Fn(DocId) -> bool,
    {
        if k == 0 || self.lengths.len() == 0 {
            return Vec::new();
        }
        let qtf = self.query_terms(query, None);
        let (k1, b, avgdl) = (self.spec.k1(), self.spec.b(), self.avgdl());
        let mut cursors: Vec<Cursor> = Vec::new();
        for (term, count) in &qtf {
            if let Some(list) = self.postings.get(term) {
                let weight = *count as f32 * idf(self.lengths.len(), list.len());
                let tf = list.max_tf as f32;
                cursors.push(Cursor {
                    at: 0,
                    list,
                    weight,
                    ceiling: weight * (tf * (k1 + 1.0)) / (tf + k1 * (1.0 - b)),
                });
            }
        }
        self.ranked_unpruned(cursors, k, accept, avgdl)
    }

    /// [`Self::search_loose`] with the pruning switched off: the same
    /// cursors, variants and all, every one driving the frontier.
    fn search_loose_unpruned<F>(
        &self,
        query: &str,
        k: usize,
        accept: F,
        loose: Loose,
    ) -> Vec<(DocId, f32)>
    where
        F: Fn(DocId) -> bool,
    {
        let read = self.loose_read(query, loose, None).unwrap();
        let qtf = self.query_terms(query, None);
        let reach = self.reach(&read, loose, &qtf).unwrap();
        let (n, avgdl) = self.counted(None);
        let unions = unions(&reach);
        let cursors = self.loose_cursors(&qtf, &reach, &unions, n, avgdl, None);
        self.ranked_unpruned(cursors, k, accept, avgdl)
    }

    fn ranked_unpruned<F>(
        &self,
        cursors: Vec<Cursor>,
        k: usize,
        accept: F,
        avgdl: f32,
    ) -> Vec<(DocId, f32)>
    where
        F: Fn(DocId) -> bool,
    {
        if cursors.is_empty() {
            return Vec::new();
        }
        let (k1, b) = (self.spec.k1(), self.spec.b());
        let mut cursors = by_ceiling(&cursors);
        let mut heap: BinaryHeap<ByScore> = BinaryHeap::with_capacity(k + 1);
        loop {
            let mut doc = DocId::MAX;
            for c in &cursors {
                if let Some(d) = c.list.docs.get(c.at) {
                    if *d < doc {
                        doc = *d;
                    }
                }
            }
            if doc == DocId::MAX {
                break;
            }
            let dl = self.lengths.get(doc).max(1) as f32;
            let denom_len = k1 * (1.0 - b + b * dl / avgdl);
            let mut score = 0.0f64;
            for c in cursors.iter_mut() {
                if c.list.docs.get(c.at) == Some(&doc) {
                    score += c.contribution(c.at, k1, denom_len);
                    c.at += 1;
                }
            }
            if score > 0.0 && accept(doc) {
                heap.push(ByScore(score as f32, doc));
                if heap.len() > k {
                    heap.pop();
                }
            }
        }
        let mut out: Vec<(DocId, f32)> = heap.into_iter().map(|s| (s.1, s.0)).collect();
        out.sort_by(best_first);
        out
    }
}

#[cfg(all(test, feature = "text"))]
mod tests {
    use super::*;

    fn spec() -> TextIndexSpec {
        TextIndexSpec::default()
    }

    /// The terms the index reads of `q` over every row, in order.
    fn read(ix: &TextIndex, q: &str) -> Vec<String> {
        let mut out: Vec<String> = ix.read_terms(q, None).into_keys().collect();
        out.sort_unstable();
        out
    }

    /// Every document a plain `query` scores above zero.
    fn matching(ix: &TextIndex, query: &str) -> Vec<DocId> {
        ix.scored(query, Loose::default(), None, FREE, IDLE)
            .unwrap()
    }

    #[test]
    fn tokenizes_and_folds_case() {
        assert_eq!(tokenize("Rust and WASM"), ["rust", "and", "wasm"]);
        assert_eq!(tokenize("a-b_c.d"), ["a", "b", "c", "d"]);
        assert_eq!(tokenize("  "), Vec::<String>::new());
        // Non-ASCII goes through the Unicode mapping and the fold, not the
        // ASCII path.
        assert_eq!(tokenize("Grüße"), ["grusse"]);
        // Case must not decide the term, whatever the alphabet. The Turkish
        // pair is spelled out in `the_turkish_i_folds_every_way_it_is_written`.
        for (a, b) in [("ÖDEV", "ödev"), ("ÇALIŞMA", "çalışma"), ("GRÜßE", "grüße")] {
            assert_eq!(tokenize(a), tokenize(b), "{a} vs {b}");
        }
    }

    /// Every way of writing the Turkish I has to land on the same term, or a
    /// capitalised word is unfindable. The default Unicode mapping does not
    /// do this on its own -- see `for_each_term`.
    #[test]
    fn the_turkish_i_folds_every_way_it_is_written() {
        for group in [
            ["İSTANBUL", "İstanbul", "istanbul", "ISTANBUL"],
            ["IŞIK", "ışık", "Işık", "işik"],
            ["KIZ", "kız", "Kız", "kiz"],
        ] {
            let first = tokenize(group[0]);
            for other in &group[1..] {
                assert_eq!(first, tokenize(other), "{:?} vs {other:?}", group[0]);
            }
            // And nothing combining survives into the term.
            assert!(!first[0].contains('\u{0307}'), "{first:?}");
        }
        // The decomposed spelling of `İ` (I + combining dot) folds too.
        assert_eq!(tokenize("I\u{307}stanbul"), tokenize("İstanbul"));
    }

    /// A Latin or Greek letter is its base letter, its accents dropped, so
    /// a word typed on a keyboard without them finds the word written with
    /// them, and the other way round.
    #[test]
    fn accents_fold_to_their_letters() {
        assert_eq!(tokenize("Sütlaç tarifi"), ["sutlac", "tarifi"]);
        assert_eq!(tokenize("sütlaç fırında"), ["sutlac", "firinda"]);
        for group in [
            ["sutlac", "Sütlaç", "SÜTLAÇ", "sütlaç"],
            ["kofte", "köfte", "KÖFTE", "Köfte"],
            ["cay", "çay", "ÇAY", "Çay"],
            ["dogru", "doğru", "DOĞRU", "Doğru"],
            ["sise", "şişe", "ŞİŞE", "Şişe"],
            // French, Spanish, Portuguese, Polish, Czech, Romanian.
            ["ecole", "école", "ÉCOLE", "École"],
            ["nino", "niño", "NIÑO", "Niño"],
            ["acao", "ação", "AÇÃO", "Ação"],
            ["lodz", "łódź", "ŁÓDŹ", "Łódź"],
            ["prilis", "příliš", "PŘÍLIŠ", "Příliš"],
            ["stiinta", "știință", "ȘTIINȚĂ", "Știință"],
            // Vietnamese stacks a tone on a vowel's own mark.
            ["pho", "phở", "PHỞ", "Phở"],
            ["nguyen", "nguyễn", "NGUYỄN", "Nguyễn"],
            ["duong", "đường", "ĐƯỜNG", "Đường"],
            // The letters Unicode gives no decomposition, by what they are.
            ["oresund", "øresund", "ØRESUND", "Øresund"],
            ["strasse", "straße", "STRASSE", "Straße"],
            ["aegir", "ægir", "ÆGIR", "Ægir"],
            ["oeuvre", "œuvre", "ŒUVRE", "Œuvre"],
            ["ijs", "ĳs", "ĲS", "Ĳs"],
            ["hobz", "ħobż", "ĦOBŻ", "Ħobż"],
            // Greek's tonos and dialytika, polytonic breathings, and the
            // final sigma, which `Σ` lowercases to `σ` wherever it stands.
            ["ελληνικα", "ελληνικά", "ΕΛΛΗΝΙΚΑ", "Ελληνικά"],
            ["οδος", "οδός", "ΟΔΟΣ", "Οδός"],
            ["προυποθεση", "προϋπόθεση", "ΠΡΟΫΠΟΘΕΣΗ", "Προϋπόθεση"],
            ["ανθρωπος", "ἄνθρωπος", "ἌΝΘΡΩΠΟΣ", "Ἄνθρωπος"],
        ] {
            let first = tokenize(group[0]);
            for other in &group[1..] {
                assert_eq!(first, tokenize(other), "{:?} vs {other:?}", group[0]);
            }
        }
        // Written decomposed, a letter and its marks fold as the letter
        // written whole does: macOS's file names, Vietnamese typed with
        // its tones apart.
        assert_eq!(tokenize("Su\u{308}tlac\u{327}"), ["sutlac"]);
        assert_eq!(tokenize("pho\u{31B}\u{309} bo\u{300}"), ["pho", "bo"]);
        assert_eq!(tokenize("re\u{301}sume\u{301}"), ["resume"]);
        // A mark alone is no word, and a mark keeps no word apart.
        assert_eq!(tokenize("a \u{301} b"), ["a", "b"]);
        // Cyrillic and every other script stay as written: `ё` is not `е`,
        // `й` not `и` -- nor written decomposed, a mark after a letter the
        // fold leaves staying with it.
        assert_eq!(tokenize("Ёлка и йогурт"), ["ёлка", "и", "йогурт"]);
        assert_ne!(tokenize("ёлка"), tokenize("елка"));
        assert_eq!(tokenize("Е\u{308}лка"), ["е\u{308}лка"]);
        assert_ne!(tokenize("е\u{308}лка"), tokenize("елка"));
        assert_eq!(tokenize("и\u{306}огурт"), ["и\u{306}огурт"]);
        // A mark after a Latin or Greek letter goes, folded by the table or
        // not: `α` is its own base letter.
        assert_eq!(tokenize("α\u{301}λφα"), ["αλφα"]);
        assert_eq!(tokenize("ä\u{301}"), ["a"]);
        assert_eq!(tokenize("مرحبا שלום"), ["مرحبا", "שלום"]);
        // English never reaches the table.
        assert_eq!(
            tokenize("The Quick brown FOX, naive cafe"),
            ["the", "quick", "brown", "fox", "naive", "cafe"]
        );
        assert_eq!(tokenize("naïve café"), ["naive", "cafe"]);
    }

    /// By default a word is its fold alone: typed with accents or without,
    /// a query finds every spelling, and nothing is kept as written.
    #[test]
    fn a_word_is_its_fold_however_it_is_typed() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "Sütlaç tarifi");
        ix.insert(2, "sutlac tarifi");
        ix.insert(3, "SÜTLAÇ");
        ix.insert(4, "köfte");
        let found = |ix: &TextIndex, q: &str| {
            let mut ids: Vec<DocId> = ix.search(q, 10, |_| true).iter().map(|h| h.0).collect();
            ids.sort_unstable();
            ids
        };
        for q in ["sutlac", "SUTLAC", "sütlaç", "SÜTLAÇ", "sütlac"] {
            assert_eq!(found(&ix, q), [1, 2, 3], "{q}");
        }
        assert_eq!(found(&ix, "kofte"), [4]);
        assert_eq!(found(&ix, "KÖFTE"), [4]);
        assert_eq!(matching(&ix, "sütlaç"), [1, 2, 3]);
        assert_eq!(read(&ix, "Sütlaç"), ["sutlac"]);
        assert_eq!(ix.terms(), 3, "sutlac, tarifi, kofte");
        assert_eq!(ix.lengths.get(1), 2);
        let mut prefixed = Vec::new();
        let p = TextIndexSpec {
            prefix_max: 4,
            ..spec()
        };
        for_each_indexed_term("Sütlaç", &p, |t| prefixed.push(t.to_string()));
        assert_eq!(prefixed, ["sutlac", "^sut", "^sutl"]);
    }

    /// Under `@text(accents)` a word is indexed by its fold and, where its
    /// accents make it another word, as written beside it: typed without
    /// accents a query finds every spelling, typed with them the spelling
    /// it typed -- or every spelling, where no document writes it so.
    #[test]
    fn a_word_typed_with_accents_reads_it_as_written() {
        let accents = || TextIndexSpec {
            accents: true,
            ..spec()
        };
        let mut ix = TextIndex::new(accents());
        ix.insert(1, "Sütlaç tarifi");
        ix.insert(2, "sutlac tarifi");
        ix.insert(3, "SÜTLAÇ");
        ix.insert(4, "köfte");
        let found = |ix: &TextIndex, q: &str| {
            let mut ids: Vec<DocId> = ix.search(q, 10, |_| true).iter().map(|h| h.0).collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(found(&ix, "sutlac"), [1, 2, 3]);
        assert_eq!(found(&ix, "SUTLAC"), [1, 2, 3]);
        assert_eq!(found(&ix, "sütlaç"), [1, 3]);
        assert_eq!(found(&ix, "SÜTLAÇ"), [1, 3]);
        // Spelt as no document spells it, it reads the fold.
        assert_eq!(found(&ix, "sütlac"), [1, 2, 3]);
        assert_eq!(found(&ix, "kofte"), [4]);
        assert_eq!(matching(&ix, "sütlaç"), [1, 3]);
        assert_eq!(matching(&ix, "sutlac tarifi"), [1, 2, 3]);
        assert_eq!(read(&ix, "Sütlaç"), ["~sütlaç"]);
        assert_eq!(read(&ix, "sutlac"), ["sutlac"]);
        // A document is as long as its words, the written forms aside:
        // BM25 scores it as it did before accents folded.
        assert_eq!(ix.lengths.get(1), 2);
        assert_eq!(ix.lengths.get(3), 1);
        // No written form is a word the dictionary holds, nor has prefixes.
        assert!(ix.postings.words().iter().all(|w| !w.starts_with(b"~")));
        let mut prefixed = Vec::new();
        let p = TextIndexSpec {
            prefix_max: 4,
            ..accents()
        };
        for_each_indexed_term("Sütlaç", &p, |t| prefixed.push(t.to_string()));
        assert_eq!(prefixed, ["sutlac", "~sütlaç", "^sut", "^sutl"]);
        assert_eq!(tokenize("Sütlaç"), ["sutlac"]);
        // Written decomposed, its marks stay in its term as written.
        let mut decomposed = Vec::new();
        for_each_indexed_term("Su\u{308}tlac\u{327}", &accents(), |t| {
            decomposed.push(t.to_string())
        });
        assert_eq!(decomposed, ["sutlac", "~su\u{308}tlac\u{327}"]);
        // The last document written so gone, the spelling reads the fold.
        ix.remove(1, "Sütlaç tarifi");
        ix.remove(3, "SÜTLAÇ");
        assert_eq!(found(&ix, "sütlaç"), [2]);
        assert_eq!(ix.terms(), 4, "sutlac, tarifi, kofte, ~köfte");
        // ASCII is never written apart from its fold, nor the I forms.
        let mut ix = TextIndex::new(accents());
        ix.insert(1, "The Quick brown FOX, İSTANBUL Istanbul");
        assert_eq!(ix.terms(), 5);
    }

    /// What the tokenizer keeps as written without asking the table or
    /// the lowercase (`KEPT`) is outside the table and its own lowercase,
    /// so it reads as it did when it was lowercased and looked up.
    #[test]
    fn what_the_table_leaves_is_its_own_lowercase() {
        for c in (KEPT_LO..=KEPT_HI).chain(KEPT_IPA_LO..=KEPT_IPA_HI) {
            assert_eq!(fold::at(c as u32), None, "U+{:04X}", c as u32);
            let mut l = c.to_lowercase();
            assert_eq!((l.next(), l.next()), (Some(c), None), "U+{:04X}", c as u32);
        }
    }

    /// Case never decides a word: every character folds as its lowercase
    /// does, and a fold is folded already -- over every code point, so a
    /// table written from another Unicode than the standard library's
    /// lowercase mapping is caught here.
    #[test]
    fn every_character_folds_as_its_lowercase_and_once() {
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            if splits_words(c) || gram(c) > 0 || combining(c) || marked(c) {
                continue;
            }
            let one = tokenize(&format!("a{c}"));
            let lower = tokenize(&format!("a{}", c.to_lowercase()));
            assert_eq!(one, lower, "U+{:04X}", c as u32);
            let again: Vec<String> = one.iter().flat_map(|t| tokenize(t)).collect();
            assert_eq!(one, again, "U+{:04X} folds twice", c as u32);
        }
    }

    /// Under `@text(accents)` case decides no more than it does for the
    /// fold: over every code point, a character beside its lowercase, and
    /// beside its uppercase wherever the fold reads the two alike, gives
    /// the same terms, as written and all -- the final `ς` beside `Σ`,
    /// `ſ` beside `S`, `ϑ` beside `Θ`.
    #[test]
    fn under_accents_case_decides_nothing_the_fold_does_not() {
        let accents = TextIndexSpec {
            accents: true,
            ..spec()
        };
        let all = |t: &str| {
            let mut out = Vec::new();
            for_each_indexed_term(t, &accents, |w| out.push(w.to_string()));
            out
        };
        let mut checked = 0;
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            if splits_words(c) || gram(c) > 0 || combining(c) || marked(c) {
                continue;
            }
            let one = format!("a{c}");
            let lower = format!("a{}", c.to_lowercase());
            assert_eq!(all(&one), all(&lower), "U+{:04X}", c as u32);
            let mut upper = c.to_uppercase();
            if let (Some(u), None) = (upper.next(), upper.next()) {
                let upper = format!("a{u}");
                if tokenize(&one) == tokenize(&upper) {
                    assert_eq!(
                        all(&one),
                        all(&upper),
                        "U+{:04X} and U+{:04X}",
                        c as u32,
                        u as u32
                    );
                    checked += 1;
                }
            }
        }
        assert!(checked > 2_000, "{checked}");
        // A Greek word with no accent is its fold alone, however it ends
        // and however it is cased; one with an accent is found by every
        // casing of it.
        let mut ix = TextIndex::new(accents);
        ix.insert(1, "ΟΔΟΣ");
        ix.insert(2, "οδος");
        ix.insert(3, "Οδος");
        ix.insert(4, "ΟΔΌΣ οδός");
        assert_eq!(ix.terms(), 2, "οδοσ and ~οδόσ");
        for q in ["οδος", "ΟΔΟΣ", "Οδος", "οδοσ"] {
            let mut ids: Vec<DocId> = ix.search(q, 10, |_| true).iter().map(|h| h.0).collect();
            ids.sort_unstable();
            assert_eq!(ids, [1, 2, 3, 4], "{q}");
        }
        for q in ["οδός", "ΟΔΌΣ", "Οδός"] {
            assert_eq!(matching(&ix, q), [4], "{q}");
        }
    }

    /// Whether a word typed with accents reads its spelling is decided by
    /// the rows a statement reads alone: alice's `sutlac tarifi`, the one
    /// row she reads, is found by `sütlaç` -- read as its fold, since none
    /// of her rows writes it so -- and answers the same whether or not bob
    /// wrote a row of `sütlaç` she cannot read. Every way a query's words
    /// are read: the ranking, a loose one, the set a facet counts and what
    /// `highlight()` marks.
    #[test]
    fn a_row_a_statement_does_not_read_decides_no_word() {
        let accents = TextIndexSpec {
            accents: true,
            ..spec()
        };
        let index = |bob: &str| {
            let mut ix = TextIndex::new(accents);
            ix.insert(1, "sutlac tarifi");
            ix.insert(2, bob);
            ix.insert(3, "sutlas firinda");
            ix
        };
        // Bob's row is as long either way, so BM25 counts it the same.
        let (without, with) = (index("köfte"), index("sütlaç"));
        let alice: &[DocId] = &[1, 3];
        let test = |d: DocId| alice.contains(&d);
        let any = |docs: &[DocId]| docs.iter().any(|&d| test(d));
        let reads: Reads = Some(&any);
        let fuzzy = Loose {
            fuzzy: 1,
            prefix: false,
        };
        let begun = Loose {
            fuzzy: 0,
            prefix: true,
        };
        for q in ["sütlaç", "SÜTLAÇ tarifi", "sütlaç fırında"] {
            // `accept` holds the ranking to her rows, as the engine's does.
            let a = without.search_within(q, 10, test, Some(alice));
            assert_eq!(a, with.search_within(q, 10, test, Some(alice)), "{q}");
            assert_eq!(a[0].0, 1, "{q}");
            for loose in [fuzzy, begun] {
                let a = without
                    .search_loose(q, 10, test, Some(alice), loose, FREE)
                    .unwrap();
                let b = with
                    .search_loose(q, 10, test, Some(alice), loose, FREE)
                    .unwrap();
                assert_eq!(a, b, "{q} {loose:?}");
                let a = without.scored(q, loose, Some(alice), FREE, IDLE).unwrap();
                let b = with.scored(q, loose, Some(alice), FREE, IDLE).unwrap();
                let mine =
                    |ids: Vec<DocId>| ids.into_iter().filter(|d| test(*d)).collect::<Vec<_>>();
                assert_eq!(mine(a), mine(b), "{q} {loose:?}");
                let mut a = without.loose_words(q, loose, reads, IDLE).unwrap();
                let mut b = with.loose_words(q, loose, reads, IDLE).unwrap();
                a.sort_unstable();
                b.sort_unstable();
                assert_eq!(a, b, "{q} {loose:?}");
            }
            // The set a facet counts, held to her rows after, as the
            // engine holds it.
            let plain = Loose::default();
            let mine = |ids: Vec<DocId>| ids.into_iter().filter(|d| test(*d)).collect::<Vec<_>>();
            let a = mine(without.scored(q, plain, Some(alice), FREE, IDLE).unwrap());
            assert_eq!(
                a,
                mine(with.scored(q, plain, Some(alice), FREE, IDLE).unwrap()),
                "{q}"
            );
            assert!(a.contains(&1), "{q}");
            let keys = |ix: &TextIndex, reads: Reads| {
                let mut k: Vec<String> = ix.read_terms(q, reads).into_keys().collect();
                k.sort_unstable();
                k
            };
            assert_eq!(keys(&without, reads), keys(&with, reads), "{q}");
            // Over every row bob's spelling is read as it is written.
            assert!(
                keys(&with, None).iter().any(|t| t.starts_with(WRITTEN)),
                "{q}"
            );
        }
        // Once a row alice reads writes it so, she reads the spelling.
        let mut ix = index("sütlaç");
        ix.insert(4, "sütlaç tatlısı");
        let mine: &[DocId] = &[1, 3, 4];
        let hits = ix.search_within("sütlaç", 10, |d| mine.contains(&d), Some(mine));
        assert_eq!(hits.iter().map(|h| h.0).collect::<Vec<_>>(), [4]);
    }

    /// A statement's rows score as an index holding them alone would, whatever
    /// other rows there are: those of them with no word in the field, which that
    /// index holds none of, count for nothing.
    #[test]
    fn a_statements_rows_score_as_though_they_were_all() {
        let mine: Vec<(DocId, &str)> =
            vec![(1, "red fox"), (3, "blue"), (4, ""), (6, "a red bear")];
        let mut all = TextIndex::new(spec());
        let mut alone = TextIndex::new(spec());
        for (id, text) in &mine {
            all.insert(*id, text);
            alone.insert(*id, text);
        }
        all.insert(2, "red red red wolf");
        all.insert(5, "blue whale in a red sea");
        // Rows 7 to 11 hold none: a null is given to no index.
        let within: Vec<DocId> = mine.iter().map(|m| m.0).chain(7..12).collect();
        let test = |d: DocId| within.contains(&d);
        for q in ["red", "blue red", "red fox bear"] {
            let want = alone.search(q, 10, |_| true);
            assert_eq!(
                all.search_within(q, 10, test, Some(&within)),
                want,
                "{q}: {want:?}"
            );
            assert!(!want.is_empty(), "{q}");
        }
        let loose = Loose {
            fuzzy: 1,
            prefix: true,
        };
        assert_eq!(
            all.search_loose("re", 10, test, Some(&within), loose, FREE),
            alone.search_loose("re", 10, |_| true, None, loose, FREE)
        );
    }

    #[test]
    fn prefixes_are_only_emitted_when_asked_for() {
        // `ı` folds to `i`, so the stored term is `kitaplarin`.
        let mut off = Vec::new();
        for_each_indexed_term("kitapların", &spec(), |t| off.push(t.to_string()));
        assert_eq!(off, ["kitaplarin"]);

        let on = TextIndexSpec {
            prefix_min: 3,
            prefix_max: 6,
            ..TextIndexSpec::default()
        };
        let mut got = Vec::new();
        for_each_indexed_term("kitapların", &on, |t| got.push(t.to_string()));
        assert_eq!(got, ["kitaplarin", "^kit", "^kita", "^kitap", "^kitapl"]);
        // A word no longer than the prefix is already its own term.
        let mut short = Vec::new();
        for_each_indexed_term("ev kar", &on, |t| short.push(t.to_string()));
        assert_eq!(short, ["ev", "kar"]);
    }

    /// A script written without spaces is indexed in overlapping runs of
    /// characters: pairs of Han, kana and Hangul, across the kana a Japanese
    /// word ends in, and triples of Thai letters, a tone mark among them.
    #[test]
    fn unspaced_scripts_are_indexed_in_runs_of_characters() {
        assert_eq!(tokenize("北京天安门"), ["北京", "京天", "天安", "安门"]);
        assert_eq!(
            tokenize("東京都に住む"),
            ["東京", "京都", "都に", "に住", "住む"]
        );
        assert_eq!(tokenize("학교에 간다"), ["학교", "교에", "간다"]);
        assert_eq!(
            tokenize("ไม่มีปัญหา"),
            ["ไม่", "ม่ม", "่มี", "มีป", "ีปั", "ปัญ", "ัญห", "ญหา"]
        );
        // A run shorter than its gram is one term; a script that spaces its
        // words keeps them whole beside one that does not.
        assert_eq!(tokenize("京 ไม่"), ["京", "ไม่"]);
        assert_eq!(
            tokenize("iPhone手机 2023年"),
            ["iphone", "手机", "2023", "年"]
        );
        // Full-width Latin and digits are the ASCII ones.
        assert_eq!(tokenize("ＩＴ企業 ２０２３"), ["it", "企業", "2023"]);
    }

    /// `chars` adds each character of Han, kana and Hangul, once for a run
    /// of one, and nothing to Thai, whose characters are letters.
    #[test]
    fn chars_add_each_character_to_the_pairs() {
        let on = TextIndexSpec {
            chars: true,
            ..TextIndexSpec::default()
        };
        let terms = |text: &str| {
            let mut got = Vec::new();
            for_each_indexed_term(text, &on, |t| got.push(t.to_string()));
            got.sort();
            got
        };
        assert_eq!(terms("北京市"), ["京", "京市", "北", "北京", "市"]);
        assert_eq!(terms("京"), ["京"]);
        assert_eq!(terms("ไม่มี"), ["ม่ม", "ไม่", "่มี"]);
        let mut ix = TextIndex::new(on);
        ix.insert(1, "北京市");
        ix.insert(2, "上海市");
        let ids = |q: &str| {
            ix.search(q, 10, |_| true)
                .iter()
                .map(|h| h.0)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids("京"), [1], "one character finds the runs holding it");
        assert_eq!(ids("市").len(), 2);
    }

    /// The whole point of the option: an inflected form and its stem have to
    /// meet somewhere. Byte slicing would also panic here -- these are
    /// two-byte letters.
    #[test]
    fn prefixes_let_an_inflected_form_meet_its_stem() {
        let on = TextIndexSpec {
            prefix_min: 3,
            prefix_max: 6,
            ..TextIndexSpec::default()
        };
        let mut ix = TextIndex::new(on);
        ix.insert(1, "kitapların fiyatı");
        ix.insert(2, "araba kiralama");
        assert_eq!(ix.search("kitap", 10, |_| true)[0].0, 1);
        assert_eq!(ix.search("kitabı", 10, |_| true)[0].0, 1);

        // Without the option the same query finds nothing at all.
        let mut plain = TextIndex::new(spec());
        plain.insert(1, "kitapların fiyatı");
        assert!(plain.search("kitap", 10, |_| true).is_empty());
    }

    /// A small deterministic generator: no dev-dependency, and a failing
    /// seed can be replayed by hand.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn upto(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
    }

    /// MaxScore is only allowed to be faster. Whatever it prunes, the rows it
    /// returns -- ids, order and scores -- have to be the ones the exhaustive
    /// walk returns, including how ties break.
    ///
    /// The vocabulary is deliberately skewed: a few terms in almost every
    /// document (which is what makes pruning worth doing) and a long tail of
    /// rare ones (which is what it must not lose). Half the indexes are the
    /// default's, the others at an end of what `k1` and `b` may be, where a
    /// document reaches the most a term may add.
    #[test]
    fn pruning_never_changes_the_answer() {
        for seed in 1..=250u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let vocab: Vec<String> = (0..60).map(|i| format!("t{i}")).collect();
            let mut ix = TextIndex::new(at_an_end(seed));
            let n_docs = 40 + rng.upto(160);
            for id in 1..=n_docs as u64 {
                let len = 3 + rng.upto(25);
                let mut words = Vec::with_capacity(len);
                for _ in 0..len {
                    // 60% of the time from the first three terms, so they end
                    // up in nearly every document.
                    let w = if rng.upto(10) < 6 {
                        rng.upto(3)
                    } else {
                        rng.upto(vocab.len())
                    };
                    words.push(vocab[w].as_str());
                }
                ix.insert(id, &words.join(" "));
            }
            for _ in 0..25 {
                let qlen = 1 + rng.upto(6);
                let q: Vec<&str> = (0..qlen)
                    .map(|_| {
                        let w = if rng.upto(10) < 5 {
                            rng.upto(3)
                        } else {
                            rng.upto(vocab.len())
                        };
                        vocab[w].as_str()
                    })
                    .collect();
                let query = q.join(" ");
                for k in [1usize, 3, 10, 50] {
                    let odd = rng.upto(4) == 0;
                    let want = ix.search_unpruned(&query, k, |d| !odd || d % 2 == 0);
                    let got = ix.search(&query, k, |d| !odd || d % 2 == 0);
                    assert_eq!(
                        want.iter().map(|x| x.0).collect::<Vec<_>>(),
                        got.iter().map(|x| x.0).collect::<Vec<_>>(),
                        "seed {seed} k {k} query {query:?}"
                    );
                    for (w, g) in want.iter().zip(&got) {
                        assert!(
                            (w.1 - g.1).abs() <= 1e-5 * w.1.abs().max(1.0),
                            "seed {seed} score {} vs {}",
                            w.1,
                            g.1
                        );
                    }
                }
            }
        }
    }

    /// The default's `k1` and `b` for an odd seed, for another an end of what
    /// they may be.
    fn at_an_end(seed: u64) -> TextIndexSpec {
        let (k1_pct, b_pct) = match seed % 8 {
            0 => (0, 40),
            2 => (90, 0),
            4 => (10_000, 100),
            6 => (10_000, 0),
            _ => (90, 40),
        };
        TextIndexSpec {
            k1_pct,
            b_pct,
            ..spec()
        }
    }

    /// What a term adds to a document is rounded, and so is the most it may
    /// add: that was below what it did add where `k1` is 0, and the walk was
    /// over before the best row.
    #[test]
    fn a_share_rounded_up_is_no_reason_to_stop() {
        let mut ix = TextIndex::new(TextIndexSpec {
            k1_pct: 0,
            ..spec()
        });
        for (id, n) in (1..).zip([8, 4, 11, 7, 3, 10, 6, 2, 9, 5, 1, 8]) {
            let pie = if id % 3 == 0 { "pie" } else { "" };
            ix.insert(id, &format!("{}{pie}", "apple ".repeat(n)));
        }
        (13..=17).for_each(|id| ix.insert(id, "pear"));
        for k in 1..=12 {
            let want = ix.search_unpruned("apple", k, |_| true);
            assert_eq!(ix.search("apple", k, |_| true), want, "{k}");
        }
        assert_eq!(ids(&ix.search("apple", 3, |_| true)), [5, 7, 1]);
    }

    /// Nor is a sum of ten thousand such bounds, each step of which was rounded
    /// down in `f32`: it fell short of a document that holds them all by more
    /// than a term, and the document was never looked at.
    #[test]
    fn a_document_of_every_word_of_a_long_query_is_found() {
        let words = |n: usize| (0..n).map(|i| format!("w{i} ")).collect::<String>();
        let mut ix = TextIndex::new(TextIndexSpec { b_pct: 0, ..spec() });
        ix.insert(1, &words(9_999));
        ix.insert(2, &words(10_000));
        (3..=22).for_each(|id| ix.insert(id, "another"));
        let want = ix.search_unpruned(&words(10_000), 1, |_| true);
        assert_eq!(ix.search(&words(10_000), 1, |_| true), want);
        assert_eq!(ids(&want), [2]);
    }

    /// A budget of `rows` that leaves nothing uncharged, and what it was
    /// told.
    #[cfg(feature = "statements")]
    struct Rows {
        rows: usize,
        told: std::cell::Cell<usize>,
    }

    #[cfg(feature = "statements")]
    impl Rows {
        fn of(rows: usize) -> Rows {
            let told = std::cell::Cell::new(0);
            Rows { rows, told }
        }
    }

    #[cfg(feature = "statements")]
    impl charge::Budget for Rows {
        fn work(&self, n: usize) -> Result<()> {
            self.told.set(self.told.get() + n);
            match self.told.get() > self.rows {
                true => Err(Error::Query("past the rows".into())),
                false => Ok(()),
            }
        }
        fn walks(&self, n: usize, rows: usize) -> Result<()> {
            self.work(n * rows)
        }
    }

    /// `query`'s ranking over a budget of `rows`, as the engine asks for it
    /// but for the text of one told nothing more: what it was charged, and
    /// its hits, `None` where the budget refused it.
    #[cfg(feature = "statements")]
    fn held(
        ix: &TextIndex,
        (query, k, loose): (&str, usize, Loose),
        accept: impl Fn(DocId) -> bool,
        within: Option<&[DocId]>,
        rows: usize,
    ) -> (usize, Option<Vec<(DocId, f32)>>) {
        let budget = Rows::of(rows);
        let charge = |n: usize| charge::Budget::work(&budget, n);
        let (charge, work): (Charge, Work) = (Some(&charge), Some(&budget));
        let hits = match ix.is_told(query, loose, within) {
            true => ix.told(query, k, accept, within, loose, charge, work),
            false => ix.search_loose(query, k, accept, within, loose, charge),
        };
        (budget.told.get(), hits.ok())
    }

    /// The rows `query` selects as a filter, under a budget past any: what
    /// it was charged, and they.
    #[cfg(feature = "statements")]
    fn filtered(
        ix: &TextIndex,
        query: &str,
        loose: Loose,
        within: Option<&[DocId]>,
    ) -> (usize, Vec<DocId>) {
        let budget = Rows::of(usize::MAX);
        let charge = |n: usize| charge::Budget::work(&budget, n);
        let ids = ix.scored(query, loose, within, Some(&charge), Some(&budget));
        (budget.told.get(), ids.unwrap())
    }

    /// Held to a budget, a ranking is the one it is without: ids, order and
    /// scores to the bit, whatever the budget, so long as what it reads fits
    /// it. One row less and it is refused, within a turn of the bound.
    #[test]
    #[cfg(feature = "statements")]
    fn a_budget_changes_no_answer_and_refuses_what_is_past_it() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let vocab = near_words(&mut rng, 200);
        let mut ix = TextIndex::new(spec());
        for id in 1..=8_000u64 {
            let words: Vec<&str> = (0..3 + rng.upto(12))
                .map(|_| match rng.upto(10) < 6 {
                    true => vocab[rng.upto(3)].as_str(),
                    false => vocab[rng.upto(vocab.len())].as_str(),
                })
                .collect();
            ix.insert(id, &words.join(" "));
        }
        let mine: Vec<DocId> = (1..=8_000).filter(|d| d % 3 == 0).collect();
        let bits = |h: &[(DocId, f32)]| h.iter().map(|h| (h.0, h.1.to_bits())).collect::<Vec<_>>();
        let (mut fewer, mut turned) = (0, 0);
        for i in 0..200 {
            let words: Vec<&str> = (0..1 + rng.upto(5))
                .map(|_| match rng.upto(10) < 4 {
                    true => vocab[rng.upto(3)].as_str(),
                    false => vocab[rng.upto(vocab.len())].as_str(),
                })
                .collect();
            let query = words.join(" ");
            let loose = Loose {
                fuzzy: [0, 0, 1, 2][i % 4],
                prefix: i % 8 > 5,
            };
            let q = (query.as_str(), [1, 10, 50][i % 3], loose);
            // A scoped token's rows: what it reads and what BM25 counts.
            let within = (i % 5 == 0).then_some(mine.as_slice());
            let accept = |d: DocId| within.is_none_or(|w| w.binary_search(&d).is_ok());
            let free = ix.search_loose(q.0, q.1, accept, within, loose, FREE);
            let free = bits(&free.unwrap());
            let (read, hits) = held(&ix, q, accept, within, usize::MAX - 1);
            assert_eq!(free, bits(&hits.unwrap()), "{q:?}");
            let (every, _) = filtered(&ix, q.0, loose, within);
            assert!(read <= every, "{q:?}: {read} of {every}");
            fewer += (read * 2 < every) as usize;
            // Exactly what it read, the bound asked at every turn's end.
            let (_, hits) = held(&ix, q, accept, within, read);
            assert_eq!(free, bits(&hits.unwrap()), "{q:?}");
            if read == 0 {
                continue;
            }
            let (at, hits) = held(&ix, q, accept, within, read - 1);
            assert!(hits.is_none() && at == read, "{q:?}: {at} of {read}");
            // Far under it, it stops within a turn: at most `TURN`
            // documents, each read off every list it has at most, past what
            // is charged before the walk.
            let (at, hits) = held(&ix, q, accept, within, read / 8);
            assert!(hits.is_none() && at <= read, "{q:?}");
            turned += (at < read) as usize;
        }
        assert!(fewer > 40, "{fewer} pruned to less than half");
        assert!(turned > 40, "{turned} stopped before the walk's end");
    }

    /// The walk of a word every document holds, refused no further past the
    /// bound than a turn: the documents it looked at are counted by the
    /// filter each is asked.
    #[test]
    #[cfg(feature = "statements")]
    fn a_ranking_past_its_budget_stops_within_a_turn() {
        let mut ix = TextIndex::new(spec());
        for id in 1..=20_000u64 {
            ix.insert(id, "common");
        }
        let looked = std::cell::Cell::new(0);
        let accept = |_: DocId| {
            looked.set(looked.get() + 1);
            true
        };
        let q = ("common", 10, Loose::default());
        for rows in [0, 1, 1_023, 1_024, 5_000, 19_999] {
            looked.set(0);
            assert!(held(&ix, q, accept, None, rows).1.is_none(), "{rows}");
            let past = looked.get() - rows;
            assert!(past <= charge::TURN, "{rows}: {past} past");
        }
        looked.set(0);
        let (read, hits) = held(&ix, q, accept, None, 20_000);
        assert_eq!(
            (read, looked.get(), hits.unwrap().len()),
            (20_000, 20_000, 10)
        );
    }

    /// 1 600 words, each in ten documents no other of them is in.
    #[cfg(feature = "statements")]
    fn apart() -> TextIndex {
        let mut ix = TextIndex::new(spec());
        for id in 0..16_000u64 {
            ix.insert(id + 1, &format!("w{}", id % 1_600));
        }
        ix
    }

    /// What reading `query` is charged.
    #[cfg(feature = "statements")]
    fn reading(ix: &TextIndex, query: &str) -> usize {
        let budget = Rows::of(usize::MAX);
        ix.reading(query, Some(&budget)).unwrap();
        budget.told.get()
    }

    /// `n` words of [`apart`].
    #[cfg(feature = "statements")]
    fn asking(n: usize) -> String {
        let words: Vec<String> = (0..n).map(|i| format!("w{i}")).collect();
        words.join(" ")
    }

    /// A query of many words is charged the heads its walk looks at where
    /// they are more than the postings it reads: every document here is
    /// looked for at the head of every list, and one holds it. Under
    /// [`charge::WIDE`] lists nothing past the postings, and the answer is
    /// the unbudgeted one however many there are.
    #[test]
    #[cfg(feature = "statements")]
    fn a_wide_ranking_is_charged_the_heads_it_looks_at() {
        let ix = apart();
        for lists in [1, 25, 31, 32, 33, 64, 400, 1_600] {
            let q = asking(lists);
            let ask = (q.as_str(), 10, Loose::default());
            let (read, hits) = held(&ix, ask, |_| true, None, usize::MAX);
            assert_eq!(hits.unwrap(), ix.search(&q, 10, |_| true), "{lists}");
            let docs = 10 * lists;
            let heads = docs * lists / charge::HEADS;
            match lists <= charge::WIDE {
                true => assert_eq!(read, docs, "{lists}"),
                // Each turn's own share is a whole number of rows.
                false => assert!(
                    read <= heads && read + 1 + heads / 1_000 >= heads,
                    "{lists}: {read} of {heads}"
                ),
            }
        }
    }

    /// Past its budget a wide walk stops within a turn: `TURN` rows' worth
    /// of heads, or sixteen documents where those are more.
    #[test]
    #[cfg(feature = "statements")]
    fn a_wide_ranking_past_its_budget_stops_within_a_turn() {
        let ix = apart();
        let looked = std::cell::Cell::new(0);
        let accept = |_: DocId| {
            looked.set(looked.get() + 1);
            true
        };
        for lists in [32, 100, 1_600] {
            let q = asking(lists);
            let ask = (q.as_str(), 10, Loose::default());
            for rows in [0, 100, 10 * lists - 1] {
                looked.set(0);
                let (read, hits) = held(&ix, ask, accept, None, rows);
                assert!(hits.is_none(), "{lists}, {rows}");
                let turn = charge::TURN + lists;
                assert!(read <= rows + turn, "{lists}, {rows}: {read}");
                let heads = looked.get() * lists;
                assert!(
                    heads <= charge::HEADS * (rows + 2 * turn),
                    "{lists}, {rows}: {heads}"
                );
            }
        }
    }

    /// Wide queries of words that share documents, over a page that fills
    /// and prunes, read plainly and loosely, a scoped token's or not: held
    /// to a budget they are what they are without one, to the bit.
    #[test]
    #[cfg(feature = "statements")]
    fn a_budget_changes_no_wide_answer() {
        let mut rng = Rng(0x0BAD_5EED_0BAD_5EED);
        let vocab = near_words(&mut rng, 400);
        let mut ix = TextIndex::new(spec());
        for id in 1..=4_000u64 {
            let words: Vec<&str> = (0..2 + rng.upto(9))
                .map(|_| match rng.upto(10) < 3 {
                    true => vocab[rng.upto(3)].as_str(),
                    false => vocab[rng.upto(vocab.len())].as_str(),
                })
                .collect();
            ix.insert(id * 1_000, &words.join(" "));
        }
        let mine: Vec<DocId> = (1..=4_000)
            .filter(|d| d % 3 == 0)
            .map(|d| d * 1_000)
            .collect();
        let bits = |h: &[(DocId, f32)]| h.iter().map(|h| (h.0, h.1.to_bits())).collect::<Vec<_>>();
        for i in 0..60 {
            let words: Vec<&str> = (0..30 + rng.upto(170))
                .map(|_| vocab[rng.upto(vocab.len())].as_str())
                .collect();
            let query = words.join(" ");
            let loose = Loose {
                fuzzy: [0, 0, 1, 2][i % 4],
                prefix: i % 8 > 5,
            };
            let q = (query.as_str(), [1, 10, 50][i % 3], loose);
            let within = (i % 5 == 0).then_some(mine.as_slice());
            let accept = |d: DocId| within.is_none_or(|w| w.binary_search(&d).is_ok());
            let free = ix.search_loose(q.0, q.1, accept, within, loose, FREE);
            let free = bits(&free.unwrap());
            let (read, hits) = held(&ix, q, accept, within, usize::MAX);
            assert_eq!(free, bits(&hits.unwrap()), "{q:?}");
            // Two words as rare as each other stand in the order the query's
            // map hands them over, so the lookups differ a little by run.
            let (_, hits) = held(&ix, q, accept, within, read + read / 4);
            assert_eq!(free, bits(&hits.unwrap()), "{q:?}");
            assert!(held(&ix, q, accept, within, read / 2).1.is_none(), "{q:?}");
            let all = ix.scored(q.0, loose, within, FREE, IDLE).unwrap();
            assert_eq!(all, filtered(&ix, q.0, loose, within).1, "{q:?}");
        }
    }

    /// What reading a query takes before its lists are walked is told before
    /// it is read, of a short one as of a long: its text, a prefix index's
    /// terms and a second spelling with it, and read loosely each word's
    /// walk of the dictionary.
    #[test]
    #[cfg(feature = "statements")]
    fn what_reading_a_query_takes_is_told() {
        let words = |n: usize| {
            let w: Vec<String> = (0..n).map(|i| format!("absent{i:04}")).collect();
            w.join(" ")
        };
        let mut ix = apart();
        let plain = Loose::default();
        let one = Loose { fuzzy: 1, ..plain };
        for n in [1, 25, 1_000] {
            let q = words(n);
            let text = q.len() / 4;
            assert_eq!(reading(&ix, &q), text);
            // Of two edits a walk is 4 of the root of 1 600 words, of one 8
            // of the fourth root.
            for (loose, walk) in [(fuzzy(), 4 * 40), (one, 8 * 6)] {
                let all = text + n * walk;
                let (read, hits) = held(&ix, (&q, 10, loose), |_| true, None, usize::MAX);
                assert_eq!((read, hits), (all, Some(Vec::new())), "{n}");
                let (read, _) = filtered(&ix, &q, loose, None);
                assert_eq!(read, all, "{n}");
                let budget = Rows::of(usize::MAX);
                ix.loose_words(&q, loose, None, Some(&budget)).unwrap();
                assert_eq!(budget.told.get(), n * walk, "{n}");
            }
        }
        // Prefixes of 2 to 4 characters, and a spelling of its own.
        let (q, text) = (words(1_000), (1_000 * 11 - 1) / 4);
        ix.spec.prefix_min = 2;
        ix.spec.prefix_max = 4;
        assert_eq!(reading(&ix, &q), text * 4);
        ix.spec.accents = true;
        assert_eq!(reading(&ix, &q), text * 5);
        // The search says it first, whatever the index holds.
        let (read, hits) = held(&apart(), (&q, 10, fuzzy()), |_| true, None, text - 1);
        assert!(hits.is_none() && read == text, "{read}");
    }

    /// Reading a query loosely takes its words and no more, however many of
    /// them are distinct and however often one is repeated: past [`FEW`]
    /// distinct ones a word is found by its hash, never by a walk of them --
    /// twenty thousand words, then one letter thirteen million times, were
    /// 150 s -- and it reads what it read.
    #[test]
    fn a_repeated_word_is_looked_for_among_few() {
        use crate::maps::{COMPARED, FEW};
        let ix = TextIndex::new(spec());
        let (prefix, plain) = (true, Loose::default());
        for (distinct, repeats) in [
            (5, 0),
            (5, 1_000),
            (32, 1_000),
            (33, 1_000),
            (5_000, 50_000),
        ] {
            let mut q: Vec<String> = (0..distinct).map(|i| format!("word{i}")).collect();
            q.extend((0..repeats).map(|i| format!("word{}", i % 3)));
            q.push("a".into());
            q.extend((0..repeats).map(|_| "a".into()));
            let q = q.join(" ");
            for loose in [fuzzy(), Loose { prefix, ..plain }] {
                COMPARED.set(0);
                let read = ix.loose_read(&q, loose, None).unwrap();
                let (tokens, compared) = (distinct + 2 * repeats + 1, COMPARED.get());
                assert!(
                    compared <= tokens * FEW,
                    "{distinct}, {repeats}: {compared}"
                );
                // Past them no word is looked for so again.
                assert!(distinct <= FEW || compared <= FEW * FEW);
                // Each word once, in the order met, with how often it is held.
                assert_eq!((read.words.len(), read.last), (distinct + 1, distinct));
                for (i, (fold, word, count)) in read.words.iter().enumerate() {
                    let (w, n) = match i {
                        _ if i == distinct => ("a".to_string(), 1 + repeats),
                        0..3 => (format!("word{i}"), 1 + (repeats + 2 - i) / 3),
                        _ => (format!("word{i}"), 1),
                    };
                    assert_eq!(
                        (fold, word, *count),
                        (&w, &w, n as u32),
                        "{distinct}, {repeats}"
                    );
                }
            }
        }
    }

    /// A word typed with accents is asked of the rows a scoped token reads,
    /// down its whole list where none of them holds it so: charged of a
    /// query however short, each time it is read, and past the budget its
    /// lists are asked no further.
    #[test]
    #[cfg(feature = "statements")]
    fn a_spelling_no_row_read_holds_is_charged_its_asking() {
        let mut ix = TextIndex::new(TextIndexSpec {
            accents: true,
            ..spec()
        });
        for id in 1..=3_000u64 {
            ix.insert(id, "s\u{fc}tla\u{e7}");
        }
        ix.insert(3_001, "sutlac");
        let mine = [3_001];
        let plain = Loose::default();
        let a_row = charge::Asked::a_row(&mine);
        let word = "s\u{fc}tla\u{e7} ";
        let ask = |times: usize, loose: Loose, rows: usize| {
            let q = word.repeat(times);
            held(&ix, (&q, 10, loose), |d| d == 3_001, Some(&mine), rows)
        };
        for times in [1, 200] {
            // The word's list is asked each time the query holds it, and
            // the fold's is walked.
            let text = times * word.len() / 4 * 2;
            let asked = |times: usize| 3_000 * times / a_row;
            let (read, hits) = ask(times, plain, usize::MAX);
            assert_eq!(hits.unwrap().len(), 1);
            assert_eq!(read, text + asked(times) + 3_001, "{times}");
            let (all, ids) = filtered(&ix, &word.repeat(times), plain, Some(&mine));
            // The rows its words reach, its reader's or not.
            assert_eq!((all, ids.len()), (read, 3_001));
            // Read loosely it is read twice, and walks the dictionary; the
            // other spelling's list is walked too.
            let (read, hits) = ask(times, fuzzy(), usize::MAX);
            assert_eq!(hits.unwrap().len(), 1);
            assert_eq!(read, text + asked(2 * times) + 8 + 3_001, "{times}");
        }
        let (read, hits) = ask(200, plain, 5_000);
        assert!(hits.is_none() && read <= 5_000 + 1_024 / a_row, "{read}");
    }

    /// A filter's lists over ids far apart are laid end to end and sorted
    /// whenever they pass the documents the index holds, a sort a list once
    /// the first of them are every document: those past the first
    /// [`charge::WIDE`] are charged.
    #[test]
    #[cfg(feature = "statements")]
    fn a_wide_filter_is_charged_its_sorts() {
        let mut ix = TextIndex::new(spec());
        for id in 0..2_000u64 {
            let (a, b) = (id % 200, id / 10);
            ix.insert((id + 1) * 1_000, &format!("b{b} b{b} a{a}"));
        }
        let told = |n: usize| {
            let all: Vec<String> = (0..200).map(|i| format!("b{i}")).collect();
            let some: Vec<String> = (0..n).map(|i| format!("a{i}")).collect();
            let q = format!("{} {}", all.join(" "), some.join(" "));
            let plain = Loose::default();
            let (read, ids) = filtered(&ix, &q, plain, None);
            assert_eq!(ids.len(), 2_000);
            read - reading(&ix, &q)
        };
        // The rarest, `b`'s for the more of it a document holds, come first
        // and are every document; then each `a` is ten ids more.
        assert_eq!(told(32), 2_320);
        assert_eq!(told(200), 4_000 + (200 - 32) * (2_010 / 12));
    }

    #[test]
    fn ranks_by_bm25() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "the rust programming language");
        ix.insert(2, "rust rust rust and more rust");
        ix.insert(3, "python programming");
        let hits = ix.search("rust", 10, |_| true);
        // Document 2 says it four times in six words; it has to come first.
        assert_eq!(hits[0].0, 2);
        assert_eq!(hits.len(), 2);
        assert!(hits[0].1 > hits[1].1);
    }

    /// A word weighs one number on every target: `idf`'s bits, each pair of
    /// `n` rows and `df` holding the word one that Linux's `ln`, macOS's or
    /// both gave other bits than the browser module's for. Then what they
    /// decide: two words typed, one row holding the first as typed and the
    /// second a letter off, another the other way round, so that the two
    /// tie but for rounding. The first row was 2 in a page and 1 at a
    /// server on Linux or macOS.
    #[test]
    fn a_word_weighs_the_same_on_every_target() {
        for (n, df, bits) in [
            (3, 2, 0x3ef0_a452),
            (6, 5, 0x3e76_f32e),
            (10, 4, 0x3f64_d140),
            (12, 2, 0x3fd3_073e),
            (17, 17, 0x3ce6_c6bb),
            (18, 6, 0x3f89_4c2a),
            (44, 20, 0x3f49_46de),
            (65, 41, 0x3eed_8c54),
            (12_000, 83, 0x409e_f906),
            (1_000_000, 19, 0x412d_8584),
            (16_777_216, 2, 0x417b_8204),
        ] {
            assert_eq!(idf(n, df).to_bits(), bits, "{df} of {n} rows");
        }
        let mut ix = TextIndex::new(spec());
        for (id, text) in (1..).zip([
            "river stones",
            "rivers stone",
            "river other",
            "stone other",
            "river other",
            "stone other",
            "river other",
            "stone other",
            "stones other",
            "stones other",
        ]) {
            ix.insert(id, text);
        }
        let hits = ix.search_loose("river stone", 2, |_| true, None, fuzzy(), FREE);
        assert_eq!(hits.unwrap(), [(2, 1.6110363), (1, 1.6110361)]);
    }

    /// A word fewer rows hold never weighs less than one more hold, none
    /// weighs less than 0, and one weighs 0 only where every one of 2^23
    /// rows or more holds it, or all but every one: every `n` up to 600
    /// whole, and larger ones by a seed.
    #[test]
    fn a_rarer_word_never_weighs_less() {
        for n in 1..=600 {
            let mut was = f32::INFINITY;
            for df in 1..=n {
                let w = idf(n, df);
                assert!(0.0 < w && w <= was, "{df} of {n} rows weigh {w}");
                was = w;
            }
        }
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut nothing = 0;
        for i in 0..200_000 {
            let n = (1 << (9 + rng.upto(22))) + rng.upto(1 << 20);
            // Any number of them, or nearly all.
            let df = match i % 2 {
                0 => 1 + rng.upto(n - 1),
                _ => n - 1 - rng.upto(8),
            };
            let (w, more) = (idf(n, df), idf(n, df + 1));
            assert!(0.0 <= more && more <= w, "{df} of {n} rows weigh {w}");
            if w == 0.0 {
                assert!(n >= 1 << 23 && n - df <= n >> 22, "{df} of {n} rows");
                nothing += 1;
            }
        }
        assert!(nothing > 1_000, "{nothing}");
        assert_eq!(idf(1 << 23, 1 << 23), 0.0);
        assert!(idf((1 << 23) - 1, (1 << 23) - 1) > 0.0);
    }

    #[test]
    fn a_term_in_every_document_separates_nothing() {
        let mut ix = TextIndex::new(spec());
        for id in 1..=5 {
            ix.insert(id, "common term here");
        }
        // idf is ~0 for a term with df == n, so no document stands out; the
        // unsmoothed form would have gone negative here instead.
        let hits = ix.search("common", 10, |_| true);
        assert_eq!(hits.len(), 5);
        for (_, s) in &hits {
            assert!(*s >= 0.0 && *s < 0.2, "score {s} should be near zero");
        }
    }

    #[test]
    fn removal_restores_the_empty_state() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "alpha beta");
        ix.insert(2, "beta gamma");
        ix.remove(1, "alpha beta");
        assert_eq!(ix.len(), 1);
        assert!(ix.search("alpha", 10, |_| true).is_empty());
        assert_eq!(ix.search("beta", 10, |_| true)[0].0, 2);
        ix.remove(2, "beta gamma");
        assert!(ix.is_empty());
        assert_eq!(ix.terms(), 0, "the dictionary must not keep empty lists");
        assert_eq!(ix.total_terms, 0);
    }

    /// A dictionary past the split -- its terms in shards -- answers as the
    /// one map did: each term's documents, a term gone with its last one,
    /// the same ranking through a shrink, and empty again once cleared.
    #[test]
    fn a_dictionary_in_shards_answers_as_one_did() {
        let text = |d: u64| format!("t{d}a t{d}b t{}c shared", d / 2);
        let mut ix = TextIndex::new(spec());
        let n = 60_000u64;
        for d in 0..n {
            ix.insert(d, &text(d));
        }
        assert_eq!(ix.terms(), 2 * n as usize + n as usize / 2 + 1);
        for d in (0..n).step_by(97) {
            assert_eq!(matching(&ix, &format!("t{d}a")), [d]);
            assert_eq!(matching(&ix, &format!("t{}c", d / 2)), [d & !1, d | 1]);
        }
        for d in (0..n).step_by(3) {
            ix.remove(d, &text(d));
        }
        assert_eq!(matching(&ix, "t3a t4a t6b"), [4]);
        let pair = ix.search("t5c t9b", 10, |_| true);
        ix.shrink_to_fit();
        assert_eq!(ix.search("t5c t9b", 10, |_| true), pair);
        assert_eq!(ix.postings_count(), 4 * ix.len());
        ix.clear();
        assert_eq!((ix.terms(), ix.len()), (0, 0));
        ix.insert(1, "alpha");
        assert_eq!(matching(&ix, "alpha"), [1]);
    }

    /// A query whose lists hold many times the documents there are: the
    /// set is put together as the lists pass that count, and is still
    /// each document a term holds, ascending, once.
    #[test]
    fn a_set_whose_lists_pass_the_documents_is_each_once() {
        let mut ix = TextIndex::new(spec());
        // Document `d` holds `w<i>` where `d + i` is no multiple of 3:
        // each word two thirds of the 300, and 50 more holding none.
        for d in 0..300u64 {
            let words: Vec<String> = (0..40)
                .filter(|i| (d + i) % 3 != 0)
                .map(|i| format!("w{i}"))
                .collect();
            ix.insert(d, &words.join(" "));
        }
        for d in 300..350u64 {
            ix.insert(d, "other");
        }
        let every: Vec<String> = (0..40).map(|i| format!("w{i}")).collect();
        assert_eq!(
            matching(&ix, &every.join(" ")),
            (0..300).collect::<Vec<_>>()
        );
        // `w0`, `w3`, ...: those whose `d` is no multiple of 3, 14 lists
        // of 200 over 350 documents.
        let thirds: Vec<String> = (0..40).step_by(3).map(|i| format!("w{i}")).collect();
        let want: Vec<DocId> = (0..300).filter(|d| d % 3 != 0).collect();
        assert_eq!(matching(&ix, &thirds.join(" ")), want);
    }

    /// The set is one whichever way `ids_of` puts it together: lists dense
    /// over their span marked in a bitmap, lists sparse over it -- ids far
    /// apart, or few against the span -- laid end to end and sorted, one
    /// list copied. Each is the documents a word of the query holds,
    /// ascending, once.
    #[test]
    fn the_bitmap_and_the_sort_put_together_one_set() {
        // Document `i` holds `w<k>` where `k + 2` divides `i + k`: `w0`
        // half of them, `w9` one in eleven, some none.
        let holds = |i: u64, k: u64| (i + k).is_multiple_of(k + 2);
        let queries: [&[u64]; 5] = [
            &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
            &[9],
            &[8, 9],
            &[0, 9],
            &[3, 5, 7],
        ];
        // A gap of 1 or 3 puts every query of several words in the bitmap,
        // of 64 the ten words alone (400 words of bits, 800 ids), of 1 000
        // or 2^40 none.
        for gap in [1u64, 3, 64, 1_000, 1 << 40] {
            let mut ix = TextIndex::new(spec());
            for i in 0..400u64 {
                let words: Vec<String> = (0..10)
                    .filter(|&k| holds(i, k))
                    .map(|k| format!("w{k}"))
                    .collect();
                ix.insert(1 + i * gap, &format!("t {}", words.join(" ")));
            }
            for q in queries {
                let text: Vec<String> = q.iter().map(|k| format!("w{k}")).collect();
                let want: Vec<DocId> = (0..400u64)
                    .filter(|&i| q.iter().any(|&k| holds(i, k)))
                    .map(|i| 1 + i * gap)
                    .collect();
                assert_eq!(matching(&ix, &text.join(" ")), want, "gap {gap}, {q:?}");
            }
        }
    }

    /// The count `memory_bytes` reads is what the terms hold -- each
    /// shard's count of its lists their walk (`Terms::check`) -- through
    /// inserts, updates, removals and a shrink, and the index answers as
    /// one built afresh from the documents left.
    #[test]
    fn the_byte_count_is_the_walk_it_replaced() {
        let walked = |ix: &TextIndex| {
            ix.postings.check();
            ix.postings.bytes() + ix.lengths.bytes()
        };
        let mut ix = TextIndex::new(spec());
        let mut seed = 0x51ED_u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut docs: Vec<(DocId, String)> = Vec::new();
        for round in 0..2000u64 {
            let id = 1 + next() % 300;
            if let Some(at) = docs.iter().position(|d| d.0 == id) {
                let (_, old) = docs.remove(at);
                ix.remove(id, &old);
            }
            if round % 3 != 0 {
                let words: Vec<String> = (0..1 + next() % 6)
                    .map(|_| format!("w{}", next() % 40))
                    .collect();
                let text = words.join(" ");
                ix.insert(id, &text);
                docs.push((id, text));
            }
            assert_eq!(ix.memory_bytes(), walked(&ix), "round {round}");
        }
        ix.shrink_to_fit();
        assert_eq!(ix.memory_bytes(), walked(&ix));
        let mut fresh = TextIndex::new(spec());
        for (id, text) in &docs {
            fresh.insert(*id, text);
        }
        for q in ["w1", "w2 w3", "w7 w7 w30", "w39 w0 w12 w5"] {
            assert_eq!(ix.search(q, 50, |_| true), fresh.search(q, 50, |_| true));
            assert_eq!(matching(&ix, q), matching(&fresh, q));
        }
        assert_eq!(ix.postings_count(), fresh.postings_count());
        for (id, text) in docs {
            ix.remove(id, &text);
        }
        assert_eq!(ix.terms(), 0);
        ix.shrink_to_fit();
        assert_eq!(ix.memory_bytes(), walked(&ix));
        assert_eq!(ix.postings.bytes(), 0);
    }

    #[test]
    fn reindexing_a_document_replaces_its_terms() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "alpha beta");
        ix.remove(1, "alpha beta");
        ix.insert(1, "gamma delta");
        assert!(ix.search("alpha", 10, |_| true).is_empty());
        assert_eq!(ix.search("gamma", 10, |_| true)[0].0, 1);
        assert_eq!(ix.len(), 1);
    }

    #[test]
    fn the_filter_is_applied_during_the_merge() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "rust");
        ix.insert(2, "rust");
        ix.insert(3, "rust");
        let hits = ix.search("rust", 10, |d| d != 2);
        assert_eq!(hits.iter().map(|h| h.0).collect::<Vec<_>>(), [1, 3]);
    }

    #[test]
    fn top_k_keeps_the_best_and_is_deterministic() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "rust rust rust");
        ix.insert(2, "rust rust");
        ix.insert(3, "rust");
        ix.insert(4, "rust");
        let hits = ix.search("rust", 2, |_| true);
        assert_eq!(hits.iter().map(|h| h.0).collect::<Vec<_>>(), [1, 2]);
        // Documents 3 and 4 score identically; ties must resolve on the id.
        let all = ix.search("rust", 4, |_| true);
        assert_eq!(all[2].0, 3);
        assert_eq!(all[3].0, 4);
    }

    #[test]
    fn out_of_order_inserts_keep_the_postings_sorted() {
        let mut ix = TextIndex::new(spec());
        for id in [9u64, 3, 7, 1, 5] {
            ix.insert(id, "term");
        }
        let list = ix.postings.get("term").unwrap();
        assert!(list.docs.windows(2).all(|w| w[0] < w[1]), "{:?}", list.docs);
    }

    #[test]
    fn repeated_query_terms_do_not_change_the_ranking() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "alpha beta beta");
        ix.insert(2, "alpha alpha beta");
        let once = ix.search("alpha beta", 10, |_| true);
        let twice = ix.search("alpha alpha beta beta", 10, |_| true);
        assert_eq!(
            once.iter().map(|h| h.0).collect::<Vec<_>>(),
            twice.iter().map(|h| h.0).collect::<Vec<_>>()
        );
    }

    fn fuzzy() -> Loose {
        Loose {
            fuzzy: 2,
            prefix: false,
        }
    }

    fn ids(hits: &[(DocId, f32)]) -> Vec<DocId> {
        hits.iter().map(|h| h.0).collect()
    }

    /// Words over five letters, five to eleven of them, each a third of the
    /// time a typo of one before it and a third that one with letters
    /// after: many are an edit or two from another, and many begin another.
    fn near_words(rng: &mut Rng, n: usize) -> Vec<String> {
        let mut out: Vec<String> = Vec::with_capacity(n);
        while out.len() < n {
            let w = match (out.is_empty(), rng.upto(3)) {
                (false, 0) => {
                    let w = out[rng.upto(out.len())].clone();
                    misspelt(rng, &w)
                }
                (false, 1) => {
                    let mut w = out[rng.upto(out.len())].clone();
                    w.extend((0..1 + rng.upto(3)).map(|_| b"abcde"[rng.upto(5)] as char));
                    w
                }
                _ => {
                    let len = 5 + rng.upto(7);
                    (0..len).map(|_| b"abcde"[rng.upto(5)] as char).collect()
                }
            };
            if !out.contains(&w) {
                out.push(w);
            }
        }
        out
    }

    /// A word with a typo at one place past the first: a letter dropped,
    /// doubled, changed, or swapped with the next.
    fn misspelt(rng: &mut Rng, w: &str) -> String {
        let mut c: Vec<char> = w.chars().collect();
        let at = 1 + rng.upto(c.len() - 1);
        match rng.upto(4) {
            0 => {
                c.remove(at);
            }
            1 => c.insert(at, c[at]),
            2 => c[at] = b"abcde"[rng.upto(5)] as char,
            _ if at + 1 < c.len() => c.swap(at, at + 1),
            _ => {}
        }
        c.into_iter().collect()
    }

    /// A word misspelt finds the documents holding it; a word begun finds
    /// the documents holding what it begins; plain, neither does.
    #[test]
    fn a_typo_and_a_word_begun_find_the_word() {
        let mut ix = TextIndex::new(spec());
        ix.insert(1, "a database of documents");
        ix.insert(2, "databases and their indexes");
        ix.insert(3, "nothing to see");
        let begun = Loose {
            fuzzy: 0,
            prefix: true,
        };
        let loose =
            |q: &str, l: Loose| ids(&ix.search_loose(q, 10, |_| true, None, l, FREE).unwrap());
        assert!(ix.search("databse", 10, |_| true).is_empty());
        // Seven letters take one edit: `databases` is two away.
        assert_eq!(loose("databse", fuzzy()), [1]);
        assert_eq!(loose("databasse", fuzzy()), [1, 2], "nine letters take two");
        assert_eq!(loose("datab", begun), [1, 2]);
        assert_eq!(loose("indexes datab", begun), [2, 1]);
        // Only the last word is a prefix.
        assert_eq!(loose("datab nothing", begun), [3]);
        // A word under five letters takes no edit; a typo in the first
        // letter counts two.
        assert!(loose("seee", fuzzy()).is_empty());
        let one = Loose {
            fuzzy: 1,
            prefix: false,
        };
        assert!(loose("tatabases", one).is_empty());
        assert_eq!(
            loose("tatabases", fuzzy()),
            [2],
            "two edits from nine letters"
        );
        // A misspelt word begun.
        let both = Loose {
            fuzzy: 2,
            prefix: true,
        };
        assert_eq!(loose("datbas", both), [1, 2]);
        assert_eq!(
            ix.scored("databasse", fuzzy(), None, FREE, IDLE).unwrap(),
            [1, 2]
        );
        let mut words = ix
            .loose_words("databasse indexes", fuzzy(), None, IDLE)
            .unwrap();
        words.sort_unstable();
        assert_eq!(words, ["database", "databases"]);
    }

    /// For a one-word query, every document holding the word as typed
    /// ranks above every document holding only a variant of it, however
    /// often and in however short a document -- over generated corpora,
    /// with `fuzzy`, `prefix` and both.
    #[test]
    fn a_word_as_typed_outranks_its_variants() {
        let mut checked = 0;
        for seed in 1..=60u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let n = 40 + rng.upto(80);
            let vocab = near_words(&mut rng, n);
            let mut ix = TextIndex::new(spec());
            let mut docs: Vec<Vec<&str>> = Vec::new();
            for id in 0..(30 + rng.upto(200)) as u64 {
                let len = 1 + rng.upto(40);
                let words: Vec<&str> = (0..len)
                    .map(|_| vocab[rng.upto(vocab.len())].as_str())
                    .collect();
                ix.insert(id, &words.join(" "));
                docs.push(words);
            }
            for _ in 0..20 {
                let w = &vocab[rng.upto(vocab.len())];
                let loose = Loose {
                    fuzzy: [0, 1, 2][rng.upto(3)],
                    prefix: rng.upto(2) == 0,
                };
                // Sometimes the word itself, sometimes a typo no document
                // may hold, sometimes a word begun.
                let q = match rng.upto(3) {
                    0 => w.clone(),
                    1 => misspelt(&mut rng, w),
                    _ => w.chars().take(2 + rng.upto(w.len() - 1)).collect(),
                };
                let hits = ix
                    .search_loose(&q, 1_000, |_| true, None, loose, FREE)
                    .unwrap();
                let holds = |d: DocId| docs[d as usize].contains(&q.as_str());
                let first_variant = hits.iter().position(|h| !holds(h.0)).unwrap_or(hits.len());
                assert!(
                    hits[first_variant..].iter().all(|h| !holds(h.0)),
                    "seed {seed} {q:?} {loose:?}: {hits:?}"
                );
                if first_variant > 0 && first_variant < hits.len() {
                    assert!(hits[first_variant - 1].1 > hits[first_variant].1);
                    checked += 1;
                }
                // And every document holding it is found.
                let n = (0..docs.len() as DocId).filter(|&d| holds(d)).count();
                assert_eq!(first_variant, n, "seed {seed} {q:?}");
            }
        }
        assert!(checked > 100, "{checked}");
    }

    /// MaxScore over a loose query's cursors -- the variants' unions among
    /// them -- returns what the exhaustive walk over the same cursors does.
    #[test]
    fn pruning_never_changes_a_loose_answer() {
        let mut queries = 0;
        for seed in 1..=120u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let n = 30 + rng.upto(120);
            let vocab = near_words(&mut rng, n);
            let mut ix = TextIndex::new(at_an_end(seed));
            for id in 1..=(40 + rng.upto(160)) as u64 {
                let len = 3 + rng.upto(25);
                let words: Vec<&str> = (0..len)
                    .map(|_| match rng.upto(10) < 5 {
                        true => vocab[rng.upto(3)].as_str(),
                        false => vocab[rng.upto(vocab.len())].as_str(),
                    })
                    .collect();
                ix.insert(id, &words.join(" "));
            }
            for _ in 0..20 {
                let qlen = 1 + rng.upto(4);
                let q: Vec<String> = (0..qlen)
                    .map(|_| {
                        let w = &vocab[rng.upto(vocab.len())];
                        match rng.upto(3) {
                            0 => w.clone(),
                            1 => misspelt(&mut rng, w),
                            _ => w.chars().take(3).collect(),
                        }
                    })
                    .collect();
                let query = q.join(" ");
                let loose = Loose {
                    fuzzy: [0, 1, 2][rng.upto(3)],
                    prefix: rng.upto(2) == 0,
                };
                for k in [1usize, 3, 10, 50] {
                    let odd = rng.upto(4) == 0;
                    let accept = |d: DocId| !odd || d.is_multiple_of(2);
                    let want = ix.search_loose_unpruned(&query, k, accept, loose);
                    let got = ix
                        .search_loose(&query, k, accept, None, loose, FREE)
                        .unwrap();
                    assert_eq!(
                        ids(&want),
                        ids(&got),
                        "seed {seed} k {k} {query:?} {loose:?}"
                    );
                    for (w, g) in want.iter().zip(&got) {
                        assert!((w.1 - g.1).abs() <= 1e-5 * w.1.abs().max(1.0));
                    }
                    queries += !want.is_empty() as usize;
                }
            }
        }
        assert!(queries > 5_000, "{queries}");
    }

    /// Past the bound a word is refused, never read as some of what it
    /// reaches.
    #[test]
    fn a_word_reaching_too_many_is_refused() {
        let mut ix = TextIndex::new(spec());
        for i in 0..MAX_EXPANSIONS as u64 {
            ix.insert(i, &format!("pre{i}"));
        }
        let prefix = Loose {
            fuzzy: 0,
            prefix: true,
        };
        let hits = ix
            .search_loose("pre", 5, |_| true, None, prefix, FREE)
            .unwrap();
        assert_eq!(hits.len(), 5);
        ix.insert(MAX_EXPANSIONS as u64, "prez");
        let e = ix
            .search_loose("pre", 5, |_| true, None, prefix, FREE)
            .unwrap_err();
        assert!(e.to_string().contains("refused rather than cut"), "{e}");
        assert!(ix.scored("pre", prefix, None, FREE, IDLE).is_err());
        assert!(ix
            .search_loose("pre1", 5, |_| true, None, prefix, FREE)
            .is_ok());
    }

    /// A loose score is made of the rows there are and of nothing else. An
    /// index that lived through writes -- rows of hundreds of words, and of
    /// one word dozens of times, among them, written over and deleted --
    /// answers to the bit what one built from the rows as they stand does;
    /// held to some of them (`within`), what one of those alone does. Both
    /// numbers a word's variants are scaled by were only ever raised.
    #[test]
    fn a_loose_score_is_the_one_a_fresh_index_gives() {
        let (mut answered, mut held) = (0, 0);
        for seed in 1..=32u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let words = 6 + rng.upto(40);
            let vocab = near_words(&mut rng, words);
            let text = |rng: &mut Rng| {
                let (n, often) = match rng.upto(12) {
                    0 => (150 + rng.upto(300), 1),
                    1 => (1 + rng.upto(3), 5 + rng.upto(60)),
                    _ => (1 + rng.upto(8), 1 + rng.upto(2)),
                };
                (0..n)
                    .map(|_| format!("{} ", vocab[rng.upto(vocab.len())]).repeat(often))
                    .collect::<String>()
            };
            // One in sixteen with lists of hundreds of rows.
            let many = seed % 16 == 0;
            let rows = if many { 1_200 } else { 2 + rng.upto(40) } as DocId;
            let mut ix = TextIndex::new(spec());
            let mut docs = std::collections::BTreeMap::new();
            for id in 1..=rows {
                let t = text(&mut rng);
                ix.insert(id, &t);
                docs.insert(id, t);
            }
            for round in 0..if many { 2 } else { 16 } {
                for _ in 0..rng.upto(5) {
                    // The longest as often as any other.
                    let longest = docs.iter().max_by_key(|(_, t)| t.len());
                    let id = match (longest, rng.upto(3)) {
                        (Some((&id, _)), 0) => id,
                        _ => 1 + rng.upto(rows as usize + 5) as DocId,
                    };
                    if let Some(old) = docs.remove(&id) {
                        ix.remove(id, &old);
                    }
                    if rng.upto(2) == 0 {
                        let t = text(&mut rng);
                        ix.insert(id, &t);
                        docs.insert(id, t);
                    }
                }
                let some: Option<Vec<DocId>> = (rng.upto(3) == 0).then(|| {
                    let mut ids: Vec<DocId> = docs.keys().copied().collect();
                    ids.retain(|_| rng.upto(3) == 0);
                    ids
                });
                let mut fresh = TextIndex::new(spec());
                for (&id, t) in &docs {
                    if some.as_ref().is_none_or(|s| s.binary_search(&id).is_ok()) {
                        fresh.insert(id, t);
                    }
                }
                for _ in 0..6 {
                    let q: Vec<String> = (0..1 + rng.upto(3))
                        .map(|_| {
                            let w = vocab[rng.upto(vocab.len())].clone();
                            match rng.upto(4) {
                                0 => misspelt(&mut rng, &w),
                                1 => w.chars().take(4).collect(),
                                _ => w,
                            }
                        })
                        .collect();
                    let loose = Loose {
                        fuzzy: [0, 1, 2][rng.upto(3)],
                        prefix: rng.upto(2) == 0,
                    };
                    let bits = |ix: &TextIndex, some: Option<&[DocId]>| {
                        let mine = |d| some.is_none_or(|s| s.binary_search(&d).is_ok());
                        ix.search_loose(&q.join(" "), 20, mine, some, loose, FREE)
                            .unwrap()
                            .into_iter()
                            .map(|(d, s)| (d, s.to_bits(), s))
                            .collect::<Vec<_>>()
                    };
                    let (got, want) = (bits(&ix, some.as_deref()), bits(&fresh, None));
                    assert_eq!(got, want, "seed {seed} round {round} {q:?} {loose:?}");
                    answered += usize::from(!got.is_empty());
                    held += usize::from(!got.is_empty() && some.is_some());
                }
                // Known, the longest is the one there is, and so many.
                if let Some(l) = ix.longest.get() {
                    let real = Longest::of(&ix.lengths);
                    assert_eq!((l.terms, l.docs), (real.terms, real.docs));
                }
            }
        }
        assert!(answered > 1_500 && held > 400, "{answered} {held}");
    }

    /// The longest document is looked for by the first loose `match` that
    /// needs it and by no write, kept up by the writes, and looked for again
    /// only once the last one as long as it has gone.
    #[test]
    fn the_longest_document_is_looked_for_once_the_last_as_long_has_gone() {
        let mut ix = TextIndex::new(spec());
        let near = |ix: &TextIndex| {
            ix.search_loose("harbor", 5, |_| true, None, fuzzy(), FREE)
                .unwrap();
        };
        ix.insert(1, "harbor lights");
        ix.insert(2, "harbour");
        assert!(ix.longest.get().is_none(), "no write looks");
        near(&ix);
        let known = |ix: &TextIndex| ix.longest.get().map(|l| (l.terms, l.docs));
        assert_eq!(known(&ix), Some((2, 1)));
        ix.insert(3, "one two three four");
        ix.insert(4, "one two three four");
        assert_eq!(known(&ix), Some((4, 2)));
        // Written over, a row counts as it is now.
        ix.remove(4, "one two three four");
        ix.insert(4, "one two three four five");
        assert_eq!(known(&ix), Some((5, 1)));
        ix.remove(2, "harbour");
        assert_eq!(known(&ix), Some((5, 1)));
        ix.remove(4, "one two three four five");
        assert_eq!(known(&ix), None);
        ix.insert(5, "harbour");
        assert_eq!(known(&ix), None);
        near(&ix);
        assert_eq!(known(&ix), Some((4, 1)));
    }

    /// The sorted words, once a loose `match` has made them, are kept up
    /// by the writes: an index written to after it answers as one built
    /// from the documents as they stand.
    #[test]
    fn the_words_are_kept_up_by_the_writes() {
        for seed in 1..=30u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let vocab = near_words(&mut rng, 200);
            let text = |rng: &mut Rng| {
                (0..1 + rng.upto(6))
                    .map(|_| vocab[rng.upto(vocab.len())].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let mut ix = TextIndex::new(spec());
            let mut docs: Vec<(DocId, String)> = Vec::new();
            for id in 0..50 {
                let t = text(&mut rng);
                ix.insert(id, &t);
                docs.push((id, t));
            }
            ix.search_loose("abcde", 10, |_| true, None, fuzzy(), FREE)
                .unwrap();
            for round in 0..300u64 {
                let at = rng.upto(docs.len());
                if rng.upto(3) == 0 {
                    let (id, old) = docs.remove(at);
                    ix.remove(id, &old);
                } else {
                    let t = text(&mut rng);
                    ix.insert(1_000 + round, &t);
                    docs.push((1_000 + round, t));
                }
            }
            let mut fresh = TextIndex::new(spec());
            for (id, t) in &docs {
                fresh.insert(*id, t);
            }
            assert_eq!(
                ix.dictionary().len(),
                fresh.dictionary().len(),
                "seed {seed}"
            );
            let both = Loose {
                fuzzy: 1,
                prefix: true,
            };
            for _ in 0..20 {
                let w = &vocab[rng.upto(vocab.len())];
                let q = misspelt(&mut rng, w);
                for loose in [fuzzy(), both] {
                    let mut a = ix.loose_words(&q, loose, None, IDLE).unwrap();
                    let mut b = fresh.loose_words(&q, loose, None, IDLE).unwrap();
                    a.sort_unstable();
                    b.sort_unstable();
                    assert_eq!(a, b, "seed {seed} {q:?}");
                }
            }
        }
    }

    /// Documents in and out of a few words, the index emptied of them over
    /// and over and filled again, a loose read between every two writes:
    /// after each, the sorted words are what a build from the index's own
    /// words sorts, and a `fuzzy`, a `prefix` and both find the words and
    /// rows an index built from the documents finds. Sorted first over no
    /// words, or once the first is in. The first word in once every one
    /// had gone panicked (`fuzzy::Dictionary::add`).
    #[test]
    fn the_words_kept_up_through_an_empty_index_are_a_fresh_build() {
        let mut emptied = 0;
        for seed in 1..=30u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let n = 1 + rng.upto(12);
            let vocab = near_words(&mut rng, n);
            let text = |rng: &mut Rng| {
                (0..1 + rng.upto(3))
                    .map(|_| vocab[rng.upto(vocab.len())].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let mut ix = TextIndex::new(spec());
            if seed % 2 == 0 {
                ix.loose_words("abcde", fuzzy(), None, IDLE).unwrap();
                assert!(ix.words.get().is_some_and(Dictionary::is_empty));
            }
            let mut docs: Vec<(DocId, String)> = Vec::new();
            let prefix = Loose {
                fuzzy: 0,
                prefix: true,
            };
            let both = Loose {
                fuzzy: 1,
                prefix: true,
            };
            for step in 0..150u64 {
                // Out more often than in once one is: emptied often.
                if !docs.is_empty() && rng.upto(5) < 2 + docs.len().min(2) {
                    let (id, old) = docs.swap_remove(rng.upto(docs.len()));
                    ix.remove(id, &old);
                } else {
                    let t = text(&mut rng);
                    ix.insert(step, &t);
                    docs.push((step, t));
                }
                let at = format!("seed {seed} step {step}");
                if let Some(kept) = ix.words.get() {
                    let built = Dictionary::of_bytes(ix.postings.words());
                    assert_eq!(kept.sound(), built.sound(), "{at}");
                    emptied += usize::from(kept.is_empty());
                }
                let mut fresh = TextIndex::new(spec());
                for (id, t) in &docs {
                    fresh.insert(*id, t);
                }
                let w = &vocab[rng.upto(vocab.len())];
                let typo = misspelt(&mut rng, w);
                let begun = w.get(..1 + rng.upto(w.len())).unwrap();
                for (q, loose) in [(&typo[..], fuzzy()), (begun, prefix), (begun, both)] {
                    let mut a = ix.loose_words(q, loose, None, IDLE).unwrap();
                    let mut b = fresh.loose_words(q, loose, None, IDLE).unwrap();
                    a.sort_unstable();
                    b.sort_unstable();
                    assert_eq!(a, b, "{at} {q:?}");
                    let rows = ix.scored(q, loose, None, FREE, IDLE).unwrap();
                    assert_eq!(
                        rows,
                        fresh.scored(q, loose, None, FREE, IDLE).unwrap(),
                        "{at} {q:?}"
                    );
                }
            }
        }
        // Not a test of nothing: the sorted words were emptied, and then
        // written to, many times.
        assert!(emptied > 100, "emptied {emptied}");
    }
}
