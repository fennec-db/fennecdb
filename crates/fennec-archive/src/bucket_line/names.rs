//! The keys of a line in a bucket, under its prefix: what each names, read
//! strictly and written back as it was read
//! (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! ```text
//! fennec-line                                  the line: its id, sealed or not
//! began                                        when its first image was taken
//! gen/<g:010>.claim                            the claim of generation g
//! gen/<g:010>.want                             a starting server asks g to hand over
//! gen/<g:010>.start                            where g's writes begin
//! gen/<g:010>.end                              where g stopped
//! lease/<g:010>/<9999999999-n:010>             renewal slot n of g, numbered down
//! history.g<g:010>.<n:06>                      g's n-th history
//! image-<seq:020>-<time:013>.g<g:010>.fennec   an image, as a directory's
//! writes-<first:020>.g<g:010>.log              a segment, put whole
//! roll-<first:020>-<last:020>.g<g:010>.log     the segments first..last as one
//! presence-<n:010>.g<g:010>                    a tenant's line's n-th note of the node's word
//! ```
//!
//! A tenant's line under a node's root holds the same keys, and its notes
//! (`presence-`): the root's own keys are `root`'s.
//!
//! A key from a listing is a bucket's bytes: a number is all digits, as
//! wide as written, in its range, checked; the generation's suffix exact;
//! a rollup's `first <= last`. What a key names is written back to the
//! same key ([`Name::key`]), and the name a fetched object takes in a
//! scratch directory is derived from the numbers, never from the key's
//! text ([`Name::local`]).
//!
//! **No key is a proper prefix of another.** R2 lists a key as if it ended
//! with a byte between `9` and `:` (measured 14 December 2026,
//! [`fennec_http::objects::Order`]): a key that another begins with comes after
//! it where the longer one's next byte is at or below `9` -- `.`, `/`, a
//! digit. A line whose claim was `gen/<g>` beside `gen/<g>.start` and
//! `gen/<g>.end` was listed by R2 as `.end`, `.start`, then the claim, out
//! of byte order, which the client refuses (`fennec-bucket`'s
//! `xml::list_page`), and a server waited on `gen/` for good. So every key
//! ends in a fixed-width number or in a word after one that begins no
//! other, the claim `.claim` beside `.want`, `.start` and `.end`, and the
//! forms begin with letters of their own: wherever no key is a proper
//! prefix of another, R2's order is byte order
//! (`tests::no_key_is_a_proper_prefix_of_another`). A form a line gains
//! keeps that.

#![deny(clippy::arithmetic_side_effects)]

/// The line's own record.
pub const LINE: &str = "fennec-line";
/// When the line's first image was taken, as a directory's `began`.
pub const BEGAN: &str = "began";
/// Where the generations' records are listed.
pub const GENS: &str = "gen/";
/// Where the renewal slots are, a prefix a generation.
pub const LEASES: &str = "lease/";
pub const IMAGES: &str = "image-";
pub const SEGMENTS: &str = "writes-";
pub const ROLLUPS: &str = "roll-";
pub const HISTORIES: &str = "history.g";
/// A tenant's line's notes of what the node said of it.
pub const NOTES: &str = "presence-";

/// The most a generation's number or a slot's may be: ten digits.
pub const NUMBER_MOST: u64 = 9_999_999_999;
/// The most an image's time may be: thirteen digits of milliseconds, the
/// year 2286.
pub const TIME_MOST: u64 = 9_999_999_999_999;
/// The most a history's number within its generation may be.
pub const HISTORY_MOST: u64 = 999_999;

