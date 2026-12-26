//! Which rows a facet's set holds: what an index's entries are asked against
//! where a `facet` counts them rather than read the set's rows.

use crate::value::DocId;

/// The words of bits a set may take for each id of its own, 128 bytes: past
/// it the blocks its ids lie in are looked up, 32 to 64 bytes an id.
const WORDS_A_ROW: u64 = 16;

/// The words any set may take, 8 KB of them.
const WORDS_FREE: u64 = 1024;

/// A facet's set, held so that an index's entry is asked in as few steps as
/// what the set takes allows: a bit an id between its first and its last
/// where they lie close together, and where they lie far apart a table of
/// the blocks of 64 ids one lies in. An id is any number its writer gives: a
/// bit for each up to the largest, the set's ids 1 to 2 000 and one of 2^52
/// asked for 562 TB, and the process aborted, a server's every tenant with
/// it; on wasm32 the id was cut to 32 bits, a bit past the end, and the
/// module trapped. The set's sorted ids searched instead of the table took
/// 35 to 50 ns an entry where it takes 2 to 5.
pub enum Members {
    /// The bits, and the word of an id the first of them is: 0 where the
    /// bits from id 0 are few enough, as an ordinary collection's are.
    Bits(u64, Vec<u64>),
    Blocks(Blocks),
}

/// The blocks of 64 ids a set's lie in, each its number and its ids' bits,
/// in a table of a power of two of slots, half of them empty -- one of no
/// bits -- at least, a block in the first empty from where its number falls.
pub struct Blocks {
    slots: Vec<(u64, u64)>,
    /// An odd number: a block falls at the high bits of its number times
    /// it. Drawn for each table natively, where one known would let a writer
    /// choose ids that all fall in one place, each lookup a walk of the
    /// table, and of a Durable Object's number; a page's rows are its own
    /// user's.
    by: u64,
    shift: u32,
}

impl Blocks {
    fn of(ids: &[DocId]) -> Blocks {
        let len = (ids.len() * 2).next_power_of_two().max(2);
        #[cfg(not(target_arch = "wasm32"))]
        let by = std::hash::BuildHasher::hash_one(&std::hash::RandomState::new(), len) | 1;
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        let by = std::hash::BuildHasher::hash_one(&crate::maps::Keys::default(), len) | 1;
        #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
        let by = 0x9e37_79b9_7f4a_7c15;
        let mut t = Blocks {
            slots: vec![(0, 0); len],
            by,
            shift: 64 - len.trailing_zeros(),
        };
        for &d in ids {
            let at = t.at(d / 64);
            t.slots[at] = (d / 64, t.slots[at].1 | 1 << (d % 64));
        }
        t
    }

    /// The slot of `block`, or the empty one it would take.
    #[inline(always)]
    fn at(&self, block: u64) -> usize {
        let mut at = (block.wrapping_mul(self.by) >> self.shift) as usize;
        loop {
            let (held, bits) = self.slots[at];
            if held == block || bits == 0 {
                return at;
            }
            at = (at + 1) & (self.slots.len() - 1);
        }
    }

    /// 1 where the set holds `d`.
    #[inline(always)]
    fn bit(&self, d: DocId) -> u64 {
        // An empty slot has no bits, whatever block it was asked of.
        (self.slots[self.at(d / 64)].1 >> (d % 64)) & 1
    }
}

impl Members {
    pub fn of(ids: &[DocId]) -> Members {
        let (mut lo, mut hi) = (DocId::MAX, 0);
        for &d in ids {
            (lo, hi) = (lo.min(d), hi.max(d));
        }
        let most = WORDS_FREE.max(ids.len() as u64 * WORDS_A_ROW);
        let from = match hi / 64 < most {
            true => 0,
            false => lo / 64,
        };
        let words = hi / 64 - from + 1;
        if words > most {
            return Members::Blocks(Blocks::of(ids));
        }
        let mut bits = vec![0u64; words as usize];
        for &d in ids {
            bits[(d / 64 - from) as usize] |= 1 << (d % 64);
        }
        Members::Bits(from, bits)
    }

    /// How many of `docs` the set holds.
    #[cfg(target_arch = "wasm32")]
    #[inline(always)]
    pub fn count(&self, docs: impl Iterator<Item = DocId>) -> u64 {
        let mut n = 0;
        for d in docs {
            n += self.bit(d);
        }
        n
    }

    /// 1 where the set holds `d`, in the browser module one copy of it: a
    /// loop for each way a set is held, at each place that counts, was 1 KB.
    #[cfg(target_arch = "wasm32")]
    #[inline(never)]
    fn bit(&self, d: DocId) -> u64 {
        match self {
            Members::Bits(from, bits) => bit(bits, *from, d),
            Members::Blocks(blocks) => blocks.bit(d),
        }
    }

    /// How many of `docs` the set holds.
    #[cfg(not(target_arch = "wasm32"))]
    #[inline(always)]
    pub fn count(&self, docs: impl Iterator<Item = DocId>) -> u64 {
        let mut n = 0;
        match self {
            // The first arm is the second's, its subtraction folded away: it
            // was 1.7 of the 17 instructions an entry takes.
            Members::Bits(0, bits) => {
                for d in docs {
                    n += bit(bits, 0, d);
                }
            }
            Members::Bits(from, bits) => {
                for d in docs {
                    n += bit(bits, *from, d);
                }
            }
            Members::Blocks(blocks) => {
                for d in docs {
                    n += blocks.bit(d);
                }
            }
        }
        n
    }
}

/// The bit of `d` in `bits`, whose first word is an id's word `from`.
#[inline(always)]
fn bit(bits: &[u64], from: u64, d: DocId) -> u64 {
    let at = (d / 64).wrapping_sub(from);
    let word = match at < bits.len() as u64 {
        true => bits[at as usize],
        false => 0,
    };
    (word >> (d % 64)) & 1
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

    /// A set takes 128 bytes a row at most, or 8 KB: ids close together
    /// their bits, wherever they start, and one far from the rest none for
    /// the gap.
    #[test]
    fn a_set_takes_no_room_for_the_gaps() {
        let words = |ids: &[DocId]| match Members::of(ids) {
            Members::Bits(_, bits) => Some(bits.len()),
            Members::Blocks(b) => {
                assert!(b.slots.len() <= 4 * ids.len());
                None
            }
        };
        let close: Vec<DocId> = (1..=100_000).collect();
        assert_eq!(words(&close), Some(1563));
        let late: Vec<DocId> = close.iter().map(|d| d + (1 << 40)).collect();
        assert_eq!(words(&late), Some(1563));
        let apart: Vec<DocId> = close.iter().map(|d| d * 1024).collect();
        assert_eq!(words(&apart), Some(1_600_000 - 15));
        let few: Vec<DocId> = (1_500_001..=1_501_000).collect();
        assert_eq!(words(&few), Some(17));
        let further: Vec<DocId> = close.iter().map(|d| d * 1025).collect();
        assert_eq!(words(&further), None);
        let mut one = close;
        one.push(1 << 52);
        assert_eq!(words(&one), None);
        assert_eq!(words(&[1, 60_000]), Some(938));
        assert_eq!(words(&[1, 70_000]), None);
    }
}
