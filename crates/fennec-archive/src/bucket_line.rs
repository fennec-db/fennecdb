//! An archive in a bucket: one writer's line, fenced by generations
//! (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! A bucket holds what a directory archive holds -- images, segments of
//! writes, the history, `began` -- as objects created once with
//! `If-None-Match: *` and never overwritten ([`fennec_http::objects::Objects`]),
//! each data object's key carrying the generation that put it
//! ([`names`]). A segment is put whole, never appended; the segments put
//! are put again every ten minutes as one rollup, so a restore fetches a
//! few hundred objects a day of writes ([`writer`]).
//!
//! **One writer per line, across machines that share no file.** A writer
//! claims generation `g` by creating `gen/<g>.claim` and renews its lease
//! by creating the next numbered slot under `lease/<g>/`; a candidate takes the
//! slot after the newest it saw once 1.1 leases passed by its own boot
//! clock, which ends `g`, and claims `g + 1`. A renewal and a takeover race
//! for one create-only key, so at most one wins it; and since a deleted key
//! can be created again, no claim is ever deleted, nor a slot while its
//! generation may live ([`fence`], [`prune`]). The holder's lease, and the
//! archive's lag behind the writes it answered, close the fence the server
//! holds its writes and reads to.
//!
//! **A reader takes each generation's writes only up to where the next
//! began** (`gen/<g+1>.start`), so a passed-over holder's late puts are
//! never read; a restore fetches what it needs into a scratch directory,
//! each object held to its range, and the directory code reads it
//! ([`read`]).
//!
//! `fennec archive` follows a primary into a line as a standby generation
//! that never asks a holder to hand over, and `fennec backup` puts a base
//! image into one ([`follow`]).
//!
//! Every reader of a bucket's bytes here is a parser of untrusted bytes:
//! the keys ([`names`]) and the records ([`records`]) are fuzzed, as the
//! S3 client's answers are.

pub mod fence;
pub mod follow;
pub mod mem;
pub mod names;
pub mod prune;
pub mod read;
pub mod records;
pub mod writer;

use crate::seal::{self, Binding, Key, Role};
use fennec_http::objects::{Created, Objects};
use names::Name;
use records::{Id, LineRecord};
use std::io;
use std::sync::Arc;
use std::time::Duration;

/// The most an object put whole may be: above it a store takes it in parts
/// (`fennec-bucket`'s `PART_MIN`), where it keeps no sum to judge a resend
/// by ([`Objects::create_with`]).
pub const SINGLE_MOST: u64 = 16 << 20;

/// The most plain bytes of writes a segment or a rollup holds, its seal's
/// head and tags kept under [`SINGLE_MOST`] beside them: every segment but
/// one of a single larger write, and every rollup, is one PUT judged by its
/// sum, its bytes kept until it lands and sent again as they were.
pub const PLAIN_MOST: usize = (16 << 20) - (64 << 10);

/// The line's own timings: the server's are [`Timings::SERVER`]; a test's
/// are a hundredth of them, on the same boot clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    /// How often the holder takes its next slot (R).
    pub renew: Duration,
    /// How long a slot holds the lease from its first send (L).
    pub valid: Duration,
    /// How old the oldest answered write the bucket does not hold may be
    /// before writes are refused.
    pub lag: Duration,
}

impl Timings {
    /// 10 s, 30 s, 30 s.
    pub const SERVER: Timings = Timings {
        renew: Duration::from_secs(10),
        valid: Duration::from_secs(30),
        lag: Duration::from_secs(30),
    };

    /// How long a candidate waits on the newest slot it saw before taking
    /// the next: 1.1 leases, the tenth the router's lease waits beyond a
    /// node's -- the clocks' margin.
    pub fn wait(&self) -> Duration {
        self.valid.saturating_add(self.valid / 10)
    }

    /// How often a candidate looks at the slots, the fence ticks and the
    /// lag is noted: a tenth of a renewal, a second at the server's.
    pub fn poll(&self) -> Duration {
        self.renew / 10
    }

    /// How often the holder looks for a want: a fifth of a renewal.
    pub fn want_poll(&self) -> Duration {
        self.renew / 5
    }
}

/// A line in a bucket: where it is, its key where it is sealed, and what
/// its `fennec-line` says it is.
pub struct Line {
    pub objects: Arc<dyn Objects>,
    key: Option<Key>,
    pub record: LineRecord,
}