/// What a key of a line names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Name {
    Line,
    Began,
    Claim(u64),
    Want(u64),
    Start(u64),
    End(u64),
    /// Renewal slot `n` (from 1; the claim is slot 0) of generation `gen`.
    Slot {
        gen: u64,
        n: u64,
    },
    History {
        gen: u64,
        n: u64,
    },
    Image {
        seq: u64,
        time: u64,
        gen: u64,
    },
    Segment {
        first: u64,
        gen: u64,
    },
    Rollup {
        first: u64,
        last: u64,
        gen: u64,
    },
    /// A tenant's line's `n`-th note (from 1), put by generation `gen` of
    /// its root.
    Presence {
        n: u64,
        gen: u64,
    },
}

/// The digits of `s`, exactly `width` of them, as a number of at most
/// `most`.
fn number(s: &str, width: usize, most: u64) -> Option<u64> {
    if s.len() != width || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().filter(|&n| n <= most)
}

/// A generation's number, ten digits, from 1.
fn generation(s: &str) -> Option<u64> {
    number(s, 10, NUMBER_MOST).filter(|&g| g >= 1)
}

/// `<rest>.g<g:010><suffix>` split: `rest` and the generation.
fn with_gen<'a>(s: &'a str, suffix: &str) -> Option<(&'a str, u64)> {
    let s = s.strip_suffix(suffix)?;
    let (rest, g) = s.rsplit_once(".g")?;
    Some((rest, generation(g)?))
}

impl Name {
    /// The key it is written under, below the line's prefix.
    pub fn key(&self) -> String {
        match *self {
            Name::Line => LINE.to_string(),
            Name::Began => BEGAN.to_string(),
            Name::Claim(g) => format!("{GENS}{g:010}.claim"),
            Name::Want(g) => format!("{GENS}{g:010}.want"),
            Name::Start(g) => format!("{GENS}{g:010}.start"),
            Name::End(g) => format!("{GENS}{g:010}.end"),
            Name::Slot { gen, n } => {
                format!("{}{gen:010}/{:010}", LEASES, NUMBER_MOST.saturating_sub(n))
            }
            Name::History { gen, n } => format!("{HISTORIES}{gen:010}.{n:06}"),
            Name::Image { seq, time, gen } => {
                format!("{IMAGES}{seq:020}-{time:013}.g{gen:010}.fennec")
            }
            Name::Segment { first, gen } => format!("{SEGMENTS}{first:020}.g{gen:010}.log"),
            Name::Rollup { first, last, gen } => {
                format!("{ROLLUPS}{first:020}-{last:020}.g{gen:010}.log")
            }
            Name::Presence { n, gen } => format!("{NOTES}{n:010}.g{gen:010}"),
        }
    }

    /// What `key` names, or `None` where it names nothing of a line: a
    /// number not all digits, not as wide as written or out of its range,
    /// a generation 0, a slot 0, a rollup ending before it begins.
    pub fn parse(key: &str) -> Option<Name> {
        if key == LINE {
            return Some(Name::Line);
        }
        if key == BEGAN {
            return Some(Name::Began);
        }
        if let Some(rest) = key.strip_prefix(GENS) {
            let (g, what) = rest.split_once('.')?;
            let g = generation(g)?;
            return match what {
                "claim" => Some(Name::Claim(g)),
                "want" => Some(Name::Want(g)),
                "start" => Some(Name::Start(g)),
                "end" => Some(Name::End(g)),
                _ => None,
            };
        }
        if let Some(rest) = key.strip_prefix(LEASES) {
            let (g, down) = rest.split_once('/')?;
            let gen = generation(g)?;
            let down = number(down, 10, NUMBER_MOST)?;
            let n = NUMBER_MOST.checked_sub(down)?;
            return (n >= 1).then_some(Name::Slot { gen, n });
        }
        if let Some(rest) = key.strip_prefix(HISTORIES) {
            let (g, n) = rest.split_once('.')?;
            let gen = generation(g)?;
            let n = number(n, 6, HISTORY_MOST).filter(|&n| n >= 1)?;
            return Some(Name::History { gen, n });
        }
        if let Some(rest) = key.strip_prefix(IMAGES) {
            let (rest, gen) = with_gen(rest, ".fennec")?;
            let (seq, time) = rest.split_once('-')?;
            return Some(Name::Image {
                seq: number(seq, 20, u64::MAX)?,
                time: number(time, 13, TIME_MOST)?,
                gen,
            });
        }
        if let Some(rest) = key.strip_prefix(SEGMENTS) {
            let (first, gen) = with_gen(rest, ".log")?;
            let first = number(first, 20, u64::MAX).filter(|&f| f >= 1)?;
            return Some(Name::Segment { first, gen });
        }
        if let Some(rest) = key.strip_prefix(ROLLUPS) {
            let (rest, gen) = with_gen(rest, ".log")?;
            let (first, last) = rest.split_once('-')?;
            let first = number(first, 20, u64::MAX).filter(|&f| f >= 1)?;
            let last = number(last, 20, u64::MAX).filter(|&l| l >= first)?;
            return Some(Name::Rollup { first, last, gen });
        }
        if let Some(rest) = key.strip_prefix(NOTES) {
            let (n, gen) = with_gen(rest, "")?;
            let n = number(n, 10, NUMBER_MOST).filter(|&n| n >= 1)?;
            return Some(Name::Presence { n, gen });
        }
        None
    }

