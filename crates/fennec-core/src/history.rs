//! Which history a database's writes belong to.
//!
//! A replica takes a primary's writes by their place in the change counter
//! (see [`crate::engine::Database::apply`]), so two databases that agree on
//! a number have to agree on the write under it as well. They stop agreeing
//! when a history forks: a replica promoted after its primary died writes
//! its own change 1001, while the old primary -- or a second replica that
//! had got further along -- may hold a different 1001 of its own. Numbers
//! alone would stream the promoted replica's 1002 onto that other 1001, and
//! nothing downstream could tell.
//!
//! So every fork gets a fresh id and remembers the change where it left its
//! parent, the way PostgreSQL numbers timelines, and a replica is continued
//! only from a position the primary's own history passed through
//! ([`History::continues`]). Anything else gets a whole image instead.
//!
//! A replica needs none of this across a crash: a primary sends it only
//! writes that are on its disk, so a primary that comes back from one holds
//! everything any replica was sent. A change stream (`GET /<c>/changes`)
//! is sent a write before its fsync, though, and a power loss can take
//! changes a stream already had, the server numbering its next writes with
//! them. So an open that writes a file whose last writer did not stop
//! clean forks here too, before anything it writes -- whoever opens it, a
//! tool before the server -- and a stream is resumed only on a history that
//! still holds its cursor ([`History::holds`]).

use crate::codec::{get_uvarint, put_uvarint};
use crate::error::{Error, Result};

/// The record kind the history is kept under: `[8][0][length][history]`.
pub const RECORD: u8 = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    /// `(id, from)`, oldest first: the writes after change `from` are
    /// history `id`'s. Before the first entry is the root, id 0 -- the
    /// history of a database that never had a replica, which names nothing:
    /// every such database has it.
    pub lineage: Vec<(u64, u64)>,
    /// Whether the writes come from a primary. A following database takes
    /// no write of its own: it would fork its history without a new id.
    pub following: bool,
}

impl History {
    /// The id of the history the next write belongs to.
    pub fn current(&self) -> u64 {
        self.lineage.last().map_or(0, |e| e.0)
    }

    /// Whether a database on history `id` and `seq` changes in holds only
    /// changes this one holds too -- this one being `now` changes in.
    ///
    /// The root's id is shared by every database that never had a replica,
    /// so it proves nothing: under it only an empty database is a prefix.
    /// A database at a change past the point where its history's successor
    /// forked off holds a write this one does not.
    #[deny(clippy::arithmetic_side_effects)]
    pub fn continues(&self, id: u64, seq: u64, now: u64) -> bool {
        if seq > now {
            return false;
        }
        if id == 0 {
            return seq == 0;
        }
        match self.lineage.iter().position(|e| e.0 == id) {
            None => false,
            // The entry after one found among them, if there is one.
            #[allow(clippy::arithmetic_side_effects)]
            Some(k) => seq <= self.lineage.get(k + 1).map_or(now, |e| e.1),
        }
    }

    /// Whether change `seq` of history `id` is a change this database
    /// holds as it was -- `now` changes in --: what a stream resumed at
    /// `seq` asks of the server that named it the history, through the
    /// stream's seed. Unlike [`Self::continues`], the root here is this
    /// database's own, up to the change its first history forked at: the
    /// stream was the server's, which proves what the root's id cannot
    /// across databases. A server opened again after a power loss that may
    /// have taken what its streams were sent forks there, so a cursor past
    /// the change it came back at is on no history it holds.
    #[deny(clippy::arithmetic_side_effects)]
    pub fn holds(&self, id: u64, seq: u64, now: u64) -> bool {
        match id {
            0 => seq <= self.lineage.first().map_or(now, |e| e.1.min(now)),
            _ => self.continues(id, seq, now),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.following as u8];
        put_uvarint(&mut out, self.lineage.len() as u64);
        for &(id, from) in &self.lineage {
            out.extend_from_slice(&id.to_le_bytes());
            put_uvarint(&mut out, from);
        }
        out
    }

    /// The whole record, as a file holds it: appended to an image, it
    /// replaces the image's history without moving its change counter.
    pub fn record(&self) -> Vec<u8> {
        crate::engine::record(RECORD, 0, &self.encode())
    }