/// `key`'s bytes, `None` where it is not there; refused past `most`.
pub(crate) fn fetch_small(
    objects: &dyn Objects,
    key: &str,
    most: u64,
) -> io::Result<Option<Vec<u8>>> {
    let mut out = Vec::new();
    match objects.get(key, most, &mut out) {
        Ok(_) => Ok(Some(out)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// What a bucket's bytes are, refused: named by the key that holds them.
pub(crate) fn damaged(key: &str, what: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{key}: {what}"))
}

/// The most a sealed record may be: a record's kilobyte, its seal's head
/// and one frame's tag.
const SEALED_RECORD_MOST: u64 = (records::RECORD_MOST + seal::HEAD_MAX + 64) as u64;

impl Line {
    /// The line in `objects`: its `fennec-line` read, `None` where there is
    /// none. A key given for a plain line, or none for a sealed one, is
    /// refused, as a directory archive of the other kind is.
    pub fn open(objects: Arc<dyn Objects>, key: Option<Key>) -> io::Result<Option<Line>> {
        let Some(bytes) = fetch_small(&*objects, names::LINE, records::RECORD_MOST as u64)? else {
            return Ok(None);
        };
        let record = LineRecord::parse(&bytes).map_err(|e| damaged(names::LINE, e))?;
        Line::held(objects, key, record).map(Some)
    }

    /// The line in `objects`, made where there is none: `fennec-line`
    /// created once by the line's first writer, a fresh id in it; one made
    /// meanwhile by another is read and taken.
    pub fn open_or_make(
        objects: Arc<dyn Objects>,
        key: Option<Key>,
        now_ms: u64,
    ) -> io::Result<Line> {
        if let Some(line) = Line::open(Arc::clone(&objects), key.clone())? {
            return Ok(line);
        }
        let archive: Id = fennec_http::crypto::system_random(16)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| io::Error::other("no randomness from the system for a line's id"))?;
        let record = LineRecord {
            archive,
            created: now_ms,
            sealed: key.is_some(),
        };
        match objects.create(names::LINE, &record.encode())? {
            Created::Created | Created::Ours => Line::held(objects, key, record),
            Created::Theirs => Line::open(objects, key)?
                .ok_or_else(|| io::Error::other("fennec-line was there, then was not")),
        }
    }

    fn held(objects: Arc<dyn Objects>, key: Option<Key>, record: LineRecord) -> io::Result<Line> {
        match (record.sealed, key.is_some()) {
            (true, false) => Err(io::Error::other(
                "the line is sealed: its key is needed (--key-file)",
            )),
            (false, true) => Err(io::Error::other(
                "the line is not sealed: a key was given for a plain line",
            )),
            _ => Ok(Line {
                objects,
                key,
                record,
            }),
        }
    }

    pub fn key(&self) -> Option<&Key> {
        self.key.as_ref()
    }

    /// What an object of `role` is sealed as, the numbers its name says.
    pub(crate) fn binding(&self, role: Role, change: u64, time: u64, began: u64) -> Binding {
        Binding {
            role,
            archive: self.record.archive,
            change,
            time,
            began,
            tenant: String::new(),
        }
    }

    /// A `.start` or an `.end` of generation `gen` as it is put: sealed
    /// where the line is, as a history is, its change the generation's --
    /// another generation's record put in its place opens as another's.
    pub fn sealed_record(&self, gen: u64, plain: &[u8]) -> io::Result<Vec<u8>> {
        match &self.key {
            Some(k) => seal::seal_whole(k, &self.binding(Role::History, gen, 0, 0), plain),
            None => Ok(plain.to_vec()),
        }
    }

    /// [`Self::sealed_record`]'s plain bytes, read from `key`: `None` where
    /// it is not there; a record that does not open, or is another
    /// generation's or line's, refused by its key.
    pub fn read_record(&self, name: Name, gen: u64) -> io::Result<Option<Vec<u8>>> {
        let key = name.key();
        let Some(bytes) = fetch_small(&*self.objects, &key, SEALED_RECORD_MOST)? else {
            return Ok(None);
        };
        let Some(k) = &self.key else {
            return Ok(Some(bytes));
        };
        let (plain, bound) = seal::open_whole(k, &bytes).map_err(|e| damaged(&key, e))?;
        if bound != Some(self.binding(Role::History, gen, 0, 0)) {
            return Err(damaged(
                &key,
                "sealed as another line's or generation's record",
            ));
        }
        Ok(Some(plain))
    }
}

/// How a create of a fence's key ended: won (created, or a resend of ours
/// that had landed), taken by another, or not known -- an error, a store's
/// throttling past the client's patience among them, which is neither
/// taken nor ours: the create is sent again and its 412 or 200 read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judged {
    Won,
    Taken,
    Again,
}

/// [`Judged`] of a create's answer.
pub fn judged(answer: &io::Result<Created>) -> Judged {
    match answer {
        Ok(Created::Created | Created::Ours) => Judged::Won,
        Ok(Created::Theirs) => Judged::Taken,
        Err(_) => Judged::Again,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_throttled_create_is_neither_taken_nor_ours() {
        assert_eq!(judged(&Ok(Created::Created)), Judged::Won);
        assert_eq!(judged(&Ok(Created::Ours)), Judged::Won);
        assert_eq!(judged(&Ok(Created::Theirs)), Judged::Taken);
        let throttled = io::Error::other("429 Too Many Requests");
        assert_eq!(judged(&Err(throttled)), Judged::Again);
    }

    #[test]
    fn a_record_of_another_generation_opens_as_anothers() {
        let m = mem::MemObjects::new();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let line = Line::open_or_make(m.client(), Some(key), 1).unwrap();
        let five = line.sealed_record(5, b"change 1\ntime 2\n").unwrap();
        m.put_raw(&Name::End(5).key(), &five);
        m.put_raw(&Name::End(6).key(), &five);
        assert_eq!(
            line.read_record(Name::End(5), 5).unwrap().as_deref(),
            Some(&b"change 1\ntime 2\n"[..])
        );
        let e = line.read_record(Name::End(6), 6).unwrap_err();
        assert!(e.to_string().contains("gen/0000000006.end"), "{e}");
        // A plain line refuses a key, and a sealed one wants it.
        let plain = mem::MemObjects::new();
        Line::open_or_make(plain.client(), None, 1).unwrap();
        let k = Key::from_hex(&"cd".repeat(32));
        assert!(Line::open(plain.client(), k).is_err());
        assert!(Line::open(m.client(), None).is_err());
    }
}