    /// The generation it is of, where it is of one.
    pub fn gen(&self) -> Option<u64> {
        match *self {
            Name::Line | Name::Began => None,
            Name::Claim(g) | Name::Want(g) | Name::Start(g) | Name::End(g) => Some(g),
            Name::Slot { gen, .. }
            | Name::History { gen, .. }
            | Name::Image { gen, .. }
            | Name::Segment { gen, .. }
            | Name::Rollup { gen, .. }
            | Name::Presence { gen, .. } => Some(gen),
        }
    }

    /// Its name in a directory archive, which a restore fetches it to:
    /// made from its numbers alone, so that no key reaches a path outside
    /// the scratch directory. A rollup is a segment from its first change.
    /// `None` for the fence's records, which no directory holds.
    pub fn local(&self) -> Option<String> {
        match *self {
            Name::Began => Some("began".into()),
            Name::History { .. } => Some("history".into()),
            Name::Image { seq, time, .. } => Some(format!("image-{seq:020}-{time:013}.fennec")),
            Name::Segment { first, .. } | Name::Rollup { first, .. } => {
                Some(format!("writes-{first:020}.log"))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_reads_back_from_its_key() {
        let names = [
            Name::Line,
            Name::Began,
            Name::Claim(1),
            Name::Want(NUMBER_MOST),
            Name::Start(42),
            Name::End(7),
            Name::Slot { gen: 3, n: 1 },
            Name::Slot {
                gen: 3,
                n: NUMBER_MOST,
            },
            Name::History { gen: 2, n: 1 },
            Name::Image {
                seq: u64::MAX,
                time: TIME_MOST,
                gen: 9,
            },
            Name::Image {
                seq: 0,
                time: 0,
                gen: 1,
            },
            Name::Segment { first: 1, gen: 1 },
            Name::Rollup {
                first: 5,
                last: 5,
                gen: 1,
            },
            Name::Presence { n: 1, gen: 1 },
            Name::Presence {
                n: NUMBER_MOST,
                gen: NUMBER_MOST,
            },
        ];
        for n in names {
            assert_eq!(Name::parse(&n.key()), Some(n), "{}", n.key());
        }
    }

    #[test]
    fn a_slot_numbered_down_sorts_newest_first() {
        let older = Name::Slot { gen: 1, n: 7 }.key();
        let newer = Name::Slot { gen: 1, n: 8 }.key();
        assert!(newer < older, "{newer} {older}");
        assert_eq!(newer, "lease/0000000001/9999999991");
    }

    #[test]
    fn a_key_out_of_its_shape_names_nothing() {
        for key in [
            "gen/0000000000.claim",
            // The claim as the line's first layout wrote it: a proper
            // prefix of its generation's records.
            "gen/0000000001",
            "gen/000000001.claim",
            "gen/00000000001.claim",
            "gen/0000000001.wants",
            "gen/0000000001.claim.x",
            "gen/+000000001.claim",
            "lease/0000000001/9999999999",
            "lease/0000000001/99999999999",
            "lease/0000000001/-000000001",
            "history.g0000000001.000000",
            "history.g0000000001.1",
            "image-00000000000000000001-0000000000001.g0000000001.fennec.x",
            "image-18446744073709551616-0000000000001.g0000000001.fennec",
            "image-00000000000000000001-00000000000001.g0000000001.fennec",
            "writes-00000000000000000000.g0000000001.log",
            "writes-00000000000000000001.g0000000001.log/../x",
            "writes-00000000000000000001.g0000000000.log",
            "roll-00000000000000000009-00000000000000000008.g0000000001.log",
            "writes-0000000000000000001\u{0661}.g0000000001.log",
            "presence-0000000000.g0000000001",
            "presence-0000000001.g0000000000",
            "presence-000000001.g0000000001",
            "presence-0000000001",
            "presence-0000000001.g0000000001.x",
            ".probe-0123",
            "",
        ] {
            assert_eq!(Name::parse(key), None, "{key}");
        }
    }

    /// Every key a line writes, of every form, with its numbers at their
    /// bounds: none is a proper prefix of another, so R2 lists them in byte
    /// order. The probe's key and a listing's start-after (`read::select`'s
    /// `writes-<last>~`) are compared as keys are, and held too. Mutation:
    /// the claim at `gen/<g>`, a prefix of `.want`, `.start` and `.end`.
    #[test]
    fn no_key_is_a_proper_prefix_of_another() {
        use fennec_http::objects::Order;
        let gens = [1, NUMBER_MOST];
        let changes = [1, u64::MAX];
        let mut keys = vec![
            Name::Line.key(),
            Name::Began.key(),
            ".probe-0000000000000000".to_string(),
            ".probe-ffffffffffffffff".to_string(),
        ];
        for g in gens {
            for n in [Name::Claim(g), Name::Want(g), Name::Start(g), Name::End(g)] {
                keys.push(n.key());
            }
            for n in [1, NUMBER_MOST] {
                keys.push(Name::Slot { gen: g, n }.key());
            }
            for n in [1, HISTORY_MOST] {
                keys.push(Name::History { gen: g, n }.key());
            }
            for n in [1, NUMBER_MOST] {
                keys.push(Name::Presence { n, gen: g }.key());
            }
            for seq in [0, u64::MAX] {
                for time in [0, TIME_MOST] {
                    keys.push(Name::Image { seq, time, gen: g }.key());
                }
            }
            for first in changes {
                keys.push(Name::Segment { first, gen: g }.key());
                keys.push(format!("{SEGMENTS}{first:020}~"));
                for last in changes.into_iter().filter(|&l| l >= first) {
                    keys.push(
                        Name::Rollup {
                            first,
                            last,
                            gen: g,
                        }
                        .key(),
                    );
                }
            }
        }
        for a in &keys {
            for b in &keys {
                assert!(
                    a == b || !b.starts_with(a.as_str()),
                    "{a} is a proper prefix of {b}"
                );
            }
        }
        let mut bytes = keys.clone();
        bytes.sort();
        let mut r2 = keys;
        r2.sort_by(|a, b| Order::R2.cmp(a, b));
        assert_eq!(r2, bytes);
    }

    #[test]
    fn a_local_name_is_made_from_the_numbers() {
        let r = Name::Rollup {
            first: 11,
            last: 20,
            gen: 2,
        };
        assert_eq!(
            r.local().as_deref(),
            Some("writes-00000000000000000011.log")
        );
        assert_eq!(Name::Claim(1).local(), None);
    }
}