    /// The id of a history forked from this one -- a promotion, a restore,
    /// an open of a file that did not stop clean: `fresh`'s bottom half
    /// under the top half of the first history it took, which names its
    /// lineage, the database it was made as; a history begun from the root
    /// takes `fresh` whole, a lineage of its own. A client orders positions
    /// by their term within a lineage alone: a tenant deleted and made
    /// again under its name starts again at term 1, below the old one's,
    /// and a client that held the old position refused home's new one as a
    /// fenced primary's word on another branch, every read near waiting its
    /// whole wait for good. Never an id the lineage holds.
    pub fn fork_id(&self, fresh: u64) -> u64 {
        let Some(&(first, _)) = self.lineage.first() else {
            return fresh;
        };
        let mut low = (fresh & 0xffff_ffff).max(1);
        loop {
            let id = (first & !0xffff_ffff) | low;
            if self.lineage.iter().all(|&(held, _)| held != id) {
                return id;
            }
            low = (low % 0xffff_ffff) + 1;
        }
    }

    /// This history with a fork at change `at` under `id`, taking writes.
    pub fn forked(&self, id: u64, at: u64) -> History {
        let mut lineage = self.lineage.clone();
        lineage.push((id, at));
        History {
            lineage,
            following: false,
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<History> {
        Self::parse(bytes).ok_or_else(|| Error::Corrupt("history record".into()))
    }

    #[deny(clippy::arithmetic_side_effects)]
    fn parse(bytes: &[u8]) -> Option<History> {
        let (&following, _) = bytes.split_first()?;
        let mut pos = 1;
        let n = get_uvarint(bytes, &mut pos).ok()?;
        let mut lineage = Vec::new();
        for _ in 0..n {
            // `pos` past what was read, at most the bytes' length, and 8
            // past it: `isize::MAX` bounds it.
            #[allow(clippy::arithmetic_side_effects)]
            let id = u64::from_le_bytes(bytes.get(pos..pos + 8)?.try_into().ok()?);
            // Past the id just read.
            #[allow(clippy::arithmetic_side_effects)]
            {
                pos += 8;
            }
            lineage.push((id, get_uvarint(bytes, &mut pos).ok()?));
        }
        Some(History {
            lineage,
            following: following != 0,
        })
    }
}

/// A history id drawn at random, never 0 (the root's): the process's
/// hash keys, the time and the process id. A file's open forks with it
/// where the file did not stop clean (`Database::stopped_clean`), and
/// fennec-http's `fresh_id` draws every other fork's with it.
#[cfg(feature = "std-fs")]
pub fn fresh_id() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    // The browser's target has neither a clock nor a process to read.
    #[cfg(not(target_arch = "wasm32"))]
    {
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
        );
        h.write_u32(std::process::id());
    }
    h.finish().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_history_continues_up_to_where_it_was_left() {
        // The root until change 10, then 7 until 20, then 9.
        let h = History {
            lineage: vec![(7, 10), (9, 20)],
            following: false,
        };
        assert_eq!(h.current(), 9);
        // Only an empty database is on the root as far as anyone can tell.
        assert!(h.continues(0, 0, 30));
        assert!(!h.continues(0, 5, 30));
        // 7 was left at 20: a database past it wrote something 9 did not.
        assert!(h.continues(7, 15, 30));
        assert!(h.continues(7, 20, 30));
        assert!(!h.continues(7, 21, 30));
        // The current history runs to now, and nobody is ahead of it.
        assert!(h.continues(9, 30, 30));
        assert!(!h.continues(9, 31, 30));
        // A history this one never had.
        assert!(!h.continues(8, 1, 30));
    }

    /// A stream's resume: the root is the server's own up to its first
    /// fork, every history up to where it was left, and nothing past the
    /// change the database stands at.
    #[test]
    fn a_stream_resumes_on_what_the_history_still_holds() {
        let never = History::default();
        assert!(never.holds(0, 30, 30));
        assert!(!never.holds(0, 31, 30));
        // The root until 10, then 7 -- an open after a power loss -- until
        // 20, then 9.
        let h = History {
            lineage: vec![(7, 10), (9, 20)],
            following: false,
        };
        assert!(h.holds(0, 10, 30));
        assert!(!h.holds(0, 11, 30), "a root cursor past the first fork");
        assert!(h.holds(7, 20, 30));
        assert!(!h.holds(7, 21, 30), "past where 9 forked off 7");
        assert!(h.holds(9, 30, 30));
        assert!(!h.holds(9, 31, 30));
        assert!(!h.holds(8, 1, 30), "a history this one never had");
        // Come back below the root's fork, the root holds no more than now.
        assert!(!h.holds(0, 6, 5));
    }

    #[test]
    fn a_history_round_trips() {
        let h = History {
            lineage: vec![(u64::MAX, 0), (1, 1 << 40)],
            following: true,
        };
        assert_eq!(History::decode(&h.encode()).unwrap(), h);
        assert_eq!(
            History::decode(&History::default().encode()).unwrap(),
            History::default()
        );
        assert!(History::decode(&[0, 1, 2]).is_err());
    }
}
