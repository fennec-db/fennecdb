//! Which rows a facet's set holds: what an index's entries are asked against
//! where a `facet` counts them rather than read the set's rows.

use crate::value::DocId;

/// The words of bits a set takes an id of its own before its ids are
/// searched instead: 32 bytes a row, four of the list's.
const WORDS_A_ROW: u64 = 4;

/// The words any set may take, 8 KB of them: fewer are not worth a search.
const WORDS_FREE: u64 = 1024;

/// A facet's set, held so that an index's entry is asked in as few steps as
/// what the set takes allows: a bit an id between its first and its last
/// where they lie close together, and where they lie far apart the set's own
/// ids in order, searched. An id is any number its writer gives: a bit for each up to
/// the largest, the set's ids 1 to 2 000 and one of 2^52 asked for 562 TB,
/// and the process aborted, a server's every tenant with it; on wasm32 the
/// id was cut to 32 bits, a bit past the end, and the module trapped.
pub enum Members {
    /// The bits, and the word of an id the first of them is.
    Bits(u64, Vec<u64>),
    /// The ids, ascending.
    Ids(Vec<DocId>),
}

impl Members {
    pub fn of(ids: &[DocId]) -> Members {
        let (mut lo, mut hi) = (DocId::MAX, 0);
        for &d in ids {
            (lo, hi) = (lo.min(d), hi.max(d));
        }
        let from = lo.min(hi) / 64;
        let words = hi / 64 - from + 1;
        if words > WORDS_FREE.max(ids.len() as u64 * WORDS_A_ROW) {
            // A filter's rows come ascending, a ranking's as they scored.
            let mut ids = ids.to_vec();
            if !ids.is_sorted() {
                ids.sort_unstable();
            }
            return Members::Ids(ids);
        }
        let mut bits = vec![0u64; words as usize];
        for &d in ids {
            bits[(d / 64 - from) as usize] |= 1 << (d % 64);
        }
        Members::Bits(from, bits)
    }

    /// How many of `docs` the set holds. Those of an index's entry come
    /// ascending, a stretch at a time, so a search goes on from where the
    /// last ended, in steps that double: the more of the set `docs` holds,
    /// the fewer.
    #[inline(always)]
    pub fn count(&self, docs: impl Iterator<Item = DocId>) -> u64 {
        let mut n = 0;
        match self {
            Members::Bits(from, bits) => {
                for d in docs {
                    let at = (d / 64).wrapping_sub(*from);
                    let word = match at < bits.len() as u64 {
                        true => bits[at as usize],
                        false => 0,
                    };
                    n += (word >> (d % 64)) & 1;
                }
            }
            Members::Ids(ids) => {
                let mut at = 0;
                for d in docs {
                    at = seek(ids, at, d);
                    n += ids.get(at).is_some_and(|&k| k == d) as u64;
                }
            }
        }
        n
    }
}

/// The place of the first of `ids`, ascending, that is not below `d`, looked
/// for from `at` on: on by steps that double and back by halving, or by
/// halving what is before it.
fn seek(ids: &[DocId], at: usize, d: DocId) -> usize {
    let (mut lo, mut step) = (at, 1);
    if ids.get(at).is_none_or(|&k| k >= d) {
        return ids[..at].partition_point(|&k| k < d);
    }
    while ids.get(lo + step).is_some_and(|&k| k < d) {
        lo += step;
        step *= 2;
    }
    let hi = ids.len().min(lo + step);
    lo + ids[lo..hi].partition_point(|&k| k < d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A set counts what a set of the standard library's counts, whatever
    /// its ids: close together, far apart, at both ends of what an id is,
    /// asked in order and out of it.
    #[test]
    fn a_set_holds_its_ids_however_far_apart_they_lie() {
        let sets: Vec<Vec<DocId>> = vec![
            vec![],
            vec![7],
            vec![DocId::MAX],
            vec![1, DocId::MAX],
            (1..5_000).collect(),
            (1..5_000).map(|i| i * 3 + 1_000_000_000).collect(),
            (1..5_000).map(|i| i * 4_096).collect(),
            (1..5_000).chain([1 << 52, 9_000_000_000_000_000]).collect(),
            (1..5_000)
                .map(|i: u64| i.wrapping_mul(0x9e37_79b9_7f4a_7c15))
                .collect(),
        ];
        for ids in &sets {
            let set = Members::of(ids);
            let held: std::collections::HashSet<DocId> = ids.iter().copied().collect();
            let near = ids
                .iter()
                .flat_map(|&d| [d, d.wrapping_add(1), d ^ 64, d.wrapping_sub(1)]);
            let mut asked: Vec<DocId> = near.chain([0, 1, 63, 64, 1 << 52, DocId::MAX]).collect();
            let want = |a: &[DocId]| a.iter().filter(|d| held.contains(d)).count() as u64;
            assert_eq!(set.count(asked.iter().copied()), want(&asked));
            asked.sort_unstable();
            assert_eq!(set.count(asked.iter().copied()), want(&asked));
            for d in asked {
                assert_eq!(set.count([d].into_iter()), held.contains(&d) as u64, "{d}");
            }
        }
    }

    /// A set takes 32 bytes a row at most, or 8 KB: ids close together their
    /// bits, wherever they start, and one far from the rest none for the
    /// gap.
    #[test]
    fn a_set_takes_no_room_for_the_gaps() {
        let words = |ids: &[DocId]| match Members::of(ids) {
            Members::Bits(_, bits) => Some(bits.len()),
            Members::Ids(ids) => {
                assert!(ids.is_sorted());
                None
            }
        };
        let close: Vec<DocId> = (1..=100_000).collect();
        assert_eq!(words(&close), Some(1563));
        let late: Vec<DocId> = close.iter().map(|d| d + (1 << 40)).collect();
        assert_eq!(words(&late), Some(1563));
        let apart: Vec<DocId> = close.iter().map(|d| d * 256).collect();
        assert_eq!(words(&apart), Some(400_000 - 3));
        let further: Vec<DocId> = close.iter().map(|d| d * 257).collect();
        assert_eq!(words(&further), None);
        let mut one = close;
        one.push(1 << 52);
        assert_eq!(words(&one), None);
        one.reverse();
        assert_eq!(words(&one), None);
        assert_eq!(words(&[1, 60_000]), Some(938));
        assert_eq!(words(&[1, 70_000]), None);
    }
}
