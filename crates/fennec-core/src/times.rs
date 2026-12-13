//! When each record was appended, kept beside the file (`<file>.times`).
//!
//! A primary's feed stamps each record it is handed with its clock, and
//! its replicas, its `/_changes` and an archive keep that time as the
//! moment the write was appended (`fennec-http`'s replication). The file
//! holds no time, and the feed lives in memory: a primary that crashed came
//! back with every record and none of their times, so it sent each replica
//! behind it -- one message cut short by the kill is enough -- a whole
//! image, 19-20 s with no apply for a 1 GB database. This file keeps the
//! times, so the records a reopened primary holds can be sent as records,
//! each with the time its feed stamped it, and none without one.
//!
//! **Layout.** A head (4 KiB) and a ring of `slots` entries of 56 bytes,
//! written in place with `pwrite`, never grown:
//!
//! ```text
//! head   [magic 8][version u32][0 u32][generation u64][slots u64]
//!        [device u64][inode u64][print length u64][print crc u32][head crc u32]
//!        [epoch u64][base u64][floor u64][lives u64]
//!        [upto u64][epoch u64] x 249           (all under the head crc)
//!        [hint u64]                            (an entry at or before the newest)
//! entry  [n u64][last u64][ms u64][epoch u64][end u64][tail u64][check u64]
//! ```
//!
//! Entry `n` lies in slot `n % slots` and says the writes after entry
//! `n - 1`'s `last`, up to its own `last`, were appended at `ms` --
//! consecutive records of one millisecond a note hands over are one entry
//! -- or that no time is known for them ([`UNKNOWN`]): a gap, which ends
//! what is served there. `check` binds an entry to its words, its file's
//! generation and the epoch it was written in; a torn one fails it. An
//! entry is written once, by the [`Writes`] it was handed out in, never
//! again with other words: those of two writers may reach the file in
//! either order, and one that never does leaves a gap.
//!
//! **Never through a writable mapping.** A store into a shared mapping's
//! page that the file system cannot allocate -- a full disk, the file made
//! sparse -- is a `SIGBUS`, the process's end and on a node every tenant's.
//! A `pwrite` that cannot is an error: it ends the times, the file beside
//! the database removed, and every reader behind is sent an image as
//! before; the database's writes go on. Read through a read-only mapping,
//! which allocates nothing.
//!
//! **Whose times they are.** The head names the database file it was
//! written beside -- device, inode and a CRC of up to its first 4 KiB, as
//! the file stood when the times began (a database a server made, its
//! 8-byte signature, until the times begin over beside a longer file), as
//! the sync log names its file -- and a reader takes no time from a file that
//! is not that one: a file renamed into the database's place (a compact, a
//! restore, an image a replica took) is another, and so is this file left
//! beside it. And each entry names the bytes it was noted after: `end`,
//! where the file's appends ended as it was noted -- every record it times
//! ends at or before it -- and `tail`, the 8 bytes before that point, the
//! last record's checksum among them. A reader takes an entry only where
//! the file holds those bytes there ([`Mark::held_by`]): a file only grows
//! and a crash cuts its end, so then it holds every record the entry times
//! as the process that noted it appended them. An entry for writes a crash
//! lost does not hold once the file ends there in other bytes, whoever
//! wrote them, and times nothing: an image for a reader behind, never
//! another write's time. The same bytes there are the open's to settle,
//! and past what an open can (*what they cannot settle*, below).
//!
//! **Which entries count.** The same bytes may take a lost record's place
//! -- a client's retry, an id given again -- and the entry noted for the
//! lost one then holds, with the time of a write the file never took. A
//! mark cannot tell the two apart, so the head does: an entry carries the
//! epoch of the open it was written under, and the head says, for each
//! entry number, the one epoch that counts there -- its own past its base,
//! and at or before the base that of the open whose entries were kept
//! there ([`Lives`]). An entry counts by its number and its epoch
//! together, whichever head it is read beside: a slot holding another
//! epoch's entry of that number -- one an open cut, back in its slot after
//! a power cut that kept the head's page and not the ring's; one on its
//! way from a writer two opens before, written over what the open between
//! them left there -- holds none. And the head an open writes counts
//! nothing the head it found did not, but entries of its own epoch, of
//! which the ring holds none: whichever of the two heads a power cut
//! leaves, with whatever pages of the ring, no entry counts that did not
//! before the open.
//!
//! **Settled at the open.** A process that died may have noted writes its
//! file never took. So before the database serves, an open to write reads
//! every slot, keeps the newest entry that counts and that the file holds,
//! and writes a head of an epoch past every one in the ring, its base that
//! entry: every entry past it -- past the file's end, past a gap a
//! `Writes` never written left, on its way from a writer before -- counts
//! no more ([`Writer::open`]). Then it syncs, at every open: the head it
//! found may be one an open wrote and died before syncing, the disk still
//! holding the head before, and nothing in the page cache says which. No
//! write of this open is appended before that fsync returns, and the
//! database's file was synced as this open found it before the times were
//! opened (fennec-http's `open_as`, its `sync_existing`): a head names the
//! file by the bytes it began with, and an entry by those it was noted
//! after, and a power cut that took bytes this open read made a head
//! another file's, begun over unsynced, and the one before its own again
//! once the bytes were made again -- the promise rests on that fsync
//! (`an_open_syncs_its_file_before_it_opens_the_times`). So wherever the
//! open dies the next one finds the file as this one did:
//!
//! - killed before the head's write, nothing has changed;
//! - killed between the write and the fsync, the page cache holds the new
//!   head: the next open reads it, moves the epoch on again and syncs;
//! - the power lost before the fsync returns, the disk holds either head
//!   and each page of the ring as it stood at any moment since the fsync
//!   before. Under the head found, the entries for lost writes count as
//!   they did, and the file holds none of their bytes -- no open has
//!   returned since the death that lost them -- so the next open cuts them
//!   as this one would have; under the new head they do not count;
//! - once the fsync returns, the disk holds the times as this open read
//!   them, under its head: no head before it, and no page as it stood
//!   before, can come back. What is written from here on is of its epoch.
//!
//! Where no entry holds, the times start over under a head of a new
//! generation, which no entry before is checked under -- synced the same
//! wherever a head was there, since that one could come back with all it
//! counted: one that names this file, one that begins as a head and cannot
//! be read as one, and one that names another file, which a database's own
//! open cannot take for none of its own. A head names a device by its
//! number, and that is the boot's or the mount's: under another number an
//! open reads its own head as another file's, and the head it begins over,
//! left unsynced, gives way at a power cut to the one before, which names
//! this file again once the first number is back ([`Writer::open`], *what
//! an open syncs*). Only under the database's lock does a head naming
//! another file leave the times begun beside it unsynced: the file there
//! was renamed into the database's place, and has an inode no head on the
//! disk was written beside, whatever its device is numbered
//! ([`Writer::replaced`]). Nor does a writer started again by the process
//! that opened it sync ([`Writer::again`]): no death lies between, so no
//! entry is a lost write's.
//!
//! Where no head was there -- none beside the file, made by this open, or
//! what an open killed before this sync left -- the open syncs their
//! directory instead, before it writes in them. Times a writer ended -- a
//! note's `pwrite` failed, a start again under the lock -- were unlinked
//! with no sync, a lost write's entry among them where a kill followed,
//! and until a sync of their directory a power cut after this open's
//! writes, the lost write made again among them, brings them back in the
//! place of these, that entry held
//! (`times_a_writer_ended_are_gone_once_an_open_makes_them_anew`). So a
//! database's own open syncs before it serves, every time: its head, or
//! their directory -- and one that cannot make them, which removes them
//! ([`remove_durably`]), their directory, found or not, but where no file
//! can have their name (too long), which no power cut brings back. Under
//! the lock nothing syncs, made there or not.
//!
//! **What they cannot settle.** All of this is done by a binary that
//! knows the file. An open to write whose sink keeps no times removes them
//! durably, and fails, naming them, where it cannot
//! (`fs::forget_times_unless_kept`), as a database's open that keeps them
//! does with those it cannot open, make or settle ([`remove_durably`]),
//! each taking a name no file can have for none there: a server
//! with no replicas, the shell,
//! an app -- and every open to write of a build of this tree that keeps
//! none at all, a 32-bit one or Windows's, by their name: this module is
//! not built there. A release from before the times (v0.2.0 and earlier)
//! does neither: it keeps none and leaves them beside the file. Opened
//! after a kill that lost writes already noted, it cuts nothing, and what
//! it appends there is in the file when this binary next opens it. An
//! entry for the lost writes then holds wherever the file ends, at the
//! place the entry was noted at, in the 8 bytes it was noted after: where
//! that release made the last record noted before the kill again byte for
//! byte, at the same place. Such an entry times whatever lies at its
//! writes' numbers. A record made again byte for byte is given the time of
//! the earlier attempt at it. A record of other bytes before the last, as
//! long as the one it took the place of, is given that lost write's time:
//! another write's, the one wrong time left, and a mark of 8 bytes cannot
//! tell. Anything else that release appends there leaves the entry holding
//! nothing. No open can settle it: an entry is written ahead of the bytes
//! it times, the file with those bytes made again is to the byte the file
//! had the kill come a moment later, and neither file says which process
//! put them there. The remedy is the operator's: after such a release has
//! written a file, remove `<file>.times` before a later server opens it
//! (`what_a_binary_keeping_no_times_makes_again_is_given_the_lost_writes_times`).
//! An open of this tree that keeps none meets the same only where it
//! found none because a writer's failed write ended them unsynced before
//! a kill, and a power cut after its writes undoes that unlink: finding
//! none, it syncs nothing, which an app's every open would pay.
//!
//! **Never synced as it is written.** A process killed leaves what it
//! wrote in the page cache, so its times as well as its records. A machine
//! that loses power may lose either: a record whose entry it lost has no
//! time, a gap, and its reader is sent an image or a 410 as before; an
//! entry whose record it lost is one the next open cuts.
//!
//! A times file's bytes are counted with no sum that can wrap: every one is
//! bounded by a check before it, said beside it -- a slot's place by the
//! length its head was held to ([`Head::size`]) -- or checked
//! (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const MAGIC: &[u8; 8] = b"FENECTIM";
const VERSION: u32 = 1;
/// The head's own page.
const HEAD: usize = 4096;
/// An entry's bytes: seven words.
const SLOT: usize = 56;
/// What of the database's file names it beside its device and inode.
const PRINT: usize = 4096;
/// Where the lives lie in the head, and how many it has room for
/// ([`Lives`]): two words each, to the hint.
const LIVES_AT: usize = 96;
const LIVES: usize = (HEAD - LIVES_AT - 8) / 16;
/// Where the hint lies in the head, past what its CRC covers.
const HINT: usize = LIVES_AT + 16 * LIVES;
/// An entry number no ring reaches, a note a nanosecond for a century
/// being 2^61: a whole entry of a greater one is not a writer's, and is
/// never kept -- a writer numbers its next entry one past the one it keeps.
const MOST: u64 = 1 << 62;
/// The pushes between two stores of the hint: a reader walks forward from
/// it to the newest entry, at most this far, where a store at each push
/// was a second `pwrite` for every note.
const HINT_EVERY: u64 = 64;

/// The time of writes no time is known for.
pub const UNKNOWN: u64 = u64::MAX;

/// The times beside `db`: its whole name and `.times`.
pub fn path_for(db: &Path) -> PathBuf {
    crate::fs::beside(db, "times")
}

/// How many entries a feed of `buffer` bytes keeps beside its file: one a
/// KiB of it, between 1 024 and 65 536 -- a 3.5 MiB file for the default
/// 64 MiB, which holds the times of a minute or more of a sustained 1 000
/// writes a second under `--sync always`, an entry a write, and far more
/// where a note hands over many writes of one millisecond as one entry (a
/// write behind's, under `--sync <ms>`).
pub fn slots_for(buffer: usize) -> u64 {
    ((buffer >> 10) as u64).clamp(1 << 10, 1 << 16)
}

/// Where a file's appends stood as an entry was noted: the offset they
/// ended at and the 8 bytes before it, as little-endian.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub end: u64,
    pub tail: u64,
}

impl Mark {
    /// Whether `bytes` -- a file's, as far as its reader maps it -- hold
    /// the mark: as long, and the same 8 bytes before its end.
    pub fn held_by(&self, bytes: &[u8]) -> bool {
        let Some(at) = self.end.checked_sub(8) else {
            return false;
        };
        let (Ok(at), Ok(end)) = (usize::try_from(at), usize::try_from(self.end)) else {
            return false;
        };
        bytes
            .get(at..end)
            .is_some_and(|b| u64::from_le_bytes(b.try_into().unwrap()) == self.tail)
    }

    /// [`Self::held_by`] of a file read where it stands, `len` bytes long.
    fn held_in(&self, file: &File, len: u64) -> bool {
        if self.end > len || self.end < 8 {
            return false;
        }
        // 8 at least, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        let at = self.end - 8;
        let mut b = [0u8; 8];
        file.read_exact_at(&mut b, at).is_ok() && u64::from_le_bytes(b) == self.tail
    }

    /// The file `len` bytes long, as it stands.
    fn of_file(file: &File, len: u64) -> io::Result<Mark> {
        if len < 8 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a database file shorter than its signature",
            ));
        }
        let mut b = [0u8; 8];
        // 8 at least, refused below that above.
        #[allow(clippy::arithmetic_side_effects)]
        file.read_exact_at(&mut b, len - 8)?;
        Ok(Mark {
            end: len,
            tail: u64::from_le_bytes(b),
        })
    }
}

/// The 8 bytes a file ends in once `bytes` are appended to one ending in
/// `tail` ([`Mark::tail`]): what a sink keeping times follows as it
/// appends (fennec-http's `Tee`), a load of the last 8 for any record.
#[inline]
pub fn tail_after(tail: u64, bytes: &[u8]) -> u64 {
    match bytes.len() {
        // The last 8 of 8 or more.
        #[allow(clippy::arithmetic_side_effects)]
        n if n >= 8 => u64::from_le_bytes(bytes[n - 8..].try_into().unwrap()),
        0 => tail,
        // 1 to 7, by the arms above: shifts of 8 to 56 bits.
        #[allow(clippy::arithmetic_side_effects)]
        n => (tail >> (8 * n)) | (tail_of_short(bytes) << (8 * (8 - n))),
    }
}

/// Fewer than 8 bytes as the low bytes of a word.
#[cold]
fn tail_of_short(bytes: &[u8]) -> u64 {
    let mut b = [0u8; 8];
    b[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(b)
}

/// The database file a times file was written beside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    dev: u64,
    ino: u64,
    print_len: u64,
    print: u32,
}

/// The number of the device `m`'s file is on. The boot's or the mount's
/// for it, not the file's: a device-mapper volume, a second disk found in
/// another order, a file system that numbers its own (btrfs, overlayfs,
/// NFS) may come up under another, and under the first again later. So a
/// head that names another file by this alone may be this file's, and an
/// open that holds no lock asks of no head which file it names before it
/// syncs its own ([`Writer::open`], *what an open syncs*); a test gives
/// the number a boot would (`tests::renumbered`).
fn device(m: &std::fs::Metadata) -> u64 {
    #[cfg(test)]
    {
        m.dev() ^ tests::renumbered()
    }
    #[cfg(not(test))]
    m.dev()
}

fn identity_of(db: &File) -> io::Result<Identity> {
    let m = db.metadata()?;
    let len = (m.len() as usize).min(PRINT);
    let mut buf = vec![0u8; len];
    db.read_exact_at(&mut buf, 0)?;
    Ok(Identity {
        dev: device(&m),
        ino: m.ino(),
        print_len: len as u64,
        print: crate::crc::crc32c(0, &buf),
    })
}

/// Whether `db` is the file `id` names: the same device and inode, and the
/// same first bytes -- an inode a file let go of may be another's -- as
/// many as the file held when the times began, up to 4 KiB: for a
/// database a server made, its 8-byte signature, so by device and inode
/// alone until the times begin over beside a longer file.
fn is(db: &File, id: &Identity) -> bool {
    let Ok(m) = db.metadata() else {
        return false;
    };
    // A print is 4 KiB at most ([`identity_of`]): a longer one is no head's,
    // where it was as long as the file, a buffer of its bytes, and on a
    // 32-bit build `as usize` kept its low bits.
    if device(&m) != id.dev
        || m.ino() != id.ino
        || m.len() < id.print_len
        || id.print_len > PRINT as u64
    {
        return false;
    }
    let mut buf = vec![0u8; id.print_len as usize];
    db.read_exact_at(&mut buf, 0).is_ok() && crate::crc::crc32c(0, &buf) == id.print
}

/// What the head holds under its CRC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Head {
    generation: u64,
    slots: u64,
    id: Identity,
    epoch: u64,
    /// The newest entry kept as the epoch began: past it only the epoch's
    /// own entries count, at or before it those of the lives before
    /// ([`Lives`]).
    base: u64,
}

/// The lives before a head's own, oldest first: for each the last entry an
/// open kept of it, and its epoch. An entry at or before the head's base
/// counts only where it is of the epoch of the life its number falls in --
/// the first whose `upto` is at or past it -- so what an open cut never
/// counts again by lying at or before a later base: counted there whatever
/// its epoch, an entry an open had cut counted once the base passed its
/// number, as soon as a power cut left it in its slot under a head that
/// reached the disk before the ring it was written for
/// (`a_head_a_power_cut_kept_alone_counts_no_entry_an_open_cut`), or a
/// `Writes` of a writer two opens before put it there
/// (`a_note_of_a_writer_two_opens_before_written_late_times_nothing`).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Lives {
    /// The first entry that may count: those before it were of lives the
    /// head has no room for.
    floor: u64,
    /// `(upto, epoch)`, `upto` ascending and the last the head's base.
    of: Vec<(u64, u64)>,
}

impl Lives {
    /// Those of times begun: entry 0, which the open that begins them
    /// writes, of its epoch.
    fn begun() -> Lives {
        Lives {
            floor: 0,
            of: vec![(0, 0)],
        }
    }

    /// The epoch entry `n`, at or before the base, counts by.
    fn epoch_of(&self, n: u64) -> Option<u64> {
        if n < self.floor {
            return None;
        }
        let life = self.of.partition_point(|l| l.0 < n);
        self.of.get(life).map(|l| l.1)
    }

    /// The lives of the head an open goes on under, having kept entry
    /// `top` of those `head` counts: what each life left up to `top`, and
    /// no more -- the head's own life among them where `top` is past its
    /// base. The oldest go where there are more than the head has room
    /// for, their entries with them.
    fn kept(&self, head: &Head, top: u64) -> Option<Lives> {
        let epoch = match top > head.base {
            true => head.epoch,
            false => self.epoch_of(top)?,
        };
        let mut of: Vec<(u64, u64)> = self.of.iter().copied().filter(|l| l.0 < top).collect();
        match of.last_mut() {
            Some(last) if last.1 == epoch => last.0 = top,
            _ => of.push((top, epoch)),
        }
        let mut floor = self.floor;
        if let Some(gone) = of.len().checked_sub(LIVES + 1) {
            floor = of[gone].0.checked_add(1)?;
            of.drain(..=gone);
        }
        Some(Lives { floor, of })
    }
}

impl Head {
    fn encode(&self, lives: &Lives) -> [u8; HINT] {
        let mut b = [0u8; HINT];
        b[..8].copy_from_slice(MAGIC);
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[16..24].copy_from_slice(&self.generation.to_le_bytes());
        b[24..32].copy_from_slice(&self.slots.to_le_bytes());
        b[32..40].copy_from_slice(&self.id.dev.to_le_bytes());
        b[40..48].copy_from_slice(&self.id.ino.to_le_bytes());
        b[48..56].copy_from_slice(&self.id.print_len.to_le_bytes());
        b[56..60].copy_from_slice(&self.id.print.to_le_bytes());
        b[64..72].copy_from_slice(&self.epoch.to_le_bytes());
        b[72..80].copy_from_slice(&self.base.to_le_bytes());
        b[80..88].copy_from_slice(&lives.floor.to_le_bytes());
        b[88..96].copy_from_slice(&(lives.of.len() as u64).to_le_bytes());
        // `at` steps by 16 below `HINT`, which is `LIVES_AT` and 16 bytes a
        // life: 16 past it is `HINT` at most.
        for (life, at) in lives.of.iter().zip((LIVES_AT..HINT).step_by(16)) {
            #[allow(clippy::arithmetic_side_effects)]
            b[at..at + 8].copy_from_slice(&life.0.to_le_bytes());
            #[allow(clippy::arithmetic_side_effects)]
            b[at + 8..at + 16].copy_from_slice(&life.1.to_le_bytes());
        }
        let crc = head_crc(&b);
        b[60..64].copy_from_slice(&crc.to_le_bytes());
        b
    }

    /// A head of `slots` entries at least one -- what a ring can be laid
    /// out by -- and its lives, as a writer leaves them: one at least, in
    /// order, the last the base's. Or none.
    fn read(b: &[u8]) -> Option<(Head, Lives)> {
        let b = b.get(..HINT)?;
        // Each asked for a place of the head's words, under `HINT`: given
        // below, or a life's (`count` below).
        #[allow(clippy::arithmetic_side_effects)]
        let word = |at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
        #[allow(clippy::arithmetic_side_effects)]
        let half = |at: usize| u32::from_le_bytes(b[at..at + 4].try_into().unwrap());
        if &b[..8] != MAGIC || half(8) != VERSION || half(60) != head_crc(b) || word(24) == 0 {
            return None;
        }
        let head = Head {
            generation: word(16),
            slots: word(24),
            id: Identity {
                dev: word(32),
                ino: word(40),
                print_len: word(48),
                print: half(56),
            },
            epoch: word(64),
            base: word(72),
        };
        let count = usize::try_from(word(88)).ok().filter(|n| *n <= LIVES)?;
        // `LIVES` lives at most, which end at `HINT`: each life's two words
        // are in the head.
        #[allow(clippy::arithmetic_side_effects)]
        let of: Vec<(u64, u64)> = (LIVES_AT..LIVES_AT + 16 * count)
            .step_by(16)
            .map(|at| (word(at), word(at + 8)))
            .collect();
        let lives = Lives {
            floor: word(80),
            of,
        };
        let ordered = lives.of.windows(2).all(|w| w[0].0 < w[1].0);
        let based = lives.of.last().is_some_and(|l| l.0 == head.base);
        (ordered && based && lives.floor <= lives.of[0].0).then_some((head, lives))
    }

    #[cfg(test)]
    fn decode(b: &[u8]) -> Option<Head> {
        Head::read(b).map(|(head, _)| head)
    }

    /// The bytes of a file of this head's slots, if it can be one.
    fn size(&self) -> Option<usize> {
        usize::try_from(self.slots)
            .ok()?
            .checked_mul(SLOT)?
            .checked_add(HEAD)
    }
}

/// The CRC of a head's bytes but its own.
fn head_crc(b: &[u8]) -> u32 {
    crate::crc::crc32c(crate::crc::crc32c(0, &b[..60]), &b[64..HINT])
}

fn mix(mut x: u64) -> u64 {
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

/// An entry's check: its words under the file's generation. Never 0 for a
/// real one but once in 2^64, and a slot never written holds zeros.
fn check(generation: u64, e: &Entry) -> u64 {
    let mut x = 0x9e37_79b9_7f4a_7c15;
    for w in [
        e.mark.tail,
        e.mark.end,
        e.ms,
        e.last,
        e.n,
        e.epoch,
        generation,
    ] {
        x = mix(w ^ x);
    }
    x
}

/// One entry: the writes after the one before up to `last`, appended at
/// `ms`, noted where the file's appends stood at `mark`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Entry {
    n: u64,
    last: u64,
    ms: u64,
    epoch: u64,
    mark: Mark,
}

impl Entry {
    fn bytes(&self, generation: u64) -> [u8; SLOT] {
        let mut b = [0u8; SLOT];
        let words = [
            self.n,
            self.last,
            self.ms,
            self.epoch,
            self.mark.end,
            self.mark.tail,
            check(generation, self),
        ];
        // `i` under 7: its word within the slot's 56 bytes.
        for (i, w) in words.iter().enumerate() {
            #[allow(clippy::arithmetic_side_effects)]
            b[i * 8..i * 8 + 8].copy_from_slice(&w.to_le_bytes());
        }
        b
    }
}

/// What the entries are read from: a times file mapped to be read, or its
/// bytes (the fuzzer's [`read_bytes`]). `word(at)` is the word at byte
/// `at`, a multiple of 8 below the length: the callers check the length
/// against the head first.
trait Words {
    /// Whether a writer may be storing into the words as they are read --
    /// a mapping's -- so that an entry caught half way is read again.
    const LIVE: bool;
    fn word(&self, at: usize) -> u64;
}

impl Words for [u8] {
    const LIVE: bool = false;
    fn word(&self, at: usize) -> u64 {
        self.get(at..)
            .and_then(|b| b.first_chunk::<8>())
            .map_or(0, |b| u64::from_le_bytes(*b))
    }
}

/// A file's pages, mapped shared and read-only: what a `pwrite` stores is
/// seen here, and nothing stored here can fault for want of a block.
struct Map {
    ptr: *mut u8,
    len: usize,
}

// The times file's mapped pages, sent to another thread.
// SAFETY: the pages are the file's, read-only, reached only through
// `word`'s loads, and unmapped once, by the drop.
#[allow(unsafe_code)]
unsafe impl Send for Map {}
// The times file's mapped pages, shared between threads.
// SAFETY: as above; every access is a volatile load of an aligned word,
// and nothing of the process stores into the pages.
#[allow(unsafe_code)]
unsafe impl Sync for Map {}

extern "C" {
    fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, offset: i64) -> *mut u8;
    fn munmap(addr: *mut u8, len: usize) -> i32;
}

// `mmap`: the times file's pages, read-only.
#[allow(unsafe_code)]
impl Map {
    fn new(file: &File, len: usize) -> io::Result<Map> {
        use std::os::fd::AsRawFd;
        const PROT_READ: i32 = 1;
        const MAP_SHARED: i32 = 1;
        // SAFETY: no address is asked for, so the system picks one that
        // overlaps nothing of the process's; the descriptor is open across
        // the call. A failure is `MAP_FAILED`, checked below. The file is
        // `len` bytes long, set so before it is mapped (`Writer::open`) or
        // looked at (`Times::read`), and nothing cuts it: only a writer
        // under the database's `<file>.lock` sets its length, once, before
        // anything reads it, and a removal leaves a mapping its pages.
        let ptr = unsafe {
            mmap(
                std::ptr::null_mut(),
                len,
                PROT_READ,
                MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr as isize == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(Map { ptr, len })
    }

    fn bytes(&self, at: usize, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        // The head, asked for alone (`HINT` bytes from 0): in every mapping,
        // each at least a head long.
        #[allow(clippy::arithmetic_side_effects)]
        let end = at + n;
        for w in (at..end).step_by(8) {
            out.extend_from_slice(&self.word(w).to_le_bytes());
        }
        out.truncate(n);
        out
    }
}

// A volatile load of a word of the mapped pages.
#[allow(unsafe_code)]
impl Words for Map {
    const LIVE: bool = true;
    // Its one sum: a word of a slot or of the head, under the mapping's
    // length ([`slot_at`], [`Map::bytes`]), which `isize::MAX` bounds.
    #[allow(clippy::arithmetic_side_effects)]
    fn word(&self, at: usize) -> u64 {
        assert!(at.is_multiple_of(8) && at + 8 <= self.len);
        // SAFETY: in bounds and aligned (the mapping is page-aligned), live
        // for as long as `&self`, and valid to read: the mapping is
        // read-only, which is all a load asks of it -- an `AtomicU64` over
        // it asked for memory that may be written too
        // (`AtomicU64::from_ptr`). Volatile, one load a call: the kernel
        // changes the pages under it as a writer's `pwrite` lands -- this
        // process's or another's -- so no load is assumed to give what the
        // one before gave; a word caught between two is what the checks
        // are for (`read_slot`).
        unsafe { std::ptr::read_volatile(self.ptr.add(at) as *const u64) }
    }
}

/// A mapping an open to write reads ([`Writer::open`]): no writer of this
/// open stores into it yet, so an entry that fails its check is read once
/// rather than 64 times, 56 of them after a yield -- for each torn slot of
/// a ring an open reads whole. A store still on its way from a writer
/// before, in this process, is of an epoch the open moves past.
struct Still<'a>(&'a Map);

impl Words for Still<'_> {
    const LIVE: bool = false;
    fn word(&self, at: usize) -> u64 {
        self.0.word(at)
    }
}

// `munmap`: the times file's pages let go of.
#[allow(unsafe_code)]
impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: what `mmap` made, unmapped once; every reference into it
        // borrows `self`.
        unsafe { munmap(self.ptr, self.len) };
    }
}

/// Every head's `slots` is 1 at least, and `HEAD + slots * SLOT` fits: the
/// file's length, which a head read is held to ([`Head::size`]) and a
/// writer's was checked as it was made ([`Writer::opened`]).
#[allow(clippy::arithmetic_side_effects)]
fn slot_at(n: u64, slots: u64) -> usize {
    HEAD + (n % slots) as usize * SLOT
}

/// The words of the slot at byte `at`, and its check word.
fn words_at<W: Words + ?Sized>(map: &W, at: usize) -> (Entry, u64) {
    // A slot's place ([`slot_at`]): its 56 bytes are in the file, each word
    // 8 to 48 past it.
    #[allow(clippy::arithmetic_side_effects)]
    let e = Entry {
        n: map.word(at),
        last: map.word(at + 8),
        ms: map.word(at + 16),
        epoch: map.word(at + 24),
        mark: Mark {
            end: map.word(at + 32),
            tail: map.word(at + 40),
        },
    };
    #[allow(clippy::arithmetic_side_effects)]
    let check = map.word(at + 48);
    (e, check)
}

/// Whether `e` counts under `head`: of the one epoch that counts at its
/// number -- the head's own past the base, where the entries a process
/// before wrote past what its open kept are an epoch before, and at or
/// before it that of the life the open kept there ([`Lives`]).
fn counts(head: &Head, lives: &Lives, e: &Entry) -> bool {
    match e.n > head.base {
        true => e.epoch == head.epoch,
        false => lives.epoch_of(e.n) == Some(e.epoch),
    }
}

/// Entry `n` as it stands, if a whole one of the file's generation is
/// there and counts. Where the slot holds entry `n` and its check fails it
/// is read again a few times: a writer's `pwrite` caught half way ends
/// within them; one torn by a power cut stays torn. A check word of zero
/// is a slot never written -- a real entry's is one in 2^64 -- read once.
fn read_slot<W: Words + ?Sized>(map: &W, head: &Head, lives: &Lives, n: u64) -> Option<Entry> {
    let at = slot_at(n, head.slots);
    for round in 0..64 {
        // The slot's last word, in the file ([`words_at`]).
        #[allow(clippy::arithmetic_side_effects)]
        let c1 = map.word(at + 48);
        let (e, c2) = words_at(map, at);
        if c1 == c2 && (e.n != n || c1 == 0) {
            // Another wrap's, never written, or another file's.
            return None;
        }
        if e.n == n && c1 == c2 && c1 == check(head.generation, &e) {
            return counts(head, lives, &e).then_some(e);
        }
        if !W::LIVE {
            return None;
        }
        if round < 8 {
            std::hint::spin_loop();
        } else {
            std::thread::yield_now();
        }
    }
    None
}

/// The newest entry: from the hint on, while the next is whole and later.
fn newest<W: Words + ?Sized>(map: &W, head: &Head, lives: &Lives) -> Option<Entry> {
    let hint = map.word(HINT);
    let mut e = read_slot(map, head, lives, hint).or_else(|| {
        // A hint a wrap of the ring went past, or a power cut kept the
        // entries and not it: the newest whole entry of the ring, looked
        // for once.
        (0..head.slots)
            .filter_map(|i| {
                // A slot of the head's, in the file ([`slot_at`]).
                #[allow(clippy::arithmetic_side_effects)]
                let at = HEAD + i as usize * SLOT;
                read_slot(map, head, lives, map.word(at))
            })
            .max_by_key(|e| e.n)
    })?;
    for _ in 0..head.slots {
        match e
            .n
            .checked_add(1)
            .and_then(|n| read_slot(map, head, lives, n))
        {
            Some(next) if next.last > e.last => e = next,
            _ => break,
        }
    }
    Some(e)
}

/// The entry before `e`, where it leads to `e`.
fn before<W: Words + ?Sized>(map: &W, head: &Head, lives: &Lives, e: &Entry) -> Option<Entry> {
    let n = e.n.checked_sub(1)?;
    read_slot(map, head, lives, n).filter(|p| p.last < e.last)
}

fn generation() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64);
    let here = &nanos as *const u64 as u64;
    mix(nanos ^ mix((std::process::id() as u64) << 32 ^ here))
}

/// What writes the times as a feed hands them over: a database's sink
/// holds it, under the database's `<file>.lock`. Holds the file's
/// descriptor, and no mapping. What it notes it keeps for its caller to
/// write ([`Self::writes`]).
pub struct Writer {
    file: Arc<File>,
    head: Head,
    /// The newest entry, and whether it is still this writer's alone --
    /// noted and not yet handed out ([`Self::writes`]): only then is it
    /// extended in place.
    top: Entry,
    mine: bool,
    /// The entries noted since the last [`Self::writes`], each with its
    /// place in the file, and the hint to store once they are. Its buffer
    /// is kept from note to note.
    queued: Vec<(u64, [u8; SLOT])>,
    hint: Option<u64>,
}

/// An entry's place in the file, and its bytes.
type Slot = (u64, [u8; SLOT]);

/// Entries a [`Writer`] noted, to be written by the caller of a write
/// behind the database's lock or of its durability, once that lock is let
/// go, before that call's own write to the file. Not under it: a `pwrite`
/// changes the file's modification time, which takes a handle on the file
/// system's journal (ext4's), and a commit of the database's own fsync can
/// hold that for milliseconds, every writer waiting meanwhile -- under
/// `--sync 250`, a pwrite an entry under the lock wrote 3-10% fewer rows.
///
/// Each entry is in one `Writes` alone, never written again with other
/// words (`Writer::writes`): the `Writes` of two writers may reach the
/// file in either order, and an entry whose `Writes` never does -- a
/// durability dropped unrun, a panic, a kill -- is a gap, the times after
/// it leading back to no entry before. Nor need it reach the file before
/// the bytes it times: a durability writes every writer's pending bytes,
/// whose entries their own callers write, and a reader takes an entry only
/// where the file holds the bytes it was noted after.
#[must_use]
pub struct Writes {
    file: Arc<File>,
    /// The entries: up to two here -- a note's as a rule, a write's under
    /// `--sync always` -- or every one in `more`, so that a note allocates
    /// nothing under the database's lock but where it hands over three or
    /// more (a write behind's, once in 64 KiB appended, or a sync's).
    two: [Slot; 2],
    held: usize,
    more: Vec<Slot>,
    hint: Option<u64>,
}

impl Writes {
    /// Each run of entries in slots one after another in one `pwrite` --
    /// a note's, as a rule, but where the ring wraps -- then the hint.
    pub fn write(&self) -> io::Result<()> {
        if self.more.is_empty() {
            write_runs(&self.file, &self.two[..self.held], &mut [0; 2 * SLOT])?;
        } else {
            // A `Vec` of 64-byte slots: 56 bytes a slot are under `isize::MAX`.
            #[allow(clippy::arithmetic_side_effects)]
            write_runs(&self.file, &self.more, &mut vec![0; self.more.len() * SLOT])?;
        }
        if let Some(n) = self.hint {
            self.file.write_all_at(&n.to_le_bytes(), HINT as u64)?;
            #[cfg(test)]
            tests::wrote(HINT as u64, &n.to_le_bytes());
        }
        Ok(())
    }

    /// Whether `w` handed it out: an error writing it is news of `w`'s
    /// file alone.
    pub fn is_of(&self, w: &Writer) -> bool {
        Arc::ptr_eq(&self.file, &w.file)
    }

    /// How many entries it holds: two at most, or a `Vec`'s length.
    #[allow(clippy::arithmetic_side_effects)]
    pub fn len(&self) -> usize {
        self.held + self.more.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

thread_local! {
    /// The fsyncs of the times this thread ran ([`synced_here`]).
    static SYNCED_HERE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// How many fsyncs of the times this thread has run, their directory's
/// that makes their removal or their making durable among them
/// ([`dir_synced`]): what a test of another crate holds an open under the
/// database's lock to (fennec-http's
/// `what_settles_the_times_under_the_lock_syncs_none`).
#[doc(hidden)]
pub fn synced_here() -> u64 {
    SYNCED_HERE.with(|n| n.get())
}

/// The times' fsync, an open's ([`Writer::open`]). A test follows what
/// each leaves on the disk (`tests::ON_DISK`), which is what a power cut
/// after it can bring back and nothing older: every fsync of the times
/// goes through here, as every `pwrite` of them is told to `tests::wrote`.
/// A history of the crash model takes it in the device's place
/// (`tests::Disk`), 4 ms each on a Mac for every open of every history.
/// Its error is the open's: it ends the times and nothing asks again, a
/// second fsync answering for pages the kernel let go of at the first.
fn synced(file: &File) -> io::Result<()> {
    // One an fsync: no thread runs 2^64.
    #[allow(clippy::arithmetic_side_effects)]
    SYNCED_HERE.with(|n| n.set(n.get() + 1));
    #[cfg(test)]
    if tests::sync_fails() {
        return Err(io::Error::other("the times' fsync, failed by its test"));
    }
    #[cfg(test)]
    if tests::synced(file) {
        return Ok(());
    }
    file.sync_data()
}

/// The directory of the times at `path` synced, so that the name is on the
/// disk as it now stands -- removed, or made anew -- and no times it named
/// before, ended by an unlink no sync followed, can come back under it: a
/// removal's ([`remove_durably`]) and that of an open that found no head
/// ([`Writer::open`]), counted with the times' fsyncs ([`synced_here`]),
/// never under the database's lock. A history of the crash model, whose
/// disk holds one file from its start, takes it in the device's place.
fn dir_synced(path: &Path) -> io::Result<()> {
    // One a sync, as `synced` counts.
    #[allow(clippy::arithmetic_side_effects)]
    SYNCED_HERE.with(|n| n.set(n.get() + 1));
    #[cfg(test)]
    if tests::sync_fails() {
        return Err(io::Error::other(
            "the times' directory sync, failed by its test",
        ));
    }
    #[cfg(test)]
    if tests::dir_synced() {
        return Ok(());
    }
    crate::fs::sync_dir(path).map_err(|e| io::Error::other(e.to_string()))
}

/// The times beside `db` removed, and their directory synced, before it
/// returns: what a database's own open does with times it could not open,
/// make or settle (fennec-http's `FileTimes::end`), holding no lock. It
/// then serves with none, and a write it makes is durable while the
/// unlink may still be the file system's to commit -- btrfs's fsync of
/// one file leaves a sibling's unlink to its next transaction -- so a
/// power cut brought the times back as the disk held them: the head
/// before, never settled, and the entry of a write a kill lost, which the
/// write made again byte for byte held, and the next open kept
/// (`times_an_open_could_not_open_are_gone_before_it_serves`). None there,
/// the directory is synced all the same: a writer's failed write unlinked
/// them with no sync, and an open that then cannot make them -- no
/// descriptor, no inode, a directory refusing the create -- fails before
/// its own sync of it, so that unlink came undone the same way
/// (`times_a_writer_ended_are_gone_before_an_open_that_cannot_make_them_serves`).
/// Only a name no file can have ([`crate::fs::no_such_name`]) needs none:
/// nothing can come back under it. Its error, the removal's or the
/// directory's sync's, names the file: the open fails with it, as
/// `fs::forget_times_unless_kept` fails an open that keeps none. Counted
/// with the times' fsyncs ([`synced_here`]), none of which runs under
/// the database's lock. Whether they were there.
pub fn remove_durably(db: &Path) -> io::Result<bool> {
    let path = path_for(db);
    let there = match std::fs::remove_file(&path) {
        Ok(()) => true,
        Err(e) if crate::fs::no_such_name(&e) => return Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            let why = format!("cannot remove {}: {e}", path.display());
            return Err(io::Error::new(e.kind(), why));
        }
    };
    dir_synced(&path).map_err(|e| {
        io::Error::other(format!(
            "cannot make the removal of {} durable: {e}",
            path.display()
        ))
    })?;
    Ok(there)
}

/// `entries` into `file`, those in slots one after another in one `pwrite`
/// through `run`, which holds them all.
fn write_runs(file: &File, entries: &[Slot], run: &mut [u8]) -> io::Result<()> {
    let (mut at, mut len) = (0, 0);
    for (place, bytes) in entries {
        // A slot's place in the file and the run's slots after it, in the
        // file too ([`slot_at`]).
        #[allow(clippy::arithmetic_side_effects)]
        let next = at + len as u64;
        if len > 0 && *place != next {
            file.write_all_at(&run[..len], at)?;
            #[cfg(test)]
            tests::wrote(at, &run[..len]);
            len = 0;
        }
        if len == 0 {
            at = *place;
        }
        // `run` holds a slot for every entry (`Writes::write`), `len` those
        // before this one in the run.
        #[allow(clippy::arithmetic_side_effects)]
        {
            run[len..len + SLOT].copy_from_slice(bytes);
            len += SLOT;
        }
    }
    if len > 0 {
        file.write_all_at(&run[..len], at)?;
        #[cfg(test)]
        tests::wrote(at, &run[..len]);
    }
    Ok(())
}

impl Writer {
    /// The times beside `db`, a database whose last write is `now`, as it
    /// is opened to be written, settled before a write of this open can
    /// reach the file: the newest entry that counts and that the file
    /// holds is kept ([`kept`]), under a head of an epoch past every one
    /// the ring holds, so that no entry past it counts again -- one noted
    /// for a write a crash lost, or past a gap a `Writes` never written
    /// left, or still on its way from a writer before. Its own sink's
    /// writes are what a sink notes ([`Self::note`]). A database's own
    /// open, which holds no lock anyone waits on: under one, the times are
    /// opened by [`Self::replaced`] or go on by [`Self::again`].
    ///
    /// **What an open syncs.** One fsync, after its head's write, wherever
    /// a head was there, kept or begun over: the head before may count an
    /// entry this one cuts, and until this one is on the disk a power cut
    /// brings that one back, after this open's writes have taken the lost
    /// ones' place. Every such open, whether it cut anything or not: the
    /// head it found may be one an open before wrote to cut an entry, and
    /// died before syncing
    /// (`an_open_killed_before_its_heads_fsync_leaves_no_cut_entry_to_count_again`).
    /// And whichever file the head it found names: one that names another
    /// may be this file's. It names a device by its number, which is the
    /// boot's or the mount's ([`device`]): a machine up with the device
    /// numbered anew begins the times over here, and up under the first
    /// number again it finds that head, where the disk still holds it,
    /// naming this file with every entry it counted
    /// (`times_begun_over_under_another_device_number_lend_no_lost_writes_time`).
    /// A head that begins as one and cannot be read, a later version's, is
    /// taken the same way. One fsync is enough, and its order with the
    /// ring's pages of no account: a head kept counts nothing the one
    /// before did not ([`Lives`]), and one begun over nothing written
    /// before it. Where nothing that begins as a head was there -- none,
    /// made here, or what an open killed before this sync made -- their
    /// directory's instead, before the head's write: times a writer ended
    /// under a lock were unlinked with no sync, and until a sync of their
    /// directory a power cut brings them back in the place of these, with
    /// the entry of a write a kill lost that this open's writes made again
    /// (`times_a_writer_ended_are_gone_once_an_open_makes_them_anew`). So
    /// every such open syncs once, its head or, at a database's first open
    /// that keeps times, the first after they ended and the first after a
    /// death left them holding no head, their directory.
    pub fn open(db: &Path, now: u64, slots: u64) -> io::Result<Writer> {
        Writer::opened(db, now, slots, false)
    }

    /// [`Self::open`] by a caller that holds a lock others wait on -- the
    /// database's, every writer and reader of it waiting: beside a file
    /// renamed into the database's place, a compaction's, a rewrite's or
    /// an image adopted, its last write `now`. No fsync of the times may
    /// run there, and none does beside such a file. No head names it, in
    /// the page cache or on the disk, under whatever number its device
    /// goes by: its inode is one no head was written beside. So the times
    /// begin over unsynced, and the head they replace, back after a power
    /// cut, is another file's still -- to an open that then syncs its own
    /// ([`Self::open`]). A head that does name the file is settled as an
    /// open settles it, fsync and all: none was seen there, and the fsync
    /// is the lesser harm.
    pub fn replaced(db: &Path, now: u64, slots: u64) -> io::Result<Writer> {
        Writer::opened(db, now, slots, true)
    }

    /// [`Self::open`], or `locked`, [`Self::replaced`].
    fn opened(db: &Path, now: u64, slots: u64, locked: bool) -> io::Result<Writer> {
        // A ring of a slot at least, whose bytes a `usize` counts: every
        // slot's place below is then in the file ([`slot_at`]).
        let size = usize::try_from(slots)
            .ok()
            .filter(|&n| n > 0)
            .and_then(|n| n.checked_mul(SLOT)?.checked_add(HEAD))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("times of {slots} slots"),
                )
            })? as u64;
        let db_file = File::open(db)?;
        let len = db_file.metadata()?.len();
        let opened = Mark::of_file(&db_file, len)?;
        let path = path_for(db);
        let file =
            crate::fs::private_beside(OpenOptions::new().read(true).write(true).create(true))
                .open(&path)?;
        if file.metadata()?.len() != size {
            file.set_len(size)?;
        }
        // Its own head where it names this file: by the bytes it named,
        // which the file still begins with however long it has grown.
        let (own, begun, kept) = {
            let map = Map::new(&file, size as usize)?;
            let found = map.bytes(0, HINT);
            let begun = found[..8] == MAGIC[..];
            match Head::read(&found) {
                Some((head, lives)) => {
                    let own = is(&db_file, &head.id);
                    let held = |m: &Mark| m.held_in(&db_file, len);
                    let kept = (own && head.slots == slots)
                        .then(|| kept(&Still(&map), head, &lives, held, len, now))
                        .flatten();
                    (own, begun, kept)
                }
                // What begins as a head and is none this binary reads -- a
                // later version's, one a power cut tore -- may be this
                // file's, and come back as it was.
                None => (begun, begun, None),
            }
        };
        let mut w = Writer {
            file: Arc::new(file),
            head: Head {
                generation: 0,
                slots,
                id: identity_of(&db_file)?,
                epoch: 0,
                base: 0,
            },
            top: Entry {
                n: 0,
                last: now,
                ms: UNKNOWN,
                epoch: 0,
                mark: opened,
            },
            mine: false,
            queued: Vec::new(),
            hint: None,
        };
        let Some(k) = kept else {
            // None to keep: a head of its own, the writes up to `now` with
            // no time. Synced wherever the one it replaces may be this
            // file's: that one, back after a power cut, counts every entry
            // it did
            // (`times_started_over_beside_their_own_file_lend_no_lost_writes_time`).
            // To an open that holds no lock, any head may: one that names
            // another device's file is this one's under that number. Where
            // none was -- made here, or left by an open killed before this
            // sync -- the name may still be the disk's for times ended
            // under a lock with no sync, a lost write's entry among them,
            // back at a power cut after this open's writes
            // (`times_a_writer_ended_are_gone_once_an_open_makes_them_anew`):
            // their directory, before anything is written in them.
            if !begun && !locked {
                dir_synced(&path).map_err(|e| {
                    io::Error::other(format!("cannot make {} durable: {e}", path.display()))
                })?;
            }
            w.begin(now, opened)?;
            if own || (begun && !locked) {
                synced(&w.file)?;
            }
            return Ok(w);
        };
        (w.head, w.top) = (k.head, k.top);
        w.store_head(&k.lives)?;
        synced(&w.file)?;
        if w.top.last < now {
            // Writes the file holds past every entry it holds -- written
            // through as they were appended, a kill before their entry,
            // or by a database that kept none -- have none.
            w.push(now, UNKNOWN, opened);
            w.writes().map_or(Ok(()), |q| q.write())?;
        }
        Ok(w)
    }

    /// The same file started again at write `now` by the process that
    /// opened these times -- an image adopted into the database's place and
    /// its feed begun at the image's last write, under the database's lock
    /// -- where an open would read the ring and sync its head. There is
    /// nothing to settle: no death lies between this writer's open and
    /// here, so no entry is one for a write a crash lost, under this head
    /// or any the disk may still hold. The writes up to `now` past its
    /// newest entry get no time; started before that entry -- an image of
    /// fewer writes than were noted -- the times begin over, unsynced: the
    /// head they replace counts entries of this process alone. A file that
    /// is not the one it was opened beside is one renamed into its place
    /// ([`Self::replaced`]).
    pub fn again(mut self, db: &Path, now: u64) -> io::Result<Writer> {
        let db_file = File::open(db)?;
        if !is(&db_file, &self.head.id) {
            let slots = self.head.slots;
            drop(self);
            return Writer::replaced(db, now, slots);
        }
        let opened = Mark::of_file(&db_file, db_file.metadata()?.len())?;
        if now < self.top.last {
            self.begin(now, opened)?;
        } else if now > self.top.last {
            self.push(now, UNKNOWN, opened);
        }
        self.writes().map_or(Ok(()), |q| q.write())?;
        Ok(self)
    }

    /// The times begun: a head of a new generation, under which nothing
    /// written before is an entry, and entry 0, the writes up to `now` with
    /// no time. The entry first: a head with no entry under it is begun
    /// over by the next open.
    fn begin(&mut self, now: u64, opened: Mark) -> io::Result<()> {
        self.head = Head {
            generation: generation(),
            epoch: 0,
            base: 0,
            ..self.head
        };
        self.top = Entry {
            n: 0,
            last: now,
            ms: UNKNOWN,
            epoch: 0,
            mark: opened,
        };
        (self.mine, self.hint) = (false, None);
        self.queued.clear();
        self.store(self.top);
        self.writes().map_or(Ok(()), |q| q.write())?;
        self.store_head(&Lives::begun())
    }

    /// Its writes fail from here on, as a full disk's would: for a test of
    /// what an error writing a note does (fennec-http's
    /// `a_note_that_cannot_be_written_ends_the_times_of_its_writer_alone`),
    /// which no test seam of this crate's reaches from another.
    #[doc(hidden)]
    pub fn refuse_writes(&mut self) -> io::Result<()> {
        self.file = Arc::new(File::open("/dev/null")?);
        Ok(())
    }

    fn store_head(&self, lives: &Lives) -> io::Result<()> {
        let mut b = [0u8; HINT + 8];
        b[..HINT].copy_from_slice(&self.head.encode(lives));
        b[HINT..].copy_from_slice(&self.top.n.to_le_bytes());
        self.file.write_all_at(&b, 0)?;
        #[cfg(test)]
        tests::wrote(0, &b);
        Ok(())
    }

    /// An entry queued for its slot, whole: written in one `pwrite` with
    /// those beside it ([`Writes::write`]), a reader meets the whole of it
    /// or fails its check. Stored again before it is handed out, the newest
    /// -- extended in place -- takes the place of what was queued for it.
    fn store(&mut self, e: Entry) {
        let at = slot_at(e.n, self.head.slots) as u64;
        let bytes = e.bytes(self.head.generation);
        match self.queued.last_mut() {
            Some(last) if last.0 == at => last.1 = bytes,
            _ => self.queued.push((at, bytes)),
        }
    }

    /// The entries noted since this was last asked, for the caller to write
    /// ([`Writes`]); `None` where there are none. The newest of them is no
    /// longer extended in place: a note after it in the same millisecond
    /// takes an entry of its own. Extended, two copies of one slot went out
    /// in two `Writes`, and the older reaching the file last -- two
    /// durabilities run in the other order, or the newer never run -- left
    /// the slot short of the writes the entry after it starts from, those
    /// writes then sent with that entry's time, an hour later on a quiet
    /// primary (`two_notes_of_one_millisecond_written_in_the_other_order`).
    pub fn writes(&mut self) -> Option<Writes> {
        if self.queued.is_empty() && self.hint.is_none() {
            return None;
        }
        self.mine = false;
        let mut two = [(0, [0; SLOT]); 2];
        let (held, more) = match self.queued.len() {
            n @ 0..=2 => {
                two[..n].copy_from_slice(&self.queued);
                (n, Vec::new())
            }
            // A copy, the writer's buffer kept for the notes after.
            _ => (0, self.queued.to_vec()),
        };
        self.queued.clear();
        Some(Writes {
            file: Arc::clone(&self.file),
            two,
            held,
            more,
            hint: self.hint.take(),
        })
    }

    /// The record holding writes `first` to `last`, appended at `ms`, the
    /// file's appends standing at `mark` once it was appended. The writes
    /// between the last noted and `first` -- let go of by the feed before
    /// they were noted -- get no time. Kept until [`Self::writes`] hands it
    /// out.
    pub fn note(&mut self, first: u64, last: u64, ms: u64, mark: Mark) {
        if last <= self.top.last {
            return;
        }
        // Below `last` by the return above, so `+ 1` fits a `u64`.
        #[allow(clippy::arithmetic_side_effects)]
        let next = self.top.last + 1;
        if first > next {
            // Past `next`, so 2 at least.
            #[allow(clippy::arithmetic_side_effects)]
            self.push(first - 1, UNKNOWN, mark);
        }
        if self.mine && self.top.ms == ms {
            self.top.last = last;
            self.top.mark = mark;
            self.store(self.top);
        } else {
            self.push(last, ms, mark);
        }
    }

    /// No time for the writes up to `last`.
    pub fn gap(&mut self, last: u64, mark: Mark) {
        self.note(last, last, UNKNOWN, mark)
    }

    fn push(&mut self, last: u64, ms: u64, mark: Mark) {
        #[allow(clippy::arithmetic_side_effects)]
        let e = Entry {
            // No overflow: an open keeps no entry numbered [`MOST`] or
            // past it, whatever bytes it reads ([`kept`]).
            n: self.top.n + 1,
            last,
            ms,
            epoch: self.head.epoch,
            mark,
        };
        self.store(e);
        self.top = e;
        self.mine = true;
        if e.n.is_multiple_of(HINT_EVERY) {
            self.hint = Some(e.n);
        }
    }
}

impl Drop for Writer {
    /// What it still holds written, and the hint at the newest entry, for
    /// the next open's and readers' walk.
    fn drop(&mut self) {
        if let Some(w) = self.writes() {
            let _ = w.write();
        }
        let _ = self
            .file
            .write_all_at(&self.top.n.to_le_bytes(), HINT as u64);
        #[cfg(test)]
        tests::wrote(HINT as u64, &self.top.n.to_le_bytes());
    }
}

/// What an open keeps of its times ([`kept`]).
struct Kept {
    /// The head to go on under, and its lives: an epoch past every one in
    /// the ring, its base the entry kept.
    head: Head,
    lives: Lives,
    top: Entry,
}

/// The newest entry `head` counts that the database file -- `len` bytes,
/// its last write `now`, `held` whether it holds a mark -- holds, for an
/// open to go on from, and the head to go on under. `None` where none
/// holds: the times start over.
///
/// Every slot is read, once (3.5 MiB at most, an open's alone), for two
/// things a walk from the hint does not give. The epoch is moved past
/// every one the ring holds, not the head's alone: an entry past a gap --
/// a `Writes` never written, a page a power cut lost -- is met by no walk,
/// and left its epoch it counted again once the next process's write was
/// made byte for byte at its place
/// (`an_entry_past_a_gap_never_survives_the_open`); and a head a power cut
/// lost leaves entries of the epoch it named, which the next move would
/// otherwise give again. And the entry kept is the newest that holds
/// wherever it lies, not the first a walk back from the newest reaches:
/// that walk ends at a gap, and with every entry it met past the file's
/// end the open kept none, the times of every write before the gap thrown
/// away with them (`a_gap_past_every_entry_kept_loses_no_time_before_it`).
fn kept<W: Words + ?Sized>(
    map: &W,
    head: Head,
    lives: &Lives,
    held: impl Fn(&Mark) -> bool,
    len: u64,
    now: u64,
) -> Option<Kept> {
    // The entries the file may hold, each in its own slot: those past its
    // end or its last write are the ones a crash lost, as a rule all there
    // are to pass over.
    let whole = |at: usize| {
        let (e, c) = words_at(map, at);
        (c != 0 && c == check(head.generation, &e) && slot_at(e.n, head.slots) == at).then_some(e)
    };
    let may_hold =
        |e: &Entry| e.n < MOST && e.last <= now && e.mark.end <= len && counts(&head, lives, e);
    // Each of the head's slots, in the file ([`slot_at`]).
    #[allow(clippy::arithmetic_side_effects)]
    let slots = || (0..head.slots).map(|i| HEAD + i as usize * SLOT);
    let lived = lives.of.iter().map(|l| l.1).max().unwrap_or(0);
    let (mut epoch, mut top) = (head.epoch.max(lived), None::<Entry>);
    for e in slots().filter_map(whole) {
        epoch = epoch.max(e.epoch);
        if may_hold(&e) && top.is_none_or(|t| e.n > t.n) {
            top = Some(e);
        }
    }
    let mut top = top?;
    if !held(&top.mark) {
        // Other bytes where it was noted, within the file's length: a
        // binary that kept no times wrote there. The newest of the rest,
        // each read from the file once.
        let mut rest: Vec<Entry> = slots()
            .filter_map(whole)
            .filter(|e| may_hold(e) && e.n < top.n)
            .collect();
        rest.sort_unstable_by_key(|e| std::cmp::Reverse(e.n));
        top = rest.into_iter().find(|e| held(&e.mark))?;
    }
    Some(Kept {
        lives: lives.kept(&head, top.n)?,
        head: Head {
            epoch: epoch.checked_add(1)?,
            base: top.n,
            ..head
        },
        top,
    })
}

/// The times of the writes after a point, read for a reader of the file's
/// records.
#[derive(Debug)]
pub struct Times {
    /// The last write before the first run: nothing at or before it has a
    /// time here.
    fence: u64,
    /// `(last, ms)`, ascending: each run's writes from the one before's
    /// `last` on, up to its own.
    runs: Vec<(u64, u64)>,
}

impl Times {
    /// The times beside the database file `db` (`path` its name) of the
    /// writes after `since` that `bytes` -- the file as its reader maps it
    /// -- hold, as far as the entries lead back to it: none where the file
    /// beside it is missing, names another file, or holds no entry reaching
    /// past `since` that the file holds.
    pub fn read(db: &File, path: &Path, since: u64, bytes: &[u8]) -> Option<Times> {
        let file = File::open(path_for(path)).ok()?;
        let len = usize::try_from(file.metadata().ok()?.len()).ok()?;
        if len < HEAD + SLOT {
            return None;
        }
        let map = Map::new(&file, len).ok()?;
        let (head, lives) = Head::read(&map.bytes(0, HINT))?;
        if head.size() != Some(len) || !is(db, &head.id) {
            return None;
        }
        Times::of_entries(&map, &head, &lives, bytes, since)
    }

    fn of_entries<W: Words + ?Sized>(
        map: &W,
        head: &Head,
        lives: &Lives,
        bytes: &[u8],
        since: u64,
    ) -> Option<Times> {
        // The newest entry the file holds: one noted ahead of bytes not yet
        // written is passed over, and so is one for writes a crash lost
        // that another record took the place of.
        let mut e = newest(map, head, lives)?;
        while !e.mark.held_by(bytes) {
            e = before(map, head, lives, &e)?;
        }
        let mut runs = Vec::new();
        let fence = loop {
            if e.last <= since {
                break e.last;
            }
            runs.push((e.last, e.ms));
            match before(map, head, lives, &e).filter(|p| p.mark.held_by(bytes)) {
                Some(p) => e = p,
                // Where it starts is gone: its run is no one's.
                None => {
                    runs.pop();
                    break e.last;
                }
            }
        };
        runs.reverse();
        Some(Times { fence, runs })
    }

    /// When the record whose last write is `last` was appended, if it is
    /// known.
    pub fn of(&self, last: u64) -> Option<u64> {
        if last <= self.fence {
            return None;
        }
        let k = self.runs.partition_point(|&(l, _)| l < last);
        self.runs
            .get(k)
            .map(|&(_, ms)| ms)
            .filter(|&ms| ms != UNKNOWN)
    }
}

/// The fuzzer's way in (`fennec-fuzz`'s `times` target): `times`, a times
/// file's bytes, read as [`Times::read`] reads one beside `db`, a database
/// file's bytes, but for the head's naming of the file -- an inode no input
/// can know -- and the times of every write after `since` asked.
#[doc(hidden)]
pub fn read_bytes(times: &[u8], db: &[u8], since: u64) -> Option<Vec<Option<u64>>> {
    let (head, lives) = Head::read(times)?;
    if head.size() != Some(times.len()) {
        return None;
    }
    let t = Times::of_entries(times, &head, &lives, db, since)?;
    let top = t.runs.last().map_or(since, |r| r.0);
    Some(
        (since..=top.min(since.saturating_add(1 << 12)))
            .map(|l| t.of(l))
            .collect(),
    )
}

/// The fuzzer's way in to an open: `times` settled as [`Writer::open`]
/// settles a times file beside `db`, a database file's bytes whose last
/// write is `now` -- every slot read, the newest entry held kept, the head
/// to go on under made and read back -- but for the head's naming of the
/// file and the writes to it. The number the writer's next entry takes and
/// its epoch, or none where the times start over.
#[doc(hidden)]
pub fn settled(times: &[u8], db: &[u8], now: u64) -> Option<(u64, u64)> {
    let (head, lives) = Head::read(times)?;
    if head.size() != Some(times.len()) {
        return None;
    }
    let held = |m: &Mark| m.held_by(db);
    let k = kept(times, head, &lives, held, db.len() as u64, now)?;
    let again = Head::read(&k.head.encode(&k.lives));
    assert!(
        again == Some((k.head, k.lives)),
        "a head an open writes reads back"
    );
    // Under `MOST`, as `kept` keeps an entry.
    #[allow(clippy::arithmetic_side_effects)]
    let next = k.top.n + 1;
    Some((next, k.head.epoch))
}

/// The fuzzer's other way in: `times` with its head's CRC and every slot's
/// check made anew -- where its magic and version are a head's and it is
/// as long as its slots say -- so that a mutation reaches what is read past
/// them, the way `engine::resum_all` lets one reach past a record's sum.
#[doc(hidden)]
pub fn resum(times: &mut [u8]) {
    let Some(b) = times.get_mut(..HINT) else {
        return;
    };
    if &b[..8] != MAGIC {
        return;
    }
    let crc = head_crc(b);
    b[60..64].copy_from_slice(&crc.to_le_bytes());
    let Some((head, _)) = Head::read(times) else {
        return;
    };
    if head.size() != Some(times.len()) {
        return;
    }
    // `at` steps a slot at a time from `HEAD`, the length a head and a
    // whole number of slots: each slot's 56 bytes, word `i` of 7, are in it.
    for at in (HEAD..times.len()).step_by(SLOT) {
        #[allow(clippy::arithmetic_side_effects)]
        let w = |i: usize| times.word(at + i * 8);
        let e = Entry {
            n: w(0),
            last: w(1),
            ms: w(2),
            epoch: w(3),
            mark: Mark {
                end: w(4),
                tail: w(5),
            },
        };
        #[allow(clippy::arithmetic_side_effects)]
        times[at..at + SLOT].copy_from_slice(&e.bytes(head.generation));
    }
}

/// A times file as another process would have written it beside the
/// same bytes: its head's generation `generation` and its file's device
/// and inode `dev` and `ino`, each entry that held under the old
/// generation checked under the new -- what the fuzzer's seeds are made
/// with, the same in every process.
#[doc(hidden)]
pub fn renamed(times: &mut [u8], generation: u64, dev: u64, ino: u64) {
    let Some((mut head, lives)) = Head::read(times) else {
        return;
    };
    if head.size() != Some(times.len()) {
        return;
    }
    // `at` steps a slot at a time from `HEAD`, the length a head and a
    // whole number of slots: each slot's 56 bytes, word `i` of 7, are in it.
    for at in (HEAD..times.len()).step_by(SLOT) {
        #[allow(clippy::arithmetic_side_effects)]
        let w = |i: usize| times.word(at + i * 8);
        let e = Entry {
            n: w(0),
            last: w(1),
            ms: w(2),
            epoch: w(3),
            mark: Mark {
                end: w(4),
                tail: w(5),
            },
        };
        if w(6) == check(head.generation, &e) {
            #[allow(clippy::arithmetic_side_effects)]
            times[at..at + SLOT].copy_from_slice(&e.bytes(generation));
        }
    }
    head.generation = generation;
    head.id.dev = dev;
    head.id.ino = ino;
    times[..HINT].copy_from_slice(&head.encode(&lives));
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fennec-times-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A database file of its signature and some bytes; each write after
    /// them is appended as 16 bytes of its own ([`append`]).
    fn db(d: &Path) -> PathBuf {
        let p = d.join("db.fennec");
        std::fs::write(&p, b"FENECDB\x01 a database's first bytes").unwrap();
        p
    }

    /// Writes `from` to `to` appended to the file, and the mark its appends
    /// then stand at.
    fn append(p: &Path, from: u64, to: u64) -> Mark {
        let mut f = OpenOptions::new().append(true).open(p).unwrap();
        for s in from..=to {
            let mut rec = [0u8; 16];
            rec[..8].copy_from_slice(&s.to_le_bytes());
            rec[8..].copy_from_slice(&mix(s).to_le_bytes());
            std::io::Write::write_all(&mut f, &rec).unwrap();
        }
        mark(p)
    }

    fn mark(p: &Path) -> Mark {
        let f = File::open(p).unwrap();
        Mark::of_file(&f, f.metadata().unwrap().len()).unwrap()
    }

    /// The file cut back to where it stood at `m`.
    fn cut_to(p: &Path, m: Mark) {
        OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_len(m.end)
            .unwrap();
    }

    /// A note, written as its caller writes it.
    fn noted(w: &mut Writer, first: u64, last: u64, ms: u64, mark: Mark) {
        w.note(first, last, ms, mark);
        if let Some(q) = w.writes() {
            q.write().unwrap();
        }
    }

    fn times(p: &Path, since: u64) -> Option<Times> {
        let bytes = std::fs::read(p).unwrap();
        Times::read(&File::open(p).unwrap(), p, since, &bytes)
    }

    thread_local! {
        /// The times as the last fsync this thread's opens made left them
        /// on the disk, until a test takes them ([`disk_after`]).
        static ON_DISK: std::cell::RefCell<Option<Vec<u8>>> =
            const { std::cell::RefCell::new(None) };
        /// Whether this thread's fsyncs of the times fail, as a device's
        /// that cannot write does ([`sync_fails`]).
        static SYNC_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Which of its numbers this thread's device goes by, 0 the one
        /// the system gives it ([`renumber`]).
        static DEVICE: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        /// The syncs of the times' directory this thread ran, a removal's
        /// or an open's that found no head ([`dir_synced`]): an unlink or
        /// a making of them is on the disk once one follows it.
        static DIRS_SYNCED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    }

    /// The times' directory synced (`super::dir_synced`). Whether a
    /// history's disk ([`Disk`]), one file there from its start, took it
    /// in the device's place.
    pub(super) fn dir_synced() -> bool {
        DIRS_SYNCED.with(|n| n.set(n.get() + 1));
        DISK.with(|d| d.borrow().is_some())
    }

    /// What tells the number a file's device goes by now from the system's
    /// (`super::device`): nothing, until a test's machine comes up with it
    /// numbered anew.
    pub(super) fn renumbered() -> u64 {
        DEVICE.with(|d| d.get())
    }

    /// The machine comes up with the device under number `dev` of its own:
    /// every head written under another names a file on another device.
    fn renumber(dev: u64) {
        DEVICE.with(|d| d.set(dev));
    }

    /// Whether the fsync asked for now fails (`super::synced`).
    pub(super) fn sync_fails() -> bool {
        SYNC_FAILS.with(|f| f.get())
    }

    /// An fsync of the times is asked for (`super::synced`): the disk holds
    /// them as they stand. Whether a history's disk took it ([`Disk`]), in
    /// the device's place.
    pub(super) fn synced(file: &File) -> bool {
        if DISK.with(|d| d.borrow_mut().as_mut().map(Disk::sync).is_some()) {
            return true;
        }
        let mut b = vec![0u8; file.metadata().unwrap().len() as usize];
        file.read_exact_at(&mut b, 0).unwrap();
        ON_DISK.with(|d| *d.borrow_mut() = Some(b));
        false
    }

    /// A `pwrite` of the times ran, `bytes` at `at`: every one is told
    /// here, for a history's disk to follow ([`Disk`]).
    pub(super) fn wrote(at: u64, bytes: &[u8]) {
        DISK.with(|d| {
            if let Some(d) = d.borrow_mut().as_mut() {
                d.wrote(at as usize, bytes);
            }
        });
    }

    /// The times as they stand: the page cache's.
    fn cached(p: &Path) -> Vec<u8> {
        std::fs::read(path_for(p)).unwrap()
    }

    /// `open` run, and what the disk holds of the times after it where it
    /// held `before`: what the open's last fsync left there, `before` still
    /// where it made none -- nothing a `pwrite` alone put in the page cache
    /// is on the disk until the kernel writes it back.
    fn disk_after<T>(before: Vec<u8>, open: impl FnOnce() -> T) -> (T, Vec<u8>) {
        ON_DISK.with(|d| d.borrow_mut().take());
        let out = open();
        let synced = ON_DISK.with(|d| d.borrow_mut().take());
        (out, synced.unwrap_or(before))
    }

    /// A power cut: the times back as the disk held them.
    fn power_cut(p: &Path, disk: &[u8]) {
        OpenOptions::new()
            .write(true)
            .open(path_for(p))
            .unwrap()
            .write_all_at(disk, 0)
            .unwrap();
    }

    #[test]
    fn a_reopened_file_gives_back_each_records_time() {
        let d = dir("reopened");
        let p = db(&d);
        append(&p, 1, 10);
        let mut w = Writer::open(&p, 10, 1024).unwrap();
        noted(&mut w, 11, 11, 100, append(&p, 11, 11));
        noted(&mut w, 12, 14, 100, append(&p, 12, 14));
        noted(&mut w, 15, 15, 105, append(&p, 15, 15));
        noted(&mut w, 16, 20, 107, append(&p, 16, 20));
        drop(w);
        let t = times(&p, 10).unwrap();
        assert_eq!(t.of(10), None);
        assert_eq!(t.of(11), Some(100));
        assert_eq!(t.of(14), Some(100));
        assert_eq!(t.of(15), Some(105));
        assert_eq!(t.of(20), Some(107));
        assert_eq!(t.of(21), None);
        // From the middle of a run.
        let t = times(&p, 14).unwrap();
        assert_eq!(t.of(14), None);
        assert_eq!(t.of(15), Some(105));
        // Opened again at the same write: kept, and gone on from.
        let mut w = Writer::open(&p, 20, 1024).unwrap();
        noted(&mut w, 21, 21, 200, append(&p, 21, 21));
        drop(w);
        let t = times(&p, 10).unwrap();
        assert_eq!(t.of(12), Some(100));
        assert_eq!(t.of(21), Some(200));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A ring of no slot, or of more than a `usize` counts the bytes of, is
    /// refused before anything is made. Before, no slot panicked at the
    /// first entry's place, a division by zero; past a `usize` a debug
    /// build panicked at the size's sum, and in a release one the size
    /// wrapped: at `u64::MAX` short of the head, whose read failed the
    /// mapping's assert, and at `usize::MAX / SLOT` to 4 080 bytes, the
    /// writer going on under a head no reader takes, every time it noted
    /// lost to them.
    #[test]
    fn a_ring_of_no_slot_or_past_a_usize_is_refused() {
        let d = dir("ring");
        let p = db(&d);
        append(&p, 1, 10);
        for slots in [0, u64::MAX, (usize::MAX / SLOT) as u64] {
            let e = Writer::open(&p, 10, slots).err().expect("refused");
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{slots}");
        }
        assert!(!path_for(&p).exists(), "nothing made");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry noted ahead of its bytes -- a kill between the note and
    /// the write -- times nothing once another record takes their place:
    /// this binary's open cuts it, and one that kept no times, writing
    /// over it, leaves the file holding other bytes there.
    #[test]
    fn entries_past_the_files_end_never_time_the_writes_after_it() {
        let d = dir("past-end");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let seven = append(&p, 6, 7);
        noted(&mut w, 6, 9, 110, append(&p, 8, 9));
        drop(w);
        // A crash lost writes 8 and 9 from the file: it opens at 7.
        cut_to(&p, seven);
        let mut w = Writer::open(&p, 7, 1024).unwrap();
        noted(&mut w, 8, 8, 500, append(&p, 8, 8));
        noted(&mut w, 9, 12, 510, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        // The run 6 to 9 was noted after 9: nothing of it holds.
        assert_eq!(t.of(7), None);
        assert_eq!(t.of(8), Some(500));
        assert_eq!(t.of(9), Some(510));
        assert_eq!(t.of(12), Some(510));

        // The same loss, then writes made by a database that kept no times
        // and left the file beside it: the entries for the lost writes, and
        // the cut of them an open of this binary would have made, time none
        // of the writes made under their numbers.
        let d = dir("past-end-plain");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        noted(&mut w, 6, 9, 110, append(&p, 6, 9));
        drop(w);
        let five = {
            let f = File::open(&p).unwrap();
            Mark::of_file(&f, f.metadata().unwrap().len() - 4 * 16).unwrap()
        };
        cut_to(&p, five);
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        std::io::Write::write_all(&mut f, &[0xA5; 4 * 16 + 3]).unwrap();
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(6), None);
        assert_eq!(t.of(9), None);
        // Opened by this binary after them: cut, and synced, before it serves.
        let w = Writer::open(&p, 9, 1024).unwrap();
        assert_eq!(w.top.last, 9);
        assert_eq!(w.top.ms, UNKNOWN);
        assert_eq!(w.head.base, 1);
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(9), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A note's entries reach the file only as its caller writes them,
    /// after the database's lock and ahead of the write to the file it was
    /// handed them for -- not always ahead of the records they time, which
    /// a durability of another writer may write first -- the run of them
    /// in one write.
    #[test]
    fn a_notes_entries_wait_for_their_caller_to_write_them() {
        let d = dir("queued");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        let m = append(&p, 1, 3);
        w.note(1, 1, 100, m);
        w.note(2, 2, 101, m);
        w.note(3, 3, 102, m);
        assert_eq!(times(&p, 0).unwrap().of(1), None);
        let q = w.writes().unwrap();
        assert_eq!(q.len(), 3);
        q.write().unwrap();
        assert!(w.writes().is_none());
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(1), Some(100));
        assert_eq!(t.of(3), Some(102));
        drop(w);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn writes_with_no_entry_are_a_gap() {
        let d = dir("gap");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 3, 100, append(&p, 1, 3));
        // Writes 4 to 6 let go of before they were noted.
        noted(&mut w, 7, 7, 130, append(&p, 4, 7));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(3), Some(100));
        assert_eq!(t.of(5), None);
        assert_eq!(t.of(7), Some(130));
        // The file holds writes up to 9 its times never saw: none for them.
        append(&p, 8, 9);
        let mut w = Writer::open(&p, 9, 1024).unwrap();
        noted(&mut w, 10, 10, 140, append(&p, 10, 10));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(7), Some(130));
        assert_eq!(t.of(9), None);
        assert_eq!(t.of(10), Some(140));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry noted ahead of its bytes is passed over until they reach
    /// the file -- a reader in the process that noted it -- and the ones
    /// before it still time their writes.
    #[test]
    fn an_entry_ahead_of_its_bytes_waits_for_them() {
        let d = dir("ahead");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 2, 100, append(&p, 1, 2));
        let ahead = Mark {
            end: mark(&p).end + 16,
            tail: mix(3),
        };
        noted(&mut w, 3, 3, 120, ahead);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(2), Some(100));
        assert_eq!(t.of(3), None);
        assert_eq!(append(&p, 3, 3), ahead);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(3), Some(120));
        drop(w);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn times_beside_another_file_are_none() {
        let d = dir("another");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 1, 100, append(&p, 1, 1));
        drop(w);
        assert!(times(&p, 0).is_some());
        // Another file renamed into its place.
        let q = d.join("new.fennec");
        std::fs::copy(&p, &q).unwrap();
        std::fs::rename(&q, &p).unwrap();
        assert!(times(&p, 0).is_none());
        // Opened to write, it starts over: nothing before is timed.
        let mut w = Writer::open(&p, 1, 1024).unwrap();
        noted(&mut w, 2, 2, 200, append(&p, 2, 2));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(1), None);
        assert_eq!(t.of(2), Some(200));
        // A torn entry ends the chain where it is.
        let f = OpenOptions::new().write(true).open(path_for(&p)).unwrap();
        f.write_all_at(&[0xFF], (HEAD + SLOT + 8) as u64).unwrap();
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(2), None);
        // A missing file is none.
        std::fs::remove_file(path_for(&p)).unwrap();
        assert!(times(&p, 0).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_file_that_grew_past_what_its_head_names_is_still_its_own() {
        let d = dir("grew");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 1, 100, append(&p, 1, 1));
        drop(w);
        // Appended to past the first 4 KiB a head names at most.
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        std::io::Write::write_all(&mut f, &[7u8; 10 << 10]).unwrap();
        let mut w = Writer::open(&p, 1, 1024).unwrap();
        noted(&mut w, 2, 2, 200, append(&p, 2, 2));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(1), Some(100));
        assert_eq!(t.of(2), Some(200));
        // Its first bytes another's: not its own.
        OpenOptions::new()
            .write(true)
            .open(&p)
            .unwrap()
            .write_all_at(b"X", 9)
            .unwrap();
        assert!(times(&p, 0).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_ring_keeps_its_newest_entries() {
        let d = dir("ring");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        for s in 1..=5000u64 {
            noted(&mut w, s, s, 1000 + s, append(&p, s, s));
        }
        // Read before the writer's drop stores its hint: from the last one
        // stored, walked forward.
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5000), Some(6000));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5000), Some(6000));
        assert_eq!(t.of(5000 - 1000), Some(5000));
        assert_eq!(t.of(10), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Two notes of one millisecond, each handed out, their `Writes` run on
    /// two threads after the lock, the later note's first: each its own
    /// entry, so whichever reaches the file last, every write keeps the
    /// time it was appended at. Extended in place, the older copy of the
    /// slot written last left it short, and write 8 went out with the next
    /// entry's time, an hour later.
    #[test]
    fn two_notes_of_one_millisecond_written_in_the_other_order() {
        let d = dir("order");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        w.note(1, 5, 100, append(&p, 1, 5));
        let a = w.writes().unwrap();
        w.note(6, 8, 100, append(&p, 6, 8));
        let b = w.writes().unwrap();
        b.write().unwrap();
        a.write().unwrap();
        // The next write, an hour later.
        noted(&mut w, 9, 12, 3_600_100, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(12), Some(3_600_100));
        assert_eq!(t.of(8), Some(100), "write 8 was appended at 100");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The same, the later note's `Writes` dropped unwritten -- a
    /// durability never run: a panic, an exit holding the lock: a gap, its
    /// writes timed by no entry after it.
    #[test]
    fn a_notes_writes_never_written_are_a_gap() {
        let d = dir("dropped");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        w.note(6, 8, 100, append(&p, 6, 8));
        drop(w.writes().unwrap());
        noted(&mut w, 9, 12, 3_600_100, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "write 8 timed by write 9's run");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry past a gap -- a later note's `Writes` written, an earlier
    /// one's not, then a kill that lost their records -- which the next
    /// open's walk does not reach, stopping at the gap, counts no more once
    /// it is open: the epoch moved past it, a record the next process makes
    /// byte for byte at its place is not given the lost one's time.
    #[test]
    fn an_entry_past_a_gap_never_survives_the_open() {
        let d = dir("hole");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        w.note(6, 8, 110, append(&p, 6, 8));
        let a = w.writes().unwrap();
        noted(&mut w, 9, 12, 120, append(&p, 9, 12));
        drop(a); // killed before its pwrite
        std::mem::forget(w); // a kill: no drop
        cut_to(&p, five); // the records were lost too
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        assert_eq!((w.head.epoch, w.head.base), (1, 1), "entry 3 cut");
        // The next process writes 6-8 (noted), then 9-12 with the same
        // bytes, written through and killed before its note.
        noted(&mut w, 6, 8, 500, append(&p, 6, 8));
        append(&p, 9, 12);
        std::mem::forget(w);
        let w = Writer::open(&p, 12, 1024).unwrap();
        drop(w);
        let t = times(&p, 5).unwrap();
        assert_eq!(t.of(8), Some(500));
        assert_eq!(t.of(12), None, "the lost write's time lent to write 12");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry of an epoch before, left in a slot whose own entry was
    /// never written, and counted by no head while it lay past the base,
    /// would count once an open moved the base past it: zeroed first, it
    /// lends a lost write's time to no write made byte for byte at its
    /// place.
    #[test]
    fn an_entry_of_an_epoch_before_among_those_kept_times_nothing() {
        let d = dir("stale");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 8, 110, append(&p, 6, 8));
        drop(w);
        // A crash lost writes 6 to 8; the next process makes them again,
        // byte for byte, its entry for them never written.
        cut_to(&p, five);
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        w.note(6, 8, 500, append(&p, 6, 8));
        drop(w.writes().unwrap());
        noted(&mut w, 9, 12, 600, append(&p, 9, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "the first entry 2 counts past the base");
        // Opened again, its base past entry 2.
        let w = Writer::open(&p, 12, 1024).unwrap();
        assert_eq!(w.head.base, 3);
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "write 8 given the lost write 8's time");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A note's `Writes` of a writer before, in this process, written after
    /// an open of the same file -- a tenant closed and opened again before a
    /// durability of the one before had run -- times nothing: the open
    /// moved the epoch though it cut nothing. Kept, the entry stood before
    /// the new writer's next, which starts past writes 9 and 10 the file
    /// held at the open with no time, and gave them its time.
    #[test]
    fn a_note_of_a_writer_before_written_after_the_open_times_nothing() {
        let d = dir("late");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        w.note(6, 8, 110, append(&p, 6, 8));
        let late = w.writes().unwrap();
        append(&p, 9, 10); // written through, never noted
        drop(w);
        let mut w = Writer::open(&p, 10, 1024).unwrap();
        late.write().unwrap();
        noted(&mut w, 11, 12, 500, append(&p, 11, 12));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(10), None, "write 10 given write 12's time");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An open moves the epoch past every one its ring holds, not past its
    /// head's alone: a head a power cut lost -- the one before back in its
    /// place -- leaves entries of the epoch it named, which a move past the
    /// head's would count again, and a record made byte for byte at a lost
    /// one's place would take its time.
    #[test]
    fn an_entry_of_a_head_a_power_cut_lost_counts_no_more() {
        let d = dir("lost-head");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        drop(w);
        let five = mark(&p);
        let head = |b: Option<&[u8]>| {
            let f = OpenOptions::new()
                .read(true)
                .write(true)
                .open(path_for(&p))
                .unwrap();
            let mut h = vec![0u8; HEAD];
            match b {
                Some(b) => f.write_all_at(b, 0).unwrap(),
                None => f.read_exact_at(&mut h, 0).unwrap(),
            }
            h
        };
        let before = head(None);
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        noted(&mut w, 6, 8, 500, append(&p, 6, 8));
        drop(w);
        // The power cut: writes 6 to 8 lost, and the head this open wrote.
        cut_to(&p, five);
        head(Some(&before));
        // The next process makes them again, byte for byte, written through
        // and killed before its note.
        let w = Writer::open(&p, 5, 1024).unwrap();
        append(&p, 6, 8);
        std::mem::forget(w);
        drop(Writer::open(&p, 8, 1024).unwrap());
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(8), None, "write 8 given the lost write 8's time");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A kill that left a gap in the times, entry `gap` -- a `Writes` never
    /// written, those of the writers after it written up to entry `top` --
    /// with the hint past it, and lost every record from the gap on; then
    /// the open after it, the same writes made again byte for byte (a
    /// client's retry) and a power cut, the times back as the disk held
    /// them. The time the times then give write `top` to a reader at the
    /// write before it, and what the open after the kill kept of write 30's.
    fn after_a_gap_past_every_entry_kept(name: &str, gap: u64, top: u64) -> [Option<u64>; 2] {
        let d = dir(name);
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        for s in 1..gap {
            noted(&mut w, s, s, 100 + s, append(&p, s, s));
        }
        let whole = mark(&p);
        // Writers after the lock: the first killed before its pwrite, the
        // others' entries written, none of their records in the file yet.
        w.note(gap, gap, 200, append(&p, gap, gap));
        let a = w.writes().unwrap();
        for s in gap + 1..=top {
            noted(&mut w, s, s, 200 + s - gap, append(&p, s, s));
        }
        drop(a);
        std::mem::forget(w); // a kill: no drop
        cut_to(&p, whole);
        // The kernel writes the times back before the process is started
        // again: the disk holds them as the kill left them.
        let before = cached(&p);
        let (mut w, disk) = disk_after(before, || Writer::open(&p, gap - 1, 1024).unwrap());
        let thirty = times(&p, 0).and_then(|t| t.of(30));
        // The lost writes again, which the database syncs; their entries
        // in the page cache alone, as every entry is.
        noted(&mut w, gap, top, 500, append(&p, gap, top));
        std::mem::forget(w);
        power_cut(&p, &disk);
        drop(Writer::open(&p, top, 1024).unwrap());
        let lent = times(&p, top - 1).and_then(|t| t.of(top));
        let _ = std::fs::remove_dir_all(&d);
        [lent, thirty]
    }

    /// An open that finds no entry to keep -- its walk back from the newest
    /// ends at a gap -- starts the times over beside the same file, under a
    /// head it does not sync: a power cut brings the head before back, and
    /// under it every entry of the writes the kill lost counts as it did.
    /// The newest of them, here the one that stored the hint (entry 64),
    /// then times the write made again at its place.
    #[test]
    fn times_started_over_beside_their_own_file_lend_no_lost_writes_time() {
        let [at, _] = after_a_gap_past_every_entry_kept("start-over", 62, 64);
        // None, or the 500 it was made again at: never the lost write's 202.
        assert!(
            at.is_none_or(|ms| ms == 500),
            "write 64 given {at:?}, the time of the write a kill lost"
        );
    }

    /// The same, the hint's entry (64) before the newest (65), a reader
    /// behind by one record: both entries past the gap hold again.
    #[test]
    fn times_started_over_past_the_hint_lend_no_lost_writes_time() {
        let [at, _] = after_a_gap_past_every_entry_kept("start-over-hint", 63, 65);
        assert!(
            at.is_none_or(|ms| ms == 500),
            "write 65 given {at:?}, the time of the write a kill lost"
        );
    }

    /// That open keeps the times of the writes before the gap, whose
    /// entries hold: started over, every replica behind at that restart is
    /// sent an image.
    #[test]
    fn a_gap_past_every_entry_kept_loses_no_time_before_it() {
        let [_, thirty] = after_a_gap_past_every_entry_kept("start-over-kept", 62, 64);
        assert_eq!(thirty, Some(130), "write 30's time, its entry held");
    }

    /// A head names its file by its device's number among the rest, and
    /// that number is the boot's or the mount's, not the file's
    /// (`super::device`): the machine comes up with it numbered anew, and
    /// with the first number again later. The open under the other number
    /// takes its own head for another file's and begins the times over. It
    /// syncs that head: left in the page cache, a second stop brought the
    /// head before back, which under the first number named the file again
    /// with every entry it counted -- here the one noted for a write the
    /// first stop lost, which then timed the write made again at its place.
    #[test]
    fn times_begun_over_under_another_device_number_lend_no_lost_writes_time() {
        let d = dir("renumbered");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        // Write 6 noted and its entry written, the machine stopped before
        // its record reached the file: the times on the disk as they stand.
        noted(&mut w, 6, 6, 110, append(&p, 6, 6));
        std::mem::forget(w);
        cut_to(&p, five);
        let before = cached(&p);
        // The next boot numbers the device anew.
        renumber(1);
        let (mut w, disk) = disk_after(before, || Writer::open(&p, 5, 1024).unwrap());
        assert_eq!(w.top.n, 0, "an entry kept under a head of another device");
        // The client's retry, the same bytes, which the database syncs; its
        // entry in the page cache alone. A second stop before the kernel
        // writes the times back, and the first number again.
        noted(&mut w, 6, 6, 500, append(&p, 6, 6));
        std::mem::forget(w);
        power_cut(&p, &disk);
        renumber(0);
        drop(Writer::open(&p, 6, 1024).unwrap());
        let at = times(&p, 5).and_then(|t| t.of(6));
        // None, or the 500 it was made again at: never the lost write's 110.
        assert!(
            at.is_none_or(|ms| ms == 500),
            "write 6 given {at:?}, the time of the write the first stop lost"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A head whose base moved forward reaches the disk before the ring it
    /// counts: a power cut that keeps the head's page and loses the ring's
    /// leaves, under the new base, whatever the disk held in those slots --
    /// here an entry of an epoch before, which an earlier open cut and
    /// synced, in the slot of the entry noted for the same writes made
    /// again. It counts whatever its epoch, at or before the base, and
    /// times the write made again with the lost one's time.
    #[test]
    fn a_head_on_disk_before_its_ring_counts_no_entry_an_open_cut() {
        // A page of the page cache at most: 16 KiB on Apple's arm64. The
        // entry in question lies past the head's.
        const PAGE: usize = 16 << 10;
        const N: u64 = 300;
        assert!(slot_at(N + 1, 1024) >= PAGE);
        let d = dir("head-first");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        for s in 1..=N {
            noted(&mut w, s, s, 1_000 + s, append(&p, s, s));
        }
        let whole = mark(&p);
        // Entry 301, for three writes a kill loses between the times' write
        // and the file's.
        noted(&mut w, N + 1, N + 3, 5_000, append(&p, N + 1, N + 3));
        std::mem::forget(w);
        cut_to(&p, whole);
        // The open cuts it, and syncs: the disk holds the times as they
        // stand, that entry in its slot.
        let before = cached(&p);
        let (mut w, disk) = disk_after(before, || Writer::open(&p, N, 1024).unwrap());
        assert_eq!((w.head.epoch, w.head.base), (1, N), "entry 301 cut");
        // The client's retry, the same bytes, appended at 9 000: entry 301
        // again, of this epoch, in the page cache alone. Killed before the
        // kernel writes it back.
        noted(&mut w, N + 1, N + 3, 9_000, append(&p, N + 1, N + 3));
        std::mem::forget(w);
        // The next open keeps it, nothing to cut: its base moves to 301.
        let (w, mut disk) = disk_after(disk, || Writer::open(&p, N + 3, 1024).unwrap());
        assert_eq!(w.head.base, N + 1);
        std::mem::forget(w);
        // The power cut, the head's page written back and no other.
        disk[..PAGE].copy_from_slice(&cached(&p)[..PAGE]);
        power_cut(&p, &disk);
        drop(Writer::open(&p, N + 3, 1024).unwrap());
        let at = times(&p, N).and_then(|t| t.of(N + 3));
        // None, or the 9 000 it was made again at: never the lost write's.
        assert!(
            at.is_none_or(|ms| ms == 9_000),
            "write 303 given {at:?}, the time of the write a kill lost"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// [`a_note_of_a_writer_before_written_after_the_open_times_nothing`]
    /// with one more open before the late `Writes` lands: the second open
    /// moved the base past its entry's number, and at or before the base an
    /// entry counts whatever its epoch. It takes the place of the entry the
    /// first open wrote for the writes with no time, 9 and 10, which the
    /// entry after it then times.
    #[test]
    fn a_note_of_a_writer_two_opens_before_written_late_times_nothing() {
        let d = dir("late-twice");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        w.note(6, 8, 110, append(&p, 6, 8));
        let late = w.writes().unwrap();
        append(&p, 9, 10); // written through, never noted
        drop(w);
        let mut w = Writer::open(&p, 10, 1024).unwrap();
        noted(&mut w, 11, 12, 500, append(&p, 11, 12));
        drop(w);
        assert_eq!(times(&p, 0).unwrap().of(10), None);
        let w = Writer::open(&p, 12, 1024).unwrap();
        late.write().unwrap();
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(10), None, "write 10 given write 12's time");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// How many fsyncs of the times `open` ran.
    fn syncs_of(open: impl FnOnce() -> Writer) -> u64 {
        let before = synced_here();
        drop(open());
        synced_here() - before
    }

    /// What an open syncs: its head, once, wherever one was there, which
    /// may be this file's whatever it names -- kept, whether it cut an
    /// entry or not; begun over for a ring of another size; begun over
    /// what begins as a head and reads as none, a later version's; begun
    /// over one that names another file, which is this file's under
    /// another number of its device -- and, where none was there, their
    /// directory, once, made there or found holding no head. The open a
    /// replaced file's times take under the database's lock syncs nothing
    /// beside a file renamed in, which no head names, nor where it makes
    /// them, and settles as any open does a head that names its file.
    #[test]
    fn an_open_syncs_its_head_wherever_the_one_before_may_be_its_files() {
        let d = dir("syncs");
        let p = db(&d);
        let dirs = || DIRS_SYNCED.with(|n| n.get());
        let before = dirs();
        assert_eq!(syncs_of(|| Writer::open(&p, 0, 1024).unwrap()), 1);
        assert_eq!(dirs(), before + 1, "made, and their directory unsynced");
        // What an open killed before that sync left: no head.
        std::fs::write(path_for(&p), b"").unwrap();
        assert_eq!(syncs_of(|| Writer::open(&p, 0, 1024).unwrap()), 1);
        assert_eq!(
            dirs(),
            before + 2,
            "found with no head, the directory unsynced"
        );
        let five = append(&p, 1, 5);
        assert_eq!(syncs_of(|| Writer::open(&p, 5, 1024).unwrap()), 1);
        // An entry to cut, and the open after the one that cut it.
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        noted(&mut w, 6, 8, 110, append(&p, 6, 8));
        std::mem::forget(w);
        cut_to(&p, five);
        assert_eq!(syncs_of(|| Writer::open(&p, 5, 1024).unwrap()), 1);
        assert_eq!(syncs_of(|| Writer::open(&p, 5, 1024).unwrap()), 1);
        // A ring of another size, begun over beside its own file.
        assert_eq!(syncs_of(|| Writer::open(&p, 5, 2048).unwrap()), 1);
        // A head of a version after this one: nothing this binary reads.
        let f = OpenOptions::new().write(true).open(path_for(&p)).unwrap();
        f.write_all_at(&(VERSION + 1).to_le_bytes(), 8).unwrap();
        assert!(times(&p, 0).is_none());
        assert_eq!(syncs_of(|| Writer::open(&p, 5, 2048).unwrap()), 1);
        // Another file renamed into its place under the database's lock:
        // no head names it, and the times begun beside it sync nothing.
        let renamed_in = || {
            let q = d.join("new.fennec");
            std::fs::copy(&p, &q).unwrap();
            std::fs::rename(&q, &p).unwrap();
        };
        renamed_in();
        assert_eq!(syncs_of(|| Writer::replaced(&p, 5, 2048).unwrap()), 0);
        // The same open beside the head it then wrote, which names the
        // file: not left to a power cut, though no caller was seen there.
        assert_eq!(syncs_of(|| Writer::replaced(&p, 5, 2048).unwrap()), 1);
        // Times ended, and made again under the lock beside a file renamed
        // in: their directory left to the file system.
        std::fs::remove_file(path_for(&p)).unwrap();
        renamed_in();
        assert_eq!(syncs_of(|| Writer::replaced(&p, 5, 2048).unwrap()), 0);
        // A database's own open beside a head that names another file: one
        // renamed in while it was closed, then its own under another number
        // of its device, and under the first again.
        renamed_in();
        assert_eq!(syncs_of(|| Writer::open(&p, 5, 2048).unwrap()), 1);
        for dev in [1, 0] {
            renumber(dev);
            let before = Head::decode(&cached(&p)).unwrap();
            assert!(!is(&File::open(&p).unwrap(), &before.id));
            assert_eq!(syncs_of(|| Writer::open(&p, 5, 2048).unwrap()), 1);
            let begun = Head::decode(&cached(&p)).unwrap();
            assert_ne!(begun.generation, before.generation, "kept, not begun over");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An open whose fsync fails is no open: it hands back the error, kept,
    /// begun over or made, the sync then their directory's, and asks no
    /// second fsync -- the kernel lets go of
    /// the pages a write-back failed for, and the next fsync answers for
    /// none of them. Its caller removes the times, durably, or fails the
    /// database's open ([`remove_durably`]), and the database's writes go
    /// on with none.
    #[test]
    fn an_open_whose_fsync_fails_opens_no_times() {
        let d = dir("sync-fails");
        let p = db(&d);
        drop(Writer::open(&p, 0, 1024).unwrap());
        let failed = |slots: u64| {
            SYNC_FAILS.with(|f| f.set(true));
            let before = synced_here();
            let opened = Writer::open(&p, 0, slots);
            SYNC_FAILS.with(|f| f.set(false));
            (opened.is_err(), synced_here() - before)
        };
        assert_eq!(failed(1024), (true, 1), "its entries kept");
        assert_eq!(failed(2048), (true, 1), "begun over beside its own file");
        // None there: the sync of their directory, made anew.
        std::fs::remove_file(path_for(&p)).unwrap();
        assert_eq!(failed(1024), (true, 1), "made beside the file");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Times a database's open could not open or settle, `fails` that
    /// open, after a kill that lost write 6 once its entry was written:
    /// removed as that open's caller removes them ([`remove_durably`]),
    /// the database serving on with none. The write made again byte for
    /// byte and durable, the power goes; the unlink is on the disk where
    /// the directory was synced after it, and otherwise the times are back
    /// as the disk held them. The time the next open's reader is given for
    /// write 6.
    fn after_times_an_open_ended(name: &str, fails: impl Fn(&Path)) -> Option<u64> {
        let d = dir(name);
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 6, 110, append(&p, 6, 6));
        std::mem::forget(w);
        cut_to(&p, five);
        // Written back by the kernel before the next open.
        let disk = cached(&p);
        fails(&p);
        let synced = DIRS_SYNCED.with(|n| n.get());
        assert!(remove_durably(&p).unwrap());
        append(&p, 6, 6);
        if DIRS_SYNCED.with(|n| n.get()) == synced {
            std::fs::write(path_for(&p), &disk).unwrap();
        }
        drop(Writer::open(&p, 6, 1024).unwrap());
        let given = times(&p, 5).and_then(|t| t.of(6));
        let _ = std::fs::remove_dir_all(&d);
        given
    }

    /// An open that could not open its times -- no descriptor left, no
    /// memory for the mapping -- before it read or wrote any of them, the
    /// head on the disk the one before, never settled: their removal is
    /// on the disk before the database serves, so the write a kill lost,
    /// made again, is never given the lost write's time. Removed with no
    /// directory sync, a power cut after that write brought the head back
    /// with the lost write's entry, which held.
    #[test]
    fn times_an_open_could_not_open_are_gone_before_it_serves() {
        let given = after_times_an_open_ended("ended-unread", |_| {});
        assert_eq!(
            given, None,
            "write 6 made again given the lost write's time"
        );
    }

    /// The same where the open wrote its head and its fsync failed: the
    /// disk may hold the head before.
    #[test]
    fn times_an_open_could_not_sync_are_gone_before_it_serves() {
        let fsync = |p: &Path| {
            SYNC_FAILS.with(|f| f.set(true));
            let opened = Writer::open(p, 5, 1024);
            SYNC_FAILS.with(|f| f.set(false));
            assert!(opened.is_err());
        };
        let given = after_times_an_open_ended("ended-unsynced", fsync);
        assert_eq!(
            given, None,
            "write 6 made again given the lost write's time"
        );
    }

    /// A removal at a database's open whose directory's sync fails is an
    /// error naming the times, which fails that open ([`remove_durably`]):
    /// after the unlink, and where none were there -- an unlink a
    /// writer's failed write made, which that sync makes durable. A name
    /// no file can have -- the database's own name 250 bytes, `.times`
    /// past the 255 a name may have -- is none there, and needs no sync:
    /// nothing can come back under it.
    #[test]
    fn a_removal_the_directory_cannot_make_durable_fails_the_open() {
        let d = dir("removal-unsynced");
        let p = db(&d);
        drop(Writer::open(&p, 0, 1024).unwrap());
        let removal = |p: &Path| {
            SYNC_FAILS.with(|f| f.set(true));
            let before = DIRS_SYNCED.with(|n| n.get());
            let removed = remove_durably(p);
            SYNC_FAILS.with(|f| f.set(false));
            let asked = DIRS_SYNCED.with(|n| n.get()) - before;
            (removed.map_err(|e| e.to_string()), asked)
        };
        let named = format!(
            "cannot make the removal of {} durable",
            path_for(&p).display()
        );
        for there in [true, false] {
            match removal(&p) {
                (Err(why), _) => assert!(why.contains(&named), "there {there}: {why}"),
                (Ok(removed), _) => panic!("there {there}: the open went on, removed {removed}"),
            }
            assert!(!path_for(&p).exists(), "there {there}: the times left");
        }
        let long = d.join(format!("{}.fennec", "a".repeat(243)));
        std::fs::write(&long, b"").unwrap();
        assert_eq!(removal(&long), (Ok(false), 0), "a name no file can have");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Times a writer's failed write ended, `end`, once write 6's entry was
    /// written, and a kill before write 6 reached the file: removed as
    /// fennec-http's `FileTimes::end` removes them, under a lock, with no
    /// directory sync. The next open finds none and makes them, or,
    /// `killed`, finds what an open that made them left when it was killed
    /// before its directory's sync: no head. Write 6 made again byte for
    /// byte and durable, the power goes; the unlink and the making are on
    /// the disk where the directory was synced after them, and otherwise
    /// the times are back as the disk held them. The time the next open's
    /// reader is given for write 6.
    fn after_a_writer_ended_its_times(
        name: &str,
        end: impl FnOnce(Writer, &Path),
        killed: bool,
    ) -> Option<u64> {
        let d = dir(name);
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 6, 110, append(&p, 6, 6));
        // Written back by the kernel before they end.
        let disk = cached(&p);
        let synced = DIRS_SYNCED.with(|n| n.get());
        end(w, &p);
        std::fs::remove_file(path_for(&p)).unwrap();
        cut_to(&p, five);
        if killed {
            std::fs::write(path_for(&p), b"").unwrap();
        }
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        noted(&mut w, 6, 6, 120, append(&p, 6, 6));
        drop(w);
        if DIRS_SYNCED.with(|n| n.get()) == synced {
            std::fs::write(path_for(&p), &disk).unwrap();
        }
        drop(Writer::open(&p, 6, 1024).unwrap());
        let given = times(&p, 5).and_then(|t| t.of(6));
        let _ = std::fs::remove_dir_all(&d);
        given
    }

    /// Times a writer ended after a write -- a note's `pwrite` failed, or
    /// its start again under the database's lock (`Writer::again`), each
    /// of a head that names this file -- are gone for good once an open
    /// makes them anew: it syncs their directory before the database
    /// serves, where it found no head, so the write a kill lost, made
    /// again, is never given the lost write's time. Made with no sync, a
    /// power cut after that write brought the times ended back, the lost
    /// write's entry among them, and it held.
    #[test]
    fn times_a_writer_ended_are_gone_once_an_open_makes_them_anew() {
        let note = |mut w: Writer, p: &Path| {
            w.refuse_writes().unwrap();
            w.note(7, 7, 130, mark(p));
            assert!(w.writes().unwrap().write().is_err());
            std::mem::forget(w);
        };
        let again = |mut w: Writer, p: &Path| {
            w.refuse_writes().unwrap();
            assert!(w.again(p, 7).is_err());
        };
        let mut wrong = Vec::new();
        for killed in [false, true] {
            let by_note = after_a_writer_ended_its_times("ended-by-a-note", note, killed);
            let by_again = after_a_writer_ended_its_times("ended-again", again, killed);
            for (how, given) in [("a note", by_note), ("its start again", by_again)] {
                if given != Some(120) {
                    wrong.push((how, killed, given));
                }
            }
        }
        assert!(
            wrong.is_empty(),
            "write 6 made again given another time than its own, 120 (ended by, the open \
             that made them killed, the time given): {wrong:?}"
        );
    }

    /// Times a writer's failed write ended, unlinked with no sync, a kill
    /// that lost write 6 once its entry was written, and the next open
    /// cannot make them -- its directory refuses the create, as a node out
    /// of descriptors or inodes refuses it -- before any sync of its own:
    /// its caller's removal finds none ([`remove_durably`]) and syncs
    /// their directory all the same before the database serves, so the
    /// write made again and a power cut bring back no entry for it.
    /// Finding none, that removal synced nothing, the unlink came undone,
    /// and the next open gave the retry the lost write's time, 110.
    /// Skipped where the directory refuses no create, as to root.
    #[test]
    fn times_a_writer_ended_are_gone_before_an_open_that_cannot_make_them_serves() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("ended-unmade");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 6, 110, append(&p, 6, 6));
        // Written back by the kernel before they end.
        let disk = cached(&p);
        let synced = DIRS_SYNCED.with(|n| n.get());
        w.refuse_writes().unwrap();
        w.note(7, 7, 130, mark(&p));
        assert!(w.writes().unwrap().write().is_err());
        std::mem::forget(w);
        // As fennec-http's `FileTimes::end` removes them: no sync.
        std::fs::remove_file(path_for(&p)).unwrap();
        cut_to(&p, five);
        let mode = |m: u32| std::fs::set_permissions(&d, std::fs::Permissions::from_mode(m));
        mode(0o555).unwrap();
        let opened = Writer::open(&p, 5, 1024).map(drop);
        let removed = opened.is_err().then(|| remove_durably(&p));
        mode(0o755).unwrap();
        let Some(removed) = removed else {
            let _ = std::fs::remove_dir_all(&d);
            eprintln!(
                "times_a_writer_ended_are_gone_before_an_open_that_cannot_make_them_serves: \
                 skipped, the directory refuses no create here (root)"
            );
            return;
        };
        assert!(!removed.unwrap(), "none there");
        append(&p, 6, 6);
        if DIRS_SYNCED.with(|n| n.get()) == synced {
            std::fs::write(path_for(&p), &disk).unwrap();
        }
        drop(Writer::open(&p, 6, 1024).unwrap());
        let given = times(&p, 5).and_then(|t| t.of(6));
        let _ = std::fs::remove_dir_all(&d);
        assert_eq!(
            given, None,
            "write 6 made again given the lost write's time"
        );
    }

    /// A writer started again by the process that opened it -- a feed
    /// begun at the last write of an image it adopted, under the
    /// database's lock -- reads no ring and syncs nothing: its entries
    /// stay, the writes up to where it starts have no time, and started
    /// before its newest entry it begins the times over.
    #[test]
    fn a_writer_started_again_goes_on_and_syncs_nothing() {
        let d = dir("again");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        // Writes no note was made for, and one noted and not yet handed
        // out, as it starts again.
        append(&p, 6, 7);
        let before = synced_here();
        let mut w = w.again(&p, 7).unwrap();
        assert_eq!((w.head.epoch, w.top.last, w.top.ms), (0, 7, UNKNOWN));
        w.note(8, 9, 200, append(&p, 8, 9));
        let mut w = w.again(&p, 9).unwrap();
        assert_eq!((w.top.n, w.top.last, w.top.ms), (3, 9, 200));
        assert!(w.writes().is_none(), "what it held noted is written");
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(7), None);
        assert_eq!(t.of(9), Some(200));
        // Started before its newest entry: an image of fewer writes.
        let generation = w.head.generation;
        let mut w = w.again(&p, 4).unwrap();
        assert_ne!(w.head.generation, generation);
        assert_eq!((w.top.n, w.top.last, w.top.ms), (0, 4, UNKNOWN));
        assert_eq!(times(&p, 0).and_then(|t| t.of(5)), None);
        noted(&mut w, 10, 10, 300, append(&p, 10, 10));
        assert_eq!(times(&p, 0).unwrap().of(10), Some(300));
        // Beside another file than the one it was opened beside, it is
        // opened as beside any file renamed in (`Writer::replaced`): that
        // head names none of this file.
        let q = d.join("new.fennec");
        std::fs::copy(&p, &q).unwrap();
        std::fs::rename(&q, &p).unwrap();
        let w = w.again(&p, 10).unwrap();
        assert_eq!((w.top.n, w.top.last, w.top.ms), (0, 10, UNKNOWN));
        assert_eq!(synced_here(), before, "a writer started again synced");
        drop(w);
        assert_eq!(times(&p, 0).unwrap().of(10), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A whole entry numbered past any a writer reaches -- bytes crafted
    /// beside the file, here `u64::MAX` in the slot that number falls in,
    /// the hint at it -- is not the one an open keeps: the writer's next
    /// entry takes the number after its newest, which wrapped to 0 under a
    /// head whose base then counted every entry, and panicked where
    /// overflow is checked. The fuzzer's way into the open meets the same.
    #[test]
    fn an_entry_numbered_past_any_writers_reach_is_not_kept() {
        let d = dir("most");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let (generation, epoch) = (w.head.generation, w.head.epoch);
        drop(w);
        let crafted = Entry {
            n: u64::MAX,
            last: 5,
            ms: 7,
            epoch,
            mark: mark(&p),
        };
        let f = OpenOptions::new().write(true).open(path_for(&p)).unwrap();
        f.write_all_at(&crafted.bytes(generation), slot_at(crafted.n, 1024) as u64)
            .unwrap();
        f.write_all_at(&crafted.n.to_le_bytes(), HINT as u64)
            .unwrap();
        let file = std::fs::read(&p).unwrap();
        let next = settled(&cached(&p), &file, 5).map(|next| next.0);
        assert_eq!(next, Some(2), "the number the next entry takes");
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        assert_eq!(w.top.n, 1);
        noted(&mut w, 6, 6, 200, append(&p, 6, 6));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(6), Some(200));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry whose mark the file holds but whose last write is past the
    /// database's is not kept. A record holds several writes: an entry
    /// noted for writes 6 to 8, the last record it times ending at a mark,
    /// lost to a kill, and a binary keeping no times that made writes 6
    /// and 7 again as records of one write each, the last byte for byte
    /// before that mark, leaves the file holding it with its last write 7.
    /// Kept, the limit that binary is (*what they cannot settle*) reached
    /// this one's own write 8, noted and dropped as timed already, and
    /// gave it the lost write's time.
    #[test]
    fn an_entry_past_the_databases_last_write_is_not_kept_where_its_mark_holds() {
        let d = dir("past-last");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        let lost = append(&p, 6, 7);
        noted(&mut w, 6, 8, 110, lost);
        std::mem::forget(w);
        cut_to(&p, five);
        append_other(&p, 6);
        append(&p, 7, 7);
        assert_eq!(mark(&p), lost);
        let mut w = Writer::open(&p, 7, 1024).unwrap();
        noted(&mut w, 8, 8, 500, append(&p, 8, 8));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(
            t.of(8),
            Some(500),
            "this binary's write 8 given another's time"
        );
        assert_eq!(t.of(7), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A whole entry in a slot not its number's is no entry: no writer
    /// leaves one. Kept as the newest -- entry 100, its check whole, in
    /// slot 7 -- the open made it the base, and a reader walking back from
    /// the next writer's entries met nothing at its number: the time of
    /// every write after the open lost.
    #[test]
    fn a_whole_entry_outside_its_slot_is_not_kept() {
        let d = dir("other-slot");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let stray = Entry {
            n: 100,
            last: 5,
            ms: 100,
            epoch: w.head.epoch,
            mark: mark(&p),
        };
        let bytes = stray.bytes(w.head.generation);
        drop(w);
        let f = OpenOptions::new().write(true).open(path_for(&p)).unwrap();
        f.write_all_at(&bytes, (HEAD + 7 * SLOT) as u64).unwrap();
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        noted(&mut w, 6, 6, 300, append(&p, 6, 6));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!((t.of(5), t.of(6)), (Some(100), Some(300)), "the times lost");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Times opened with a larger ring begin over beside it and time the
    /// writes after the open. Kept under the head of the smaller ring, in
    /// a file of the larger one's length, no reader took them: every
    /// replica behind was sent an image for good once
    /// `--replication-buffer` grew.
    #[test]
    fn times_opened_with_a_larger_ring_time_the_writes_after_it() {
        let d = dir("ring-grown");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        drop(w);
        let mut w = Writer::open(&p, 5, 2048).unwrap();
        noted(&mut w, 6, 6, 300, append(&p, 6, 6));
        drop(w);
        let t = times(&p, 5).expect("no times read beside the larger ring");
        assert_eq!(t.of(6), Some(300));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The lives an open keeps end at the entry it keeps: the head's own
    /// joins them where that entry is past the base, those past it go where
    /// it is before, and each entry counts by the epoch of the one life its
    /// number falls in.
    #[test]
    fn the_lives_an_open_keeps_end_at_the_entry_it_keeps() {
        let d = dir("lives-kept");
        let head = Head {
            generation: 1,
            slots: 1024,
            id: identity_of(&File::open(db(&d)).unwrap()).unwrap(),
            epoch: 7,
            base: 30,
        };
        let lives = Lives {
            floor: 3,
            of: vec![(10, 2), (20, 4), (30, 6)],
        };
        assert_eq!(
            Head::read(&head.encode(&lives)),
            Some((head, lives.clone()))
        );
        let kept = |top: u64| lives.kept(&head, top).map(|l| l.of);
        assert_eq!(kept(35), Some(vec![(10, 2), (20, 4), (30, 6), (35, 7)]));
        assert_eq!(kept(30), Some(lives.of.clone()));
        assert_eq!(kept(15), Some(vec![(10, 2), (15, 4)]));
        assert_eq!(kept(10), Some(vec![(10, 2)]));
        assert_eq!(kept(2), None, "an entry before the floor counted");
        let counts = |n: u64, epoch: u64| {
            let mark = Mark { end: 0, tail: 0 };
            let e = Entry {
                n,
                last: 0,
                ms: 0,
                epoch,
                mark,
            };
            counts(&head, &lives, &e)
        };
        for (n, epoch) in [(31, 7), (30, 6), (21, 6), (20, 4), (11, 4), (10, 2), (3, 2)] {
            assert!(counts(n, epoch), "entry {n} of epoch {epoch}");
        }
        for (n, epoch) in [(31, 6), (30, 7), (21, 4), (20, 6), (10, 4), (2, 2)] {
            assert!(!counts(n, epoch), "entry {n} of epoch {epoch}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Write 6 noted, a clean open making its entry, entry 2, the base,
    /// and the file then cut back below it: what an open finds where the
    /// file lost what it held at the open before.
    fn kept_before_the_base(name: &str) -> (PathBuf, PathBuf) {
        let d = dir(name);
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 6, 110, append(&p, 6, 6));
        drop(w);
        drop(Writer::open(&p, 6, 1024).unwrap());
        cut_to(&p, five);
        (d, p)
    }

    /// An open that keeps an entry before its head's base makes that entry
    /// the base and cuts the lives there, so every entry past it counts no
    /// more, as past the base. The file holds every record it held at an
    /// open -- the database's open syncs it before the times are opened
    /// (fennec-http's `open_as`) -- so where it does, the entry kept is the
    /// base or past it; this holds what the open does where it does not.
    /// The base left where it was, entry 2 still counted: write 6 made
    /// again byte for byte was given the lost write's time, and noted
    /// again, its entry of the new epoch at or before the old base counted
    /// nowhere.
    #[test]
    fn an_open_that_keeps_an_entry_before_its_base_moves_the_base_back() {
        let (d, p) = kept_before_the_base("before-base");
        let w = Writer::open(&p, 5, 1024).unwrap();
        assert_eq!(w.head.base, 1, "the base not moved back to the entry kept");
        drop(w);
        let _ = std::fs::remove_dir_all(&d);

        let (d, p) = kept_before_the_base("before-base-again");
        let w = Writer::open(&p, 5, 1024).unwrap();
        append(&p, 6, 6);
        std::mem::forget(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(
            t.of(6),
            None,
            "write 6 made again given the lost write's time"
        );
        let _ = std::fs::remove_dir_all(&d);

        let (d, p) = kept_before_the_base("before-base-noted");
        let mut w = Writer::open(&p, 5, 1024).unwrap();
        noted(&mut w, 6, 6, 300, append(&p, 6, 6));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!((t.of(5), t.of(6)), (Some(100), Some(300)));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A head's print of its database is 4 KiB at most, as
    /// [`identity_of`] takes it: one naming more of the file's bytes is no
    /// head's, however they sum -- read, it was a buffer as long as the
    /// file it named, and on a 32-bit build `as usize` kept its length's
    /// low bits.
    #[test]
    fn a_print_past_4_kib_names_no_file() {
        let d = dir("print-past");
        let p = d.join("db.fennec");
        let bytes: Vec<u8> = (0..PRINT + 904).map(|i| i as u8).collect();
        std::fs::write(&p, &bytes).unwrap();
        let f = File::open(&p).unwrap();
        let id = identity_of(&f).unwrap();
        assert_eq!(id.print_len, PRINT as u64);
        assert!(is(&f, &id));
        let past = Identity {
            print_len: bytes.len() as u64,
            print: crate::crc::crc32c(0, &bytes),
            ..id
        };
        assert!(!is(&f, &past));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A head whose lives are not what a writer leaves is no head: more of
    /// them than it has room for, out of order, two of one entry, the last
    /// not the base's, none, a floor past the first. Read as one, the lives
    /// were looked for past the head's bytes, and an entry's life among
    /// lives in no order.
    #[test]
    fn a_head_whose_lives_no_writer_leaves_is_none() {
        let d = dir("lives-read");
        let id = identity_of(&File::open(db(&d)).unwrap()).unwrap();
        let read = |base: u64, floor: u64, of: &[(u64, u64)]| {
            let head = Head {
                generation: 1,
                slots: 1024,
                id,
                epoch: 7,
                base,
            };
            let of = of.to_vec();
            Head::read(&head.encode(&Lives { floor, of })).is_some()
        };
        assert!(read(30, 3, &[(10, 2), (20, 4), (30, 6)]));
        assert!(!read(30, 3, &[(20, 4), (10, 2), (30, 6)]), "out of order");
        assert!(!read(30, 3, &[(10, 2), (10, 4), (30, 6)]), "two of one");
        assert!(!read(30, 3, &[(10, 2), (20, 4)]), "the last not the base's");
        assert!(!read(0, 0, &[]), "none");
        assert!(!read(30, 11, &[(10, 2), (30, 6)]), "a floor past the first");
        let many: Vec<(u64, u64)> = (0..=LIVES as u64).map(|n| (n, 0)).collect();
        assert!(!read(LIVES as u64, 0, &many), "more than it has room for");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The epoch an open moves to is past every one its head names, a
    /// life's among them. No head a writer leaves names a life of an epoch
    /// past its own, so this is for crafted bytes alone: under them the
    /// next writer's entries were of an epoch the head already counts
    /// another life's by.
    #[test]
    fn an_open_moves_its_epoch_past_every_life_its_head_names() {
        let d = dir("lives-epoch");
        let p = db(&d);
        let five = append(&p, 1, 5);
        let head = Head {
            generation: 1,
            slots: 8,
            id: identity_of(&File::open(&p).unwrap()).unwrap(),
            epoch: 3,
            base: 5,
        };
        let lives = Lives {
            floor: 0,
            of: vec![(3, 9), (5, 2)],
        };
        let mut times = vec![0u8; HEAD + 8 * SLOT];
        times[..HINT].copy_from_slice(&head.encode(&lives));
        let kept = Entry {
            n: 5,
            last: 5,
            ms: 100,
            epoch: 2,
            mark: five,
        };
        let at = slot_at(kept.n, head.slots);
        times[at..at + SLOT].copy_from_slice(&kept.bytes(head.generation));
        let file = std::fs::read(&p).unwrap();
        assert_eq!(settled(&times, &file, 5), Some((6, 10)));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// An entry an open cut is not the one a later open keeps, though the
    /// file holds its bytes again -- the write made byte for byte, the
    /// process killed before its note. It counts nowhere: kept, the head's
    /// base stood at an entry no reader takes, and every time before it
    /// was past a gap.
    #[test]
    fn an_entry_an_open_cut_is_not_the_one_the_next_keeps() {
        let d = dir("cut-kept");
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        noted(&mut w, 6, 6, 110, append(&p, 6, 6));
        std::mem::forget(w);
        cut_to(&p, five);
        let w = Writer::open(&p, 5, 1024).unwrap();
        append(&p, 6, 6);
        std::mem::forget(w);
        let mut w = Writer::open(&p, 6, 1024).unwrap();
        assert_eq!(w.head.base, 1, "the entry kept");
        noted(&mut w, 7, 7, 300, append(&p, 7, 7));
        drop(w);
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(5), Some(100));
        assert_eq!(t.of(6), None, "write 6 given the lost write 6's time");
        assert_eq!(t.of(7), Some(300));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Writes 6 to 8 noted a millisecond apart at one mark -- 6 in one
    /// entry, 7 and 8 in the next -- and lost to a kill; then `remade` by a
    /// binary that keeps no times and leaves them, with no open of the
    /// times between; then an open. The times a reader is then given for
    /// writes 5 to 9.
    fn after_a_binary_keeping_no_times(name: &str, remade: impl Fn(&Path)) -> [Option<u64>; 5] {
        let d = dir(name);
        let p = db(&d);
        let mut w = Writer::open(&p, 0, 1024).unwrap();
        noted(&mut w, 1, 5, 100, append(&p, 1, 5));
        let five = mark(&p);
        let eight = append(&p, 6, 8);
        w.note(6, 6, 110, eight);
        w.note(7, 8, 120, eight);
        w.writes().unwrap().write().unwrap();
        std::mem::forget(w);
        cut_to(&p, five);
        remade(&p);
        drop(Writer::open(&p, 9, 1024).unwrap());
        let t = times(&p, 0);
        let _ = std::fs::remove_dir_all(&d);
        [5, 6, 7, 8, 9].map(|s| t.as_ref().and_then(|t| t.of(s)))
    }

    /// Write `s` appended in other bytes than [`append`] makes for it, as
    /// long.
    fn append_other(p: &Path, s: u64) {
        let mut rec = [0u8; 16];
        rec[..8].copy_from_slice(&s.to_le_bytes());
        rec[8..].copy_from_slice(&mix(!s).to_le_bytes());
        let mut f = OpenOptions::new().append(true).open(p).unwrap();
        std::io::Write::write_all(&mut f, &rec).unwrap();
    }

    /// What the times cannot settle (the module's text): a binary that
    /// keeps no times and leaves them beside the file, opened after a kill
    /// that lost writes already noted, cuts nothing. That binary is a
    /// release from before the times alone: a build of this tree that
    /// keeps none removes them as it opens the file to write
    /// (`fs::forget_times_unless_kept`). Held here to what the text says
    /// of it. The lost writes made again byte for byte, each is given the
    /// time of the earlier attempt at it, and a write made past them none.
    /// The last record noted made again and one before it of other bytes,
    /// the entries hold all the same -- the file ends, where they were
    /// noted, in the 8 bytes they were noted after -- and the other record
    /// is given the time of the lost write it took the place of. Other
    /// bytes where they were noted, and no entry for a lost write holds.
    /// The remedy is the operator's: `<file>.times` removed after such a
    /// release wrote the file, before a later server opens it.
    #[test]
    fn what_a_binary_keeping_no_times_makes_again_is_given_the_lost_writes_times() {
        let again = after_a_binary_keeping_no_times("limit-again", |p| {
            append(p, 6, 9);
        });
        assert_eq!(again, [Some(100), Some(110), Some(120), Some(120), None]);
        let before = after_a_binary_keeping_no_times("limit-before", |p| {
            append_other(p, 6);
            append(p, 7, 9);
        });
        assert_eq!(before, [Some(100), Some(110), Some(120), Some(120), None]);
        let last = after_a_binary_keeping_no_times("limit-last", |p| {
            append(p, 6, 7);
            append_other(p, 8);
            append(p, 9, 9);
        });
        assert_eq!(last, [Some(100), None, None, None, None]);
    }

    /// A head holds the lives of 249 opens before its own and no more: an
    /// open past that many lets the oldest go, and its entries count no
    /// more -- a time lost, an image for a reader that far behind -- while
    /// every later life's keep theirs.
    #[test]
    fn a_head_lets_go_of_the_oldest_life_it_has_no_room_for() {
        let d = dir("lives");
        let p = db(&d);
        let lives = LIVES as u64;
        // Its fsyncs taken as a history's are, in the device's place: 251
        // of them are a second of a Mac's, and more beside other tests.
        let len = HEAD + 1024 * SLOT;
        DISK.with(|d| *d.borrow_mut() = Some(Disk::new(len, 4096, 0)));
        for s in 1..=lives + 2 {
            let mut w = Writer::open(&p, s - 1, 1024).unwrap();
            noted(&mut w, s, s, 100 + s, append(&p, s, s));
            drop(w);
        }
        DISK.with(|d| *d.borrow_mut() = None);
        let (head, kept) = Head::read(&cached(&p)).unwrap();
        assert_eq!((head.base, kept.of.len()), (lives + 1, LIVES));
        assert_eq!(kept.of[0], (kept.floor, 1), "the oldest life kept");
        let t = times(&p, 0).unwrap();
        assert_eq!(t.of(kept.floor), None, "its run starts at an entry let go");
        assert_eq!(t.of(kept.floor + 1), Some(101 + kept.floor));
        assert_eq!(t.of(lives + 2), Some(102 + lives));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The bytes a sink follows as it appends end as the file does,
    /// whatever lengths the appends come in.
    #[test]
    fn the_tail_followed_is_the_files() {
        let mut file = b"FENECDB\x01".to_vec();
        let mut tail = tail_after(0, &file);
        for chunk in [
            &b"abc"[..],
            b"",
            b"defghijk",
            b"l",
            b"mnopqrstuvwxyz0123",
            b"45",
        ] {
            file.extend_from_slice(chunk);
            tail = tail_after(tail, chunk);
            let want = u64::from_le_bytes(file[file.len() - 8..].try_into().unwrap());
            assert_eq!(tail, want, "after {chunk:?}");
        }
    }

    // -- The crash model ---------------------------------------------------
    //
    // The tests above each hold one sequence of kills, power cuts and
    // reopens that somebody thought of, and each reading of the open found
    // another that nobody had. So here a machine makes them: many short
    // random histories of a times file and its database file, on a disk
    // that loses what a real one may ([`Disk`]) and, one in six, in a
    // machine that numbers its devices anew between two boots ([`moved`]),
    // each held to one property after every reopen and wherever a reader
    // looks (`no_history_of_kills_and_power_cuts_gives_a_write_anothers_time`).
    //
    // **The property.** A time a reader is given for write `n` is the time
    // noted for the record now at `n` in the file, by the append that put
    // those bytes there. Anything else must be no time: a write a death
    // lost, a record made again in its place byte for byte, a record no
    // note was made for -- none is ever given a time noted for another
    // append. No time is always a right answer, its reader takes an image;
    // so that the property is not kept by keeping nothing, a history no
    // death and no lost `Writes` has touched must give every noted write
    // within the ring's reach its time (`Run::reached`), and a run counts
    // the reopens that kept their times beside those that started over.
    //
    // **The limit.** One history the times do not settle, and the property
    // takes it for exactly what the module's text says of it (*What they
    // cannot settle*): a binary that keeps no times and leaves them beside
    // the file -- a release from before them; a build of this tree that
    // keeps none removes them -- appends where a death lost writes already
    // noted, before any open of this binary has its head on the disk. A
    // write it makes there may be given the time noted for the lost write
    // of its number, or none: that time only where the file holds the mark
    // the lost one's entry was noted at -- the last record noted made
    // again byte for byte -- never any other time, and none once an open
    // of this binary has not kept that entry (`Rec::lent`). The histories
    // have such a binary in them (`OLDER`), and a run counts the times the
    // limit gave.
    //
    // **What it leaves out.** Two threads at once, and a reader beside a
    // writer's `pwrite`: a history is one thread's, its readers between
    // two writes, and a kill falls between two `pwrite`s, never within
    // one. An error of a `pwrite` or an fsync, and the removal that ends
    // the times. A ring of another size at the next open, and times moved
    // with an image (`resum`, `renamed`). A torn record at the file's end,
    // which the database's open cuts before the times are opened: records
    // reach the file whole, each write 16 bytes, so one made again always
    // lies where the lost one did, and one of other bytes differs in its
    // last eight, which are all a mark holds of it. A page torn within
    // itself, and a times file whose length a power cut took. A clock that
    // goes back: every open is 10 ms after whatever went before. An inode
    // given again to a file renamed into the place (`Run::gone`), a file
    // taken out of the place and put back, and a writer started again by
    // its own process (`Writer::again`). Nor does it name, until now:
    // every record is one write of 16 bytes, so a place and a write's
    // number are one thing and an entry's `last` past the database's never
    // decides; a power cut takes a page's version at one of 12 distances
    // back from its newest (`BACK`), not any; after a history's first
    // death nothing asserts that times are kept, the opens that kept them
    // counted and printed, asserted in two pinned histories alone; the
    // file never loses a record it held at an open, as `open_as`'s fsync
    // holds it, so a base moved back never decides; a `Replace` is a copy
    // of the same bytes, where a compact writes others at other places;
    // and a binary keeping no times only appends, never cutting a torn
    // tail. The removal that ends the times, the ring of another size, an
    // entry outside its slot and a base moved back are held by the pinned
    // tests above, and its own find -- an open syncing only where it cut
    // an entry, 1 history in 30 000 (seed 17781), none of the default
    // 5 000 -- by `an_open_killed_before_its_heads_fsync_leaves_no_cut_entry_to_count_again`.

    /// SplitMix64: every choice a history makes comes from its seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            mix(self.0)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn one_in(&mut self, n: u64) -> bool {
            self.below(n) == 0
        }

        fn pick<T: Copy>(&mut self, of: &[T]) -> T {
            of[self.below(of.len() as u64) as usize]
        }

        /// One of `weights`, as often as its weight says.
        fn weighted(&mut self, weights: &[u64]) -> usize {
            let mut roll = self.below(weights.iter().sum());
            let passed = |w: &u64| {
                let hit = roll < *w;
                roll = roll.wrapping_sub(*w);
                hit
            };
            weights.iter().position(passed).unwrap()
        }
    }

    /// An open that starts the times over beside the file its head named
    /// leaves the new head unsynced, and a power cut brings the head before
    /// back with every entry it counted. Off: the disk takes an fsync after
    /// such a head is written, as an open that synced it would give it.
    const START_OVER: u8 = 1;
    /// A head whose base moved on is written before the ring it counts is
    /// on the disk: a slot a power cut leaves as the last fsync had it
    /// counts under the new base whatever its epoch. Off: the disk takes an
    /// fsync before such a head is written.
    const HEAD_FIRST: u8 = 2;
    /// A `Writes` of a writer two opens back or more lands: its entry, at or
    /// before the base by then, counts whatever its epoch. Off: it never
    /// lands, and a writer that old writes nothing but its hint as it is
    /// dropped.
    const LATE: u8 = 4;
    /// A binary that keeps no times and leaves them beside the file --
    /// a release from before them, which removes nothing; a build of this
    /// tree that keeps none removes them as it opens the file
    /// (`fs::forget_times_unless_kept`), and is not this -- appends while
    /// this one is down. Where it makes the last record noted before a
    /// kill again, byte for byte, no open can tell the file from the one
    /// the kill would have left a moment later: the limit, which the
    /// property names and takes for what it is ([`Rec::lent`]; the module's
    /// text, *What they cannot settle*). Off: no such binary appends.
    const OLDER: u8 = 8;
    /// An open is killed between its head's write and the fsync it owes
    /// that head -- for an entry it cut, or, `start-over` off, for the times
    /// it started over: the head is in the page cache alone, the next open
    /// reads it there, finds nothing left to settle and syncs nothing. Off:
    /// the kill comes after the fsync.
    const HEAD_UNSYNCED: u8 = 16;
    /// The machine comes up with the file's device numbered anew, and with
    /// a number it had before again later ([`Op::Renumber`]): a head on the
    /// disk names its own file by a number it does not go by, the open that
    /// reads it takes it for another file's and begins the times over, and
    /// that head left unsynced gives way, at a power cut, to the one before
    /// with every entry it counted. Off: the number never changes.
    const RENUMBERED: u8 = 32;

    /// What a history can be run without (`FENNEC_TIMES_MODEL_WITHOUT`, by
    /// these names), each the one thing a defect found in the open needed
    /// -- four found by reading it, `renumbered` the last of them,
    /// `head-unsynced` by this model -- or, `older-binary`, what the limit
    /// needs. A failing history is run again with all of them off, then
    /// with one on, then two, and the fewest it fails with say which defect
    /// it met ([`class`]); one that fails with all of them off met a defect
    /// none of these is.
    const SHAPES: [(u8, &str); 6] = [
        (START_OVER, "start-over"),
        (HEAD_FIRST, "head-first"),
        (LATE, "late"),
        (OLDER, "older-binary"),
        (HEAD_UNSYNCED, "head-unsynced"),
        (RENUMBERED, "renumbered"),
    ];

    thread_local! {
        /// The disk under the times of the history this thread runs.
        static DISK: std::cell::RefCell<Option<Disk>> = const { std::cell::RefCell::new(None) };
    }

    fn disk<T>(f: impl FnOnce(&mut Disk) -> T) -> T {
        DISK.with(|d| f(d.borrow_mut().as_mut().expect("a history's disk")))
    }

    /// A `pwrite` or an fsync of the times, as a call made it.
    #[derive(Clone)]
    enum Step {
        Wrote(usize, Vec<u8>),
        Synced,
    }

    /// What of the page cache a power cut finds on the disk
    /// ([`Disk::power_cut`]).
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Reached {
        /// Each page by itself, any version it had since the last fsync.
        Each,
        /// The file as it stood at one moment since.
        Whole,
        /// Nothing since the last fsync.
        Nothing,
        /// Everything.
        All,
        /// The head's page as it stands, no other.
        HeadOnly,
        /// Every page as it stands but the head's.
        RingOnly,
        /// The head's page as it stands, each other by itself.
        HeadAndSome,
        /// What the processes before wrote, nothing of the last one's: the
        /// kernel had the time between them, and none since.
        Before,
        /// What the processes before wrote, and of the last one's each page
        /// by itself any version.
        BeforeAndSome,
    }

    /// The times file as a machine holds it. The page cache holds what was
    /// written; an fsync makes the disk equal to it. Between fsyncs the
    /// kernel may write back any page at any moment, so at a power cut every
    /// page by itself holds any version it had in the cache since the last
    /// fsync, that fsync's included and nothing older; a kill without one
    /// loses nothing the cache holds. A page is 4 KiB or 16 KiB, as x86-64's
    /// and Apple's arm64's are: under the smaller every slot lies in another
    /// page than the head, under the larger the first 219 share the head's,
    /// and under either an entry can lie across two.
    #[derive(Clone)]
    struct Disk {
        page: usize,
        /// The shapes this history runs without.
        off: u8,
        cache: Vec<u8>,
        /// The file as the last fsync left it, and the `pwrite`s since: the
        /// first `before` of them by processes before the last.
        synced: Vec<u8>,
        since: Vec<(usize, Vec<u8>)>,
        before: usize,
        /// The generation of the head an open found naming its file, while
        /// that open runs: a head of another written then starts the times
        /// over beside their own file.
        own: Option<u64>,
        /// What the call being followed did, for a death inside it
        /// ([`stopped`]): each `pwrite` and fsync it made, a `pwrite` with
        /// the fsync a shape switched off puts before or after it.
        steps: Option<Vec<Vec<Step>>>,
    }

    impl Disk {
        /// No file yet: a new one's zeros, which read as no times at all.
        fn new(len: usize, page: usize, off: u8) -> Disk {
            Disk {
                page,
                off,
                cache: vec![0; len],
                synced: vec![0; len],
                since: Vec::new(),
                before: 0,
                own: None,
                steps: None,
            }
        }

        fn wrote(&mut self, at: usize, bytes: &[u8]) {
            let mut did = vec![Step::Wrote(at, bytes.to_vec())];
            let head = match (at, bytes.len() == HINT + 8) {
                (0, true) => Head::decode(bytes),
                _ => None,
            };
            if let Some(new) = head {
                let moved = Head::decode(&self.cache)
                    .is_some_and(|old| old.generation == new.generation && new.base > old.base);
                if moved && self.off & HEAD_FIRST != 0 {
                    did.insert(0, Step::Synced);
                }
                let over = self.own.take().is_some_and(|own| own != new.generation);
                if over && self.off & START_OVER != 0 {
                    did.push(Step::Synced);
                }
            }
            self.took(did);
        }

        fn sync(&mut self) {
            self.took(vec![Step::Synced]);
        }

        fn took(&mut self, did: Vec<Step>) {
            for step in &did {
                self.redo(step);
            }
            if let Some(steps) = &mut self.steps {
                steps.push(did);
            }
        }

        fn redo(&mut self, step: &Step) {
            match step {
                Step::Wrote(at, b) => {
                    self.cache[*at..*at + b.len()].copy_from_slice(b);
                    self.since.push((*at, b.clone()));
                }
                Step::Synced => {
                    self.synced.clone_from(&self.cache);
                    self.since.clear();
                    self.before = 0;
                }
            }
        }

        /// The power goes: the cache is what the disk held, each page the
        /// version `reached` and `seed` pick among those it had since the
        /// last fsync, and nothing older can come back after it.
        fn power_cut(&mut self, reached: Reached, seed: u64) {
            let pages = self.cache.len().div_ceil(self.page);
            // The writes that changed each page, in order: a page's versions
            // are the fsync's and one after each of them.
            let mut wrote = vec![Vec::new(); pages];
            for (i, (at, b)) in self.since.iter().enumerate() {
                for touched in &mut wrote[at / self.page..=(at + b.len() - 1) / self.page] {
                    touched.push(i);
                }
            }
            // A version is picked by how many writes back from the newest
            // it lies, as often near as far: the same pick names the same
            // version whatever an fsync long before took off the list, so a
            // history fails or holds by its shapes and not by its count.
            let back = |of: u64, len: usize| {
                const BACK: [usize; 14] = [0, 0, 1, 1, 2, 3, 4, 6, 8, 12, 16, 32, 64, usize::MAX];
                len.saturating_sub(BACK[(mix(seed ^ mix(of)) % BACK.len() as u64) as usize])
            };
            let moment = back(0, self.since.len());
            let mut image = self.synced.clone();
            for (p, wrote) in wrote.iter().enumerate() {
                let any = |from: usize| back(p as u64 + 1, wrote.len()).max(from);
                let before = wrote.partition_point(|&i| i < self.before);
                let kept = match (reached, p == 0) {
                    (Reached::Each, _) | (Reached::HeadAndSome, false) => any(0),
                    (Reached::Whole, _) => wrote.partition_point(|&i| i < moment),
                    (Reached::Nothing, _) | (Reached::HeadOnly, false) => 0,
                    (Reached::RingOnly, true) => 0,
                    (Reached::Before, _) => before,
                    (Reached::BeforeAndSome, _) => any(before),
                    _ => wrote.len(),
                };
                let (from, to) = (p * self.page, ((p + 1) * self.page).min(image.len()));
                for &i in &wrote[..kept] {
                    let (at, b) = &self.since[i];
                    let (a, z) = ((*at).max(from), (at + b.len()).min(to));
                    image[a..z].copy_from_slice(&b[a - at..z - at]);
                }
            }
            self.cache.clone_from(&image);
            self.synced = image;
            self.since.clear();
            self.before = 0;
        }
    }

    /// `call` run -- an open, a `Writes`, a writer's drop -- and, with
    /// `stop`, the process killed inside it: after that many of its
    /// `pwrite`s and fsyncs, counted around, the last being the whole call.
    /// The call runs to its end, each step followed, and the times are put
    /// back as the page cache and the disk stood after the step it died at.
    /// Whether it died.
    fn stopped<T>(p: &Path, stop: Option<u8>, call: impl FnOnce() -> T) -> (T, bool) {
        let Some(stop) = stop else {
            return (call(), false);
        };
        let mut at = disk(|d| {
            let before = d.clone();
            d.steps = Some(Vec::new());
            before
        });
        let out = call();
        let steps = disk(|d| d.steps.take()).unwrap();
        if steps.is_empty() {
            return (out, false);
        }
        let mut died = stop as usize % steps.len();
        // Killed after a head's write, it is killed before the fsync that
        // follows it -- the open's own, a step of its own, or the one
        // `start-over` off put there -- and after it with `head-unsynced`
        // off.
        let unsynced = at.off & HEAD_UNSYNCED == 0;
        let mut last = steps[died].len();
        if matches!(steps[died][..], [Step::Wrote(0, _), Step::Synced]) {
            last -= unsynced as usize;
        } else if !unsynced && matches!(steps[died][..], [.., Step::Wrote(0, _)]) {
            let synced = |did: &Vec<Step>| matches!(did[..], [Step::Synced]);
            died += steps[died..].iter().position(synced).unwrap_or(0);
            last = steps[died].len();
        }
        for step in steps[..died].iter().flatten().chain(&steps[died][..last]) {
            at.redo(step);
        }
        power_cut(p, &at.cache);
        disk(|d| *d = at);
        (out, true)
    }

    /// One step of a history. Each is something in any state, nothing
    /// where it does not apply, so that a failing history can be shortened
    /// by taking steps out.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Op {
        /// The database opened to write, where none is: what its file holds
        /// synced, as its own open does before the times are opened, then
        /// `Writer::open` at the file's last write, 10 ms after whatever
        /// went before -- no write made again shares a lost one's time. A
        /// reader looks from several places after it. `stop`: killed
        /// inside it ([`stopped`]).
        Open { stop: Option<u8> },
        /// `n` records of one write each, a millisecond apart, each noted,
        /// `per` to a `Writes`, written and in the file: what takes a ring
        /// to its wrap, the hint to its next store, a slot to a page's edge.
        Fill { n: u32, per: u8 },
        /// A record of `n` writes appended, `dt` ms after the one before
        /// (0: within the same): to the sink's buffer, not yet the file.
        /// `other`: not the bytes `append` makes for its writes, so a write
        /// made again is not byte for byte. Where no writer is open, by a
        /// binary that keeps no times, in the file and synced at once.
        Append { n: u8, dt: u8, other: bool },
        /// The writes the file lost at its end, to a death, appended again,
        /// each the bytes it was and `dt` ms after the one before: its
        /// clients' retries, an id given again.
        Again { dt: u8 },
        /// The feed lets go of the records not yet noted: no note is made
        /// for them.
        LetGo,
        /// `Writer::note` for each run of records of one millisecond
        /// appended since the last, all at the mark the appends stand at;
        /// `take`: `Writer::writes` after it, as the feed's note asks.
        Note { take: bool },
        /// `Writer::writes`: what is noted handed out, to be written.
        Take,
        /// A `Writes` handed out written: the oldest (0), the newest (255)
        /// or the one counted around. Any writer's of this process, so one
        /// of a writer before as well. `stop`: killed inside it.
        Write { which: u8, stop: Option<u8> },
        /// A `Writes` dropped unwritten: a durability never run.
        Lose { which: u8 },
        /// The buffer's records reach the file: all (0), or so many of the
        /// first, counted around.
        Flush { part: u8 },
        /// The database's fsync: what its file holds survives a power cut.
        SyncDb,
        /// The database closed: what is not yet noted noted and written
        /// (`note`), as a sink that writes its file under the lock does,
        /// the file written and synced, the writer dropped -- or, `late`,
        /// kept by whoever still holds it, to be dropped after later opens
        /// ([`Op::DropLate`]). The `Writes` handed out and not yet written
        /// stay with their holders. `stop`: killed inside the drop.
        Close {
            note: bool,
            late: bool,
            stop: Option<u8>,
        },
        /// A writer a close left held is dropped.
        DropLate { which: u8 },
        /// Another file renamed into the database's place, of the same
        /// bytes -- a compaction, an image -- and the times opened beside
        /// it as under the database's lock (`Writer::replaced`): no record
        /// of it has a time.
        Replace,
        /// The process killed: no drop, the `Writes` not yet written gone,
        /// the buffer's records lost. The page cache keeps every byte.
        Kill,
        /// The power goes: a kill, the times as `disk` of the page cache
        /// reached the disk, and of the records the database had not synced
        /// `keep` left (255: all), counted around -- lost from the end, at
        /// a record's boundary, as the database's own open cuts a torn tail
        /// before the times are opened.
        PowerCut { disk: Reached, keep: u8, seed: u32 },
        /// The kernel writes every page of the times back: the disk holds
        /// them as they stand, as after an fsync nobody asked for -- what
        /// half a minute without a write comes to.
        WriteBack,
        /// The machine comes up with the file's device under number `dev`
        /// of its own, one of a few, so that one it had comes back
        /// (`super::device`): every head written under another names a
        /// file on another device. What the page cache held of the times
        /// and of the file is on the disk, as an unmount leaves it. Nothing
        /// while a process lives: a number is its mount's while that stands.
        Renumber { dev: u8 },
        /// A reader of the file's records: `Times::read` after write
        /// `since`, counted around, its mapping `short` records short of
        /// the file, and `of` asked for every write.
        Read { since: u8, short: u8 },
    }

    /// What a history's file and disk are.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Shape {
        /// The ring's entries.
        slots: u64,
        /// The disk's page.
        page: usize,
        /// Writes the file holds before its first open: a database that
        /// kept no times.
        before: u8,
    }

    /// One write in the file, or in the buffer on its way there.
    struct Rec {
        /// 0 for the bytes `append` makes, another's for others.
        salt: u64,
        /// When it was appended.
        at: u64,
        /// The time noted for it, the entry that holds it and the mark
        /// that entry was noted at.
        noted: Option<u64>,
        entry: u64,
        mark: Mark,
        let_go: bool,
        /// The process that appended it, counted from 1; 0 for a binary
        /// that keeps no times.
        life: u32,
        /// The limit's one answer besides its own ([`Run::read`]): where a
        /// binary that keeps no times made it in the place of a write a
        /// death lost, no open of this binary having settled the times
        /// since, the note made for that write. None again once an open
        /// of this binary has not kept that note's entry ([`Run::open`]):
        /// cut, it counts no more.
        lent: Option<Lent>,
    }

    /// The note made for a write the file then lost: its time, its entry
    /// and the place the appends stood at as it was made. The entry holds
    /// wherever the file again ends there in the same 8 bytes -- the last
    /// record noted made again byte for byte -- and then times whatever
    /// lies at its writes' numbers.
    #[derive(Clone, Copy)]
    struct Lent {
        ms: u64,
        entry: u64,
        mark: Mark,
    }

    /// The last 8 bytes of write `s`'s record: [`append`]'s for salt 0.
    fn tail_of(s: u64, salt: u64) -> u64 {
        mix(s ^ salt << 32)
    }

    /// A directory, its database file and a descriptor to stand in for a
    /// killed writer's, for the histories one thread runs.
    struct Bench {
        d: PathBuf,
        p: PathBuf,
        /// The signature: its bytes, and the mark the file stands at with
        /// no write.
        signature: Vec<u8>,
        base: Mark,
        spare: Arc<File>,
    }

    impl Bench {
        /// The file as [`db`] makes it. A history writes and cuts it through
        /// one descriptor of its own -- an `open` is the slowest call a
        /// history makes, and it makes a hundred appends -- so the records
        /// it writes are held here to the ones [`append`] makes, and where
        /// it cuts to the place [`cut_to`] does.
        fn new(name: &str) -> Bench {
            let d = dir(name);
            let p = db(&d);
            let (signature, base) = (std::fs::read(&p).unwrap(), mark(&p));
            let three = append(&p, 1, 3);
            let mut bytes = signature.clone();
            for s in 1..=3u64 {
                bytes.extend_from_slice(&s.to_le_bytes());
                bytes.extend_from_slice(&tail_of(s, 0).to_le_bytes());
            }
            assert_eq!(std::fs::read(&p).unwrap(), bytes, "the model's records");
            assert_eq!((three.end, three.tail), (bytes.len() as u64, tail_of(3, 0)));
            cut_to(&p, base);
            assert_eq!(std::fs::read(&p).unwrap(), signature);
            Bench {
                signature,
                base,
                spare: Arc::new(File::open(&p).unwrap()),
                d,
                p,
            }
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.d);
        }
    }

    /// What the histories did, summed: the long run prints it, so that a
    /// change which keeps the property by throwing the times away shows.
    #[derive(Clone, Copy, Default)]
    struct Stats {
        histories: u64,
        steps: u64,
        /// Opens after the first that kept the times they found, started
        /// over beside the file their head named, and found no head naming
        /// it -- a file renamed in, a head a power cut took.
        kept: u64,
        over: u64,
        none: u64,
        /// Noted writes a reopened file held, and those given their time.
        noted: u64,
        given: u64,
        kills: u64,
        cuts: u64,
        inside: u64,
        /// Reads that had to give every noted write in reach its time.
        sure: u64,
        /// Times given by the limit: to a write a binary that keeps no
        /// times made in a lost one's place, the lost one's ([`Rec::lent`]).
        lent: u64,
    }

    impl Stats {
        fn add(&mut self, s: &Stats) {
            self.histories += s.histories;
            self.steps += s.steps;
            self.kept += s.kept;
            self.over += s.over;
            self.none += s.none;
            self.noted += s.noted;
            self.given += s.given;
            self.kills += s.kills;
            self.cuts += s.cuts;
            self.inside += s.inside;
            self.sure += s.sure;
            self.lent += s.lent;
        }
    }

    /// A history as it runs: the file's records and whose times they were
    /// noted at, the process and what it holds.
    struct Run<'a> {
        bench: &'a Bench,
        shape: Shape,
        off: u8,
        /// The writes, `recs[n - 1]` write `n`: the first `written` in the
        /// file, of them `durable` synced, the rest in the sink's buffer.
        /// And the file's bytes, as a reader maps them, with the file and
        /// the times open, once an open has made those.
        recs: Vec<Rec>,
        written: usize,
        durable: usize,
        bytes: Vec<u8>,
        file: File,
        times: Option<File>,
        /// The files a [`Op::Replace`] took the place of, held open to the
        /// history's end: a file system that gives a closed file's inode
        /// to the next one made (ext4, where APFS gives none again) made
        /// the second copy the file a head still on the disk names, and
        /// that head's entries, which the copy's bytes hold, the times of
        /// records `Replace` takes for untimed.
        gone: Vec<File>,
        /// What the file held past its end and lost: each write's salt, and
        /// the note made for it while its entry may still count -- until
        /// an open of this binary has its head on the disk ([`Self::open`]).
        lost: Vec<(u64, Option<Lent>)>,
        /// The writes a note was made for, or never will be.
        unnoted: usize,
        clock: u64,
        salts: u64,
        /// The process, the writer it has open, the `Writes` handed out and
        /// not yet written, each with the opens its process had made as it
        /// was and its first entry, and the writers closed and still held.
        alive: bool,
        w: Option<Writer>,
        out: Vec<(Writes, u32, u64)>,
        held: Vec<(Writer, u32)>,
        opens: u32,
        /// The newest entry handed out, the newest in the file, and where
        /// each entry's mark ends.
        handed: u64,
        landed: u64,
        ends: Vec<(u64, u64)>,
        /// Nothing has happened that may cost a write its time: no death,
        /// no `Writes` lost or late. And the newest entry a close left.
        sure: bool,
        left: Option<u64>,
        /// Every note made: its time, its writes and its process.
        notes: Vec<(u64, u64, u64, u32)>,
        life: u32,
        stats: Stats,
    }

    /// The `Writes` or the writer `which` names among `len`.
    fn among(which: u8, len: usize) -> usize {
        match which {
            u8::MAX => len - 1,
            k => k as usize % len,
        }
    }

    impl<'a> Run<'a> {
        fn new(bench: &'a Bench, shape: Shape, off: u8) -> Run<'a> {
            let mut run = Run {
                bench,
                shape,
                off,
                recs: Vec::new(),
                written: 0,
                durable: 0,
                bytes: bench.signature.clone(),
                file: Run::file(bench),
                times: None,
                gone: Vec::new(),
                lost: Vec::new(),
                unnoted: 0,
                clock: 1_000,
                salts: 0,
                alive: false,
                w: None,
                out: Vec::new(),
                held: Vec::new(),
                opens: 0,
                handed: 0,
                landed: 0,
                ends: Vec::new(),
                sure: true,
                left: None,
                notes: Vec::new(),
                life: 0,
                stats: Stats {
                    histories: 1,
                    ..Stats::default()
                },
            };
            run.file.set_len(bench.base.end).unwrap();
            for _ in 0..shape.before {
                run.push(0);
            }
            run.others();
            run
        }

        /// The database file as it now is, to read, write and cut.
        fn file(bench: &Bench) -> File {
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&bench.p)
                .unwrap()
        }

        /// Where the appends stand after `n` writes.
        fn mark_at(&self, n: usize) -> Mark {
            match n.checked_sub(1) {
                None => self.bench.base,
                Some(i) => Mark {
                    end: self.bench.base.end + 16 * n as u64,
                    tail: tail_of(n as u64, self.recs[i].salt),
                },
            }
        }

        /// The buffer's records up to write `upto` into the file, as
        /// [`append`] writes them.
        fn put(&mut self, upto: usize) {
            let at = self.bytes.len();
            for (i, r) in self.recs[self.written..upto].iter().enumerate() {
                let s = (self.written + i) as u64 + 1;
                self.bytes.extend_from_slice(&s.to_le_bytes());
                self.bytes
                    .extend_from_slice(&tail_of(s, r.salt).to_le_bytes());
            }
            self.file
                .write_all_at(&self.bytes[at..], at as u64)
                .unwrap();
            self.written = upto;
        }

        /// The buffer cut back to `keep` writes, and the file where it
        /// holds more, as [`cut_to`] cuts it.
        fn lose(&mut self, keep: usize) {
            let gone = self.recs.drain(keep.min(self.recs.len())..);
            let lent = |r: &Rec| {
                r.noted.map(|ms| Lent {
                    ms,
                    entry: r.entry,
                    mark: r.mark,
                })
            };
            let lost: Vec<(u64, Option<Lent>)> = gone.map(|r| (r.salt, lent(&r))).collect();
            self.lost.splice(..0, lost);
            self.durable = self.durable.min(keep);
            self.unnoted = self.unnoted.min(keep);
            if keep < self.written {
                self.written = keep;
                self.bytes
                    .truncate(self.bench.base.end as usize + 16 * keep);
                self.file.set_len(self.bytes.len() as u64).unwrap();
            }
        }

        /// A write of `salt` appended at the clock's time: to the buffer
        /// where a writer is open, and by a binary that keeps no times
        /// otherwise ([`Self::others`]).
        fn push(&mut self, salt: u64) {
            let open = self.w.is_some();
            // Whatever the file lost there, it holds this now. Made by a
            // binary that keeps no times, the lost write's entry was never
            // cut, and times it wherever that entry holds.
            let lent = match self.lost.drain(..self.lost.len().min(1)).next() {
                Some((_, lent)) if !open => lent,
                _ => None,
            };
            self.recs.push(Rec {
                salt,
                at: self.clock,
                noted: None,
                entry: 0,
                mark: self.bench.base,
                let_go: !open,
                life: if open { self.life } else { 0 },
                lent,
            });
        }

        /// The writes a binary that keeps no times appended are in the
        /// file, synced, and no note will be made for them.
        fn others(&mut self) {
            self.put(self.recs.len());
            self.durable = self.written;
            self.unnoted = self.written;
        }

        /// A writer gone with its process: no drop, so nothing written, and
        /// its descriptor closed as a dead process's are -- a thousand
        /// histories' writers forgotten whole would hold a thousand open.
        fn forget(&self, mut w: Writer) {
            w.file = Arc::clone(&self.bench.spare);
            w.queued = Vec::new();
            std::mem::forget(w);
        }

        fn kill(&mut self) {
            if self.w.is_some() || !self.out.is_empty() || !self.held.is_empty() {
                self.sure = false;
                self.left = None;
            }
            if let Some(w) = self.w.take() {
                self.forget(w);
            }
            for (w, _) in std::mem::take(&mut self.held) {
                self.forget(w);
            }
            self.out.clear();
            self.lose(self.written);
            self.alive = false;
        }

        /// Killed inside a call ([`stopped`]).
        fn die(&mut self) {
            self.stats.inside += 1;
            self.sure = false;
            self.left = None;
            self.kill();
        }

        /// The database's own open, or `replaced`, the one its times take
        /// beside a file renamed in under its lock.
        fn open(&mut self, stop: Option<u8>, replaced: bool) -> Result<(), String> {
            if self.w.is_some() {
                return Ok(());
            }
            if !self.alive {
                self.alive = true;
                self.opens = 0;
                self.life += 1;
                disk(|d| d.before = d.since.len());
            }
            self.clock += 10;
            self.durable = self.written;
            self.unnoted = self.written;
            if !self.out.is_empty() || !self.held.is_empty() {
                self.sure = false;
            }
            let (p, slots) = (&self.bench.p, self.shape.slots);
            let before = disk(|d| Head::decode(&d.cache))
                .filter(|h| h.slots == slots && is(&self.file, &h.id));
            let now = self.written as u64;
            let found = disk(|d| {
                d.own = before.map(|h| h.generation);
                d.cache[..HINT].to_vec()
            });
            let open = match replaced {
                true => Writer::replaced,
                false => Writer::open,
            };
            let (w, died) = stopped(p, stop, || open(p, now, slots).unwrap());
            disk(|d| d.own = None);
            // Settled: the open returned, or died with its head on the
            // disk. No entry it did not keep counts again: none noted for
            // a write the file has lost, whoever makes that write again,
            // and of those a binary that keeps no times made again
            // already, none past the entry kept ([`Rec::lent`]).
            let on_disk =
                |d: &mut Disk| d.cache[..HINT] != found[..] && d.cache[..HINT] == d.synced[..HINT];
            let kept = before.is_some_and(|h| h.generation == w.head.generation);
            if !died || disk(on_disk) {
                for lost in &mut self.lost {
                    lost.1 = None;
                }
                let cut = |entry: u64| !kept || entry > w.head.base;
                for r in &mut self.recs {
                    r.lent = r.lent.filter(|l| !cut(l.entry));
                }
            }
            let first = self.times.is_none();
            if first {
                let mut times = OpenOptions::new();
                let times = times.read(true).write(true).open(path_for(p));
                self.times = Some(times.unwrap());
            }
            if died {
                self.forget(w);
                self.die();
                return Ok(());
            }
            match before {
                _ if first => {}
                None => self.stats.none += 1,
                Some(_) if kept => self.stats.kept += 1,
                Some(_) => self.stats.over += 1,
            }
            if !kept {
                self.ends.clear();
            }
            let base = w.head.base;
            (self.handed, self.landed) = (w.top.n, w.top.n);
            self.opens += 1;
            self.w = Some(w);
            if let (true, Some(left)) = (self.sure, self.left) {
                if !kept || base != left {
                    return Err(format!(
                        "opened again with no death since, the times {} of the {left} a close \
                         left written",
                        match kept {
                            true => format!("kept entry {base}"),
                            false => "started over, keeping none".to_string(),
                        }
                    ));
                }
            }
            self.left = None;
            // What the model holds is what the code under test met.
            let held = |file: &File| {
                let mut b = vec![0; file.metadata().unwrap().len() as usize];
                file.read_exact_at(&mut b, 0).unwrap();
                b
            };
            assert!(
                disk(|d| d.cache == held(self.times.as_ref().unwrap())),
                "a pwrite of the times went past the model's disk"
            );
            assert!(held(&self.file) == self.bytes, "the model's file");
            // A reader behind by everything, and one behind by a record or
            // by half of them, turn about.
            self.read(0, 0, true)?;
            match (self.written as u64, self.opens % 2) {
                (0 | 1, _) => Ok(()),
                (len, 0) => self.read(len - 1, 0, false),
                (len, _) => self.read(len / 2, 0, false),
            }
        }

        fn append(&mut self, n: u8, dt: u8, other: bool) {
            let open = self.w.is_some();
            if !open && self.off & OLDER != 0 {
                return;
            }
            self.clock += if open { dt as u64 } else { 10 };
            self.salts += other as u64;
            for _ in 0..n {
                self.push(if other { self.salts } else { 0 });
            }
            if !open {
                self.others();
            }
        }

        fn again(&mut self, dt: u8) {
            let open = self.w.is_some();
            if !open && self.off & OLDER != 0 {
                return;
            }
            self.clock += if open { 0 } else { 10 };
            for _ in 0..self.lost.len() {
                self.clock += if open { dt as u64 } else { 0 };
                self.push(self.lost[0].0);
            }
            if !open {
                self.others();
            }
        }

        /// As the feed's note hands its records over: a run of one
        /// millisecond one `note`, every one at the mark the appends stand
        /// at, the records let go of passed over.
        fn note(&mut self) {
            let end = self.recs.len();
            let mark = self.mark_at(end);
            let Some(w) = self.w.as_mut() else {
                return;
            };
            let (mut i, mut gap) = (self.unnoted, false);
            while i < end {
                if self.recs[i].let_go {
                    (i, gap) = (i + 1, true);
                    continue;
                }
                let (first, ms) = (i, self.recs[i].at);
                while i < end && !self.recs[i].let_go && self.recs[i].at == ms {
                    i += 1;
                }
                w.note(first as u64 + 1, i as u64, ms, mark);
                let entry = w.top.n;
                for r in &mut self.recs[first..i] {
                    (r.noted, r.entry, r.mark) = (Some(ms), entry, mark);
                }
                match self.ends.last_mut() {
                    Some(last) if last.0 == entry => last.1 = mark.end,
                    _ => self.ends.push((entry, mark.end)),
                }
                self.notes.push((ms, first as u64 + 1, i as u64, self.life));
                gap = false;
            }
            if gap {
                w.gap(end as u64, mark);
            }
            self.unnoted = end;
        }

        /// What is noted handed out, and its first entry.
        fn taken(&mut self) -> Option<(Writes, u64)> {
            let w = self.w.as_mut()?;
            let q = w.writes()?;
            Some((q, std::mem::replace(&mut self.handed, w.top.n) + 1))
        }

        fn take(&mut self) {
            if let Some((q, first)) = self.taken() {
                self.out.push((q, self.opens, first));
            }
        }

        /// What is noted written at once, by whoever noted it.
        fn written_now(&mut self) {
            if let Some((q, _)) = self.taken() {
                q.write().unwrap();
                self.landed = self.handed;
            }
        }

        fn write(&mut self, which: u8, stop: Option<u8>) {
            if self.out.is_empty() {
                return;
            }
            let (q, born, first) = self.out.remove(among(which, self.out.len()));
            if self.off & LATE != 0 && self.opens >= born + 2 {
                return;
            }
            // A `Writes` a whole ring late writes over the newest entries
            // with its own: their times are gone, by the ring's size and
            // not by a defect -- nothing times a write wrongly for it.
            if born == self.opens {
                if self.landed >= first + self.shape.slots {
                    self.sure = false;
                }
                self.landed = self.landed.max(first + q.len() as u64 - 1);
            }
            if stopped(&self.bench.p, stop, || q.write().unwrap()).1 {
                self.die();
            }
        }

        fn fill(&mut self, n: u32, per: u8) {
            if self.w.is_none() {
                return;
            }
            for i in 1..=n {
                self.append(1, 1, false);
                self.note();
                if i % per.max(1) as u32 == 0 || i == n {
                    self.written_now();
                }
            }
            self.put(self.recs.len());
            self.durable = self.written;
        }

        fn close(&mut self, note: bool, late: bool, stop: Option<u8>) {
            if self.w.is_none() {
                return;
            }
            if note {
                self.note();
                self.written_now();
            }
            self.put(self.recs.len());
            self.durable = self.written;
            let w = self.w.take().unwrap();
            // Its drop writes what it still holds.
            (self.handed, self.landed) = (w.top.n, w.top.n);
            self.left = Some(w.top.n);
            if late {
                self.held.push((w, self.opens));
            } else if stopped(&self.bench.p, stop, || drop(w)).1 {
                self.die();
            }
        }

        fn drop_late(&mut self, which: u8) {
            if self.held.is_empty() {
                return;
            }
            let (mut w, born) = self.held.remove(among(which, self.held.len()));
            if self.off & LATE != 0 && self.opens >= born + 2 {
                w.queued.clear();
            }
            drop(w);
        }

        fn replace(&mut self) -> Result<(), String> {
            if self.w.is_none() {
                return Ok(());
            }
            // The sink writes its file under the lock before it is replaced.
            self.close(true, false, None);
            let (p, q) = (&self.bench.p, self.bench.d.join("new.fennec"));
            std::fs::copy(p, &q).unwrap();
            std::fs::rename(&q, p).unwrap();
            let before = std::mem::replace(&mut self.file, Run::file(self.bench));
            self.gone.push(before);
            self.lost.clear();
            for r in &mut self.recs {
                (r.noted, r.lent) = (None, None);
            }
            self.left = None;
            self.open(None, true)
        }

        fn power_cut(&mut self, reached: Reached, keep: u8, seed: u32) {
            self.kill();
            self.sure = false;
            self.left = None;
            let loose = self.written - self.durable;
            let keep = self.durable
                + match keep {
                    u8::MAX => loose,
                    k => k as usize % (loose + 1),
                };
            self.lose(keep);
            disk(|d| d.power_cut(reached, seed as u64));
            if let Some(times) = &self.times {
                disk(|d| times.write_all_at(&d.cache, 0)).unwrap();
            }
        }

        /// The device numbered anew between two processes ([`Op::Renumber`]).
        /// Under another number than the head was written under the times
        /// begin over, by the rule: the writes a close left timed have no
        /// time from there, and no defect in it.
        fn renumber(&mut self, dev: u8) {
            if self.alive || self.off & RENUMBERED != 0 {
                return;
            }
            if renumbered() != dev as u64 {
                self.sure = false;
                self.left = None;
            }
            disk(|d| d.redo(&Step::Synced));
            self.durable = self.written;
            renumber(dev as u64);
        }

        /// Whether a file `len` bytes long holds `mark`: the write that
        /// ends there in it, and of the bytes the mark was taken after.
        fn holds(&self, mark: Mark, len: u64) -> bool {
            let n = ((mark.end - self.bench.base.end) / 16) as usize;
            mark.end <= len && n <= self.written && self.mark_at(n) == mark
        }

        /// Whether a reader of a file `len` bytes long must be given the
        /// time of `r`, where nothing has cost one: its entry handed out,
        /// still in the ring with the one before it, and its mark held.
        fn reached(&self, r: &Rec, len: u64) -> bool {
            r.noted.is_some()
                && r.entry <= self.handed
                && r.entry + self.shape.slots >= self.handed + 2
                && self
                    .ends
                    .binary_search_by_key(&r.entry, |e| e.0)
                    .is_ok_and(|i| self.ends[i].1 <= len)
        }

        /// A reader after write `since`, its mapping `short` records short
        /// of the file, held to the property for every write.
        fn read(&mut self, since: u64, short: usize, reopened: bool) -> Result<(), String> {
            let bytes = &self.bytes[..self.bytes.len() - 16 * short.min(self.written)];
            let t = Times::read(&self.file, &self.bench.p, since, bytes);
            let sure = self.sure && self.out.is_empty() && self.held.is_empty();
            self.stats.sure += sure as u64;
            for n in 1..=self.recs.len() as u64 + 2 {
                let given = t.as_ref().and_then(|t| t.of(n));
                let rec = self.recs.get(n as usize - 1);
                let noted = rec.and_then(|r| r.noted);
                if reopened && noted.is_some() && n as usize <= self.written {
                    self.stats.noted += 1;
                    self.stats.given += given.is_some() as u64;
                }
                // The limit, and nothing else: a write a binary that
                // keeps no times made in a lost one's place, given the
                // time noted for the lost one, where the reader's bytes
                // hold the mark that note's entry was made at.
                let lent = rec
                    .and_then(|r| r.lent)
                    .filter(|l| self.holds(l.mark, bytes.len() as u64))
                    .map(|l| l.ms);
                if given.is_some() && given != noted && given == lent {
                    self.stats.lent += 1;
                }
                match given {
                    Some(ms) if noted != Some(ms) && lent != Some(ms) => {
                        let there = match rec {
                            None => "the file holds no such write".to_string(),
                            Some(r) => format!(
                                "the record there was appended at {} by process {}, {}",
                                r.at,
                                r.life,
                                match r.noted {
                                    Some(ms) => format!("noted at {ms}"),
                                    None => "never noted".to_string(),
                                }
                            ),
                        };
                        let whose = match self.notes.iter().find(|n| n.0 == ms) {
                            Some(&(_, first, last, life)) => {
                                format!(
                                    "what process {life} noted for its writes {first} to {last}"
                                )
                            }
                            None => "no note's time".to_string(),
                        };
                        return Err(format!(
                            "write {n} given {ms} by a reader at {since}: {there}; {ms} is {whose}"
                        ));
                    }
                    None if sure
                        && n > since
                        && rec.is_some_and(|r| self.reached(r, bytes.len() as u64)) =>
                    {
                        return Err(format!(
                            "write {n} given no time by a reader at {since}: noted at {} in \
                             entry {} of {}, and nothing has died or been lost",
                            noted.unwrap(),
                            rec.unwrap().entry,
                            self.handed
                        ));
                    }
                    _ => {}
                }
            }
            Ok(())
        }

        fn step(&mut self, op: Op) -> Result<(), String> {
            self.stats.steps += 1;
            match op {
                Op::Open { stop } => return self.open(stop, false),
                Op::Fill { n, per } => self.fill(n, per),
                Op::Append { n, dt, other } => self.append(n, dt, other),
                Op::Again { dt } => self.again(dt),
                Op::LetGo => {
                    for r in &mut self.recs[self.unnoted..] {
                        r.let_go = true;
                    }
                }
                Op::Note { take } => {
                    self.note();
                    if take {
                        self.take();
                    }
                }
                Op::Take => self.take(),
                Op::Write { which, stop } => self.write(which, stop),
                Op::Lose { which } => {
                    if !self.out.is_empty() {
                        drop(self.out.remove(among(which, self.out.len())));
                        self.sure = false;
                    }
                }
                Op::Flush { part } => {
                    let pending = self.recs.len() - self.written;
                    if pending > 0 {
                        let n = match part {
                            0 => pending,
                            k => 1 + (k as usize - 1) % pending,
                        };
                        self.put(self.written + n);
                    }
                }
                Op::SyncDb => self.durable = self.written,
                Op::Close { note, late, stop } => self.close(note, late, stop),
                Op::DropLate { which } => self.drop_late(which),
                Op::Replace => return self.replace(),
                Op::Kill => {
                    self.stats.kills += self.alive as u64;
                    self.kill();
                }
                Op::PowerCut { disk, keep, seed } => {
                    self.stats.cuts += 1;
                    self.power_cut(disk, keep, seed);
                }
                Op::WriteBack => disk(|d| d.redo(&Step::Synced)),
                Op::Renumber { dev } => self.renumber(dev),
                Op::Read { since, short } => {
                    let since = since as u64 % (self.recs.len() as u64 + 1);
                    return self.read(since, short as usize, false);
                }
            }
            Ok(())
        }
    }

    /// A history run on `bench` without the shapes `off`: the step it
    /// failed at and how, if it did, and what it did.
    fn replay(
        bench: &Bench,
        shape: Shape,
        ops: &[Op],
        off: u8,
    ) -> (Option<(usize, String)>, Stats) {
        let _ = std::fs::remove_file(path_for(&bench.p));
        let len = HEAD + shape.slots as usize * SLOT;
        DISK.with(|d| *d.borrow_mut() = Some(Disk::new(len, shape.page, off)));
        renumber(0);
        let mut run = Run::new(bench, shape, off);
        let failed = ops
            .iter()
            .enumerate()
            .find_map(|(i, op)| run.step(*op).err().map(|what| (i, what)));
        run.kill();
        let stats = run.stats;
        DISK.with(|d| *d.borrow_mut() = None);
        renumber(0);
        (failed, stats)
    }

    /// What the generator knows of the process as it writes a history: not
    /// what the run will hold, enough to ask for what can happen.
    #[derive(Default)]
    struct Gen {
        open: bool,
        out: u32,
        held: u32,
    }

    /// How a history lives. A tame one has no death and loses no `Writes`,
    /// so every read of it must give each noted write in reach its time; one
    /// of deaths has writers after the lock together and dies every few
    /// steps; one of closes is closed and opened in one process, its
    /// `Writes` and writers left to land opens later; a mixed one does all
    /// of it.
    #[derive(Clone, Copy, PartialEq)]
    enum Temper {
        Tame,
        Mixed,
        Deaths,
        Closes,
    }

    /// A write as far as it gets: appended, as a rule noted and handed out,
    /// its `Writes` written, its bytes in the file, synced -- each step
    /// left out now and then, for a later one or a death to find.
    fn a_write(r: &mut Rng, g: &mut Gen, ops: &mut Vec<Op>) {
        ops.push(Op::Append {
            n: r.pick(&[1, 1, 1, 2, 3]),
            dt: r.pick(&[0, 0, 1, 1, 1, 2, 7]),
            other: r.one_in(8),
        });
        its_way(r, g, ops);
    }

    /// What follows an append ([`a_write`]).
    fn its_way(r: &mut Rng, g: &mut Gen, ops: &mut Vec<Op>) {
        if r.below(100) < 85 {
            let take = !r.one_in(12);
            ops.push(Op::Note { take });
            g.out += take as u32;
            if g.out > 0 && r.below(100) < 72 {
                ops.push(Op::Write {
                    which: u8::MAX,
                    stop: None,
                });
                g.out -= 1;
            }
        }
        if r.below(100) < 55 {
            ops.push(Op::Flush { part: 0 });
            if r.one_in(2) {
                ops.push(Op::SyncDb);
            }
        }
    }

    /// Writers after the lock together, as under load: each one's record
    /// appended and noted, its `Writes` handed out, then four in five of
    /// them written, in any order, the others stalled -- and more often
    /// than not no byte of theirs in the file yet.
    fn a_burst(r: &mut Rng, g: &mut Gen, ops: &mut Vec<Op>) {
        let n = 2 + r.below(4);
        for _ in 0..n {
            ops.push(Op::Append {
                n: r.pick(&[1, 1, 2]),
                dt: r.pick(&[0, 1, 1]),
                other: r.one_in(10),
            });
            ops.push(Op::Note { take: true });
            g.out += 1;
        }
        for _ in 0..n {
            if g.out > 0 && !r.one_in(5) {
                ops.push(Op::Write {
                    which: r.below(g.out as u64) as u8,
                    stop: None,
                });
                g.out -= 1;
            }
        }
        if r.below(100) < 40 {
            ops.push(Op::Flush { part: 0 });
            if r.one_in(2) {
                ops.push(Op::SyncDb);
            }
        }
    }

    /// The history of `seed`. Rings are small as a rule -- 4 to 16 entries
    /// wrap within a history, and the hint, stored every 64th entry, is a
    /// wrap behind more often than not -- with the smallest a feed takes
    /// (1 024) and its default (65 536) among them. Most histories of a
    /// larger ring begin with a fill to one of its layout's edges, give or
    /// take three entries: a store of the hint, the first slot across a
    /// page of either size, the wrap.
    fn history(seed: u64) -> (Shape, Vec<Op>) {
        let mut r = Rng(mix(seed));
        let default = slots_for(64 << 20);
        let slots = match r.below(100) {
            0..=21 => 4,
            22..=31 => 5,
            32..=46 => 8,
            47..=54 => 16,
            55..=62 => 64,
            63..=70 => 96,
            71..=80 => 256,
            81..=98 => 1 << 10,
            _ => default,
        };
        let shape = Shape {
            slots,
            page: r.pick(&[4096, 16384]),
            before: if r.one_in(3) { r.below(4) as u8 } else { 0 },
        };
        let temper = r.pick(&[
            Temper::Tame,
            Temper::Mixed,
            Temper::Mixed,
            Temper::Deaths,
            Temper::Deaths,
            Temper::Closes,
        ]);
        let wild = temper != Temper::Tame;
        let mut ops = vec![Op::Open { stop: None }];
        if r.below(100) < if slots >= 64 { 70 } else { 30 } {
            let across = |page: usize| ((HEAD / page + 1) * page - HEAD) as u64 / SLOT as u64;
            let mut edges = vec![HINT_EVERY, 2 * HINT_EVERY, across(4096), across(16384)];
            if slots < default || r.one_in(16) {
                edges.extend([slots, slots]);
            }
            let n = (r.pick(&edges) + r.below(6)).saturating_sub(3).max(1) as u32;
            let per = if n > 2048 {
                64
            } else {
                r.pick(&[1, 1, 1, 2, 3])
            };
            ops.push(Op::Fill { n, per });
        }
        let mut g = Gen {
            open: true,
            ..Gen::default()
        };
        let len = ops.len() + 6 + r.below(if wild { 40 } else { 70 }) as usize;
        let cut = |r: &mut Rng| Op::PowerCut {
            disk: r.pick(&[
                Reached::Each,
                Reached::Each,
                Reached::Each,
                Reached::Whole,
                Reached::Whole,
                Reached::Nothing,
                Reached::All,
                Reached::HeadOnly,
                Reached::HeadOnly,
                Reached::HeadOnly,
                Reached::RingOnly,
                Reached::RingOnly,
                Reached::HeadAndSome,
                Reached::Before,
                Reached::Before,
                Reached::Before,
                Reached::BeforeAndSome,
                Reached::BeforeAndSome,
            ]),
            keep: r.pick(&[0, u8::MAX, u8::MAX, 1, 2]),
            seed: r.next() as u32,
        };
        let read = |r: &mut Rng| Op::Read {
            since: if r.one_in(2) { 0 } else { r.below(24) as u8 },
            short: if r.one_in(4) { 1 + r.below(3) as u8 } else { 0 },
        };
        let inside =
            |r: &mut Rng, one_in: u64| (wild && r.one_in(one_in)).then(|| r.below(8) as u8);
        while ops.len() < len {
            let mut died = false;
            if g.open {
                // A write, a burst, a `Writes` written, a note, one handed
                // out, records let go of, a flush, a sync, a read, a
                // `Writes` lost, a close, a kill, a power cut, the file
                // replaced, a writer held dropped, the times written back.
                let weights = match temper {
                    Temper::Tame => [36, 6, 12, 4, 2, 3, 6, 4, 6, 0, 8, 0, 0, 1, 0, 1],
                    Temper::Mixed => [32, 6, 12, 4, 2, 3, 6, 4, 6, 2, 7, 6, 7, 1, 2, 2],
                    Temper::Deaths => [26, 14, 10, 3, 2, 2, 5, 3, 5, 3, 3, 11, 12, 0, 1, 2],
                    Temper::Closes => [28, 4, 10, 4, 5, 6, 6, 3, 6, 1, 18, 2, 3, 1, 3, 2],
                };
                match r.weighted(&weights) {
                    0 => a_write(&mut r, &mut g, &mut ops),
                    1 => a_burst(&mut r, &mut g, &mut ops),
                    2 if g.out > 0 => {
                        let stop = inside(&mut r, 15);
                        ops.push(Op::Write {
                            which: r.pick(&[0, 0, u8::MAX, 1, 2]),
                            stop,
                        });
                        g.out -= 1;
                        died = stop.is_some();
                    }
                    3 => {
                        let take = !r.one_in(4);
                        ops.push(Op::Note { take });
                        g.out += take as u32;
                    }
                    4 => {
                        ops.push(Op::Take);
                        g.out += 1;
                    }
                    5 => ops.push(Op::LetGo),
                    6 => ops.push(Op::Flush {
                        part: r.below(4) as u8,
                    }),
                    7 => ops.push(Op::SyncDb),
                    8 => ops.push(read(&mut r)),
                    9 if g.out > 0 => {
                        ops.push(Op::Lose {
                            which: r.below(4) as u8,
                        });
                        g.out -= 1;
                    }
                    10 => {
                        // A tame history leaves no `Writes` to land late.
                        while !wild && g.out > 0 {
                            ops.push(Op::Write {
                                which: 0,
                                stop: None,
                            });
                            g.out -= 1;
                        }
                        let often = if temper == Temper::Closes { 2 } else { 3 };
                        let (late, stop) = (wild && r.one_in(often + 1), inside(&mut r, 12));
                        ops.push(Op::Close {
                            note: !r.one_in(often),
                            late,
                            stop,
                        });
                        g.open = false;
                        g.held += late as u32;
                        died = stop.is_some() && !late;
                    }
                    11 => {
                        ops.push(Op::Kill);
                        died = true;
                    }
                    12 => {
                        ops.push(cut(&mut r));
                        died = true;
                    }
                    13 if wild || g.out == 0 => ops.push(Op::Replace),
                    14 if g.held > 0 => {
                        ops.push(Op::DropLate { which: 0 });
                        g.held -= 1;
                    }
                    15 => ops.push(Op::WriteBack),
                    _ => {}
                }
            } else {
                // An open, a `Writes` of a writer before written, a writer
                // held dropped, a binary that keeps no times, a power cut,
                // the process's exit, a read, the times written back.
                let weights = match temper {
                    Temper::Tame => [90, 0, 0, 0, 0, 5, 5, 2],
                    Temper::Mixed => [62, 12, 6, 6, 6, 3, 5, 5],
                    Temper::Deaths => [70, 5, 2, 8, 8, 3, 4, 6],
                    Temper::Closes => [58, 18, 9, 4, 3, 2, 6, 4],
                };
                match r.weighted(&weights) {
                    0 => {
                        let stop = inside(&mut r, 10);
                        ops.push(Op::Open { stop });
                        (g.open, died) = (stop.is_none(), stop.is_some());
                    }
                    1 if g.out > 0 => {
                        ops.push(Op::Write {
                            which: r.below(4) as u8,
                            stop: None,
                        });
                        g.out -= 1;
                    }
                    2 if g.held > 0 => {
                        ops.push(Op::DropLate { which: 0 });
                        g.held -= 1;
                    }
                    3 if r.one_in(2) => ops.push(Op::Again { dt: 0 }),
                    3 => ops.push(Op::Append {
                        n: 1 + r.below(3) as u8,
                        dt: 0,
                        other: r.one_in(4),
                    }),
                    4 => {
                        ops.push(cut(&mut r));
                        died = true;
                    }
                    5 if wild || g.out + g.held == 0 => {
                        ops.push(Op::Kill);
                        died = true;
                    }
                    6 => ops.push(read(&mut r)),
                    7 => ops.push(Op::WriteBack),
                    _ => {}
                }
            }
            // A death inside a call is as often the power's as a kill.
            let inside_a_call = |op: Option<&Op>| {
                matches!(
                    op,
                    Some(Op::Open { .. } | Op::Write { .. } | Op::Close { .. })
                )
            };
            if died && inside_a_call(ops.last()) && r.one_in(2) {
                ops.push(cut(&mut r));
            }
            // As a rule the next process comes up -- one time in eight to be
            // killed as it opens -- and its clients make again the writes
            // the death lost, and others, half the time all the way to the
            // file; and two times in five it goes down again at once: a
            // crash loop, an upgrade, the power not yet steady.
            while died && r.below(100) < 75 {
                g = Gen {
                    open: true,
                    ..Gen::default()
                };
                // One restart in four comes after the kernel's write back.
                if r.one_in(4) {
                    ops.push(Op::WriteBack);
                }
                let stop = inside(&mut r, 8);
                ops.push(Op::Open { stop });
                if stop.is_some() {
                    if r.one_in(2) {
                        ops.push(cut(&mut r));
                    }
                    continue;
                }
                if r.below(100) < 60 {
                    ops.push(Op::Again {
                        dt: r.pick(&[0, 1, 1]),
                    });
                    its_way(&mut r, &mut g, &mut ops);
                }
                for _ in 0..r.below(4) {
                    a_write(&mut r, &mut g, &mut ops);
                }
                if r.one_in(2) {
                    ops.push(Op::Flush { part: 0 });
                    if r.one_in(2) {
                        ops.push(Op::SyncDb);
                    }
                }
                died = r.below(5) < 2;
                if died {
                    ops.push(match r.below(5) {
                        0 | 1 => cut(&mut r),
                        2 | 3 => Op::Kill,
                        _ => Op::Close {
                            note: true,
                            late: false,
                            stop: None,
                        },
                    });
                }
            }
            if died {
                g = Gen::default();
            }
        }
        // Whatever it ends in is read after one more open.
        if r.below(100) < 85 {
            if g.open {
                match r.below(4) {
                    0 if wild => ops.push(Op::Kill),
                    1 if wild => ops.push(cut(&mut r)),
                    _ => {
                        for _ in 0..g.out {
                            ops.push(Op::Write {
                                which: 0,
                                stop: None,
                            });
                        }
                        ops.push(Op::Close {
                            note: !r.one_in(3),
                            late: false,
                            stop: None,
                        });
                    }
                }
            }
            ops.push(Op::Open { stop: None });
        }
        (shape, moved(seed, ops))
    }

    /// `ops` as a machine whose devices are numbered as it finds them lives
    /// them, one history in six: after half its deaths it comes up with the
    /// file's device under another of its numbers, or the same. By choices
    /// of its own, so that a seed's history is in every other step the one
    /// it was before a device moved in any; and never between a death
    /// inside a call and the power cut that was it.
    fn moved(seed: u64, mut ops: Vec<Op>) -> Vec<Op> {
        let mut r = Rng(mix(seed ^ 0x6d_6f76_6564));
        if !r.one_in(6) {
            return ops;
        }
        let mut at = 0;
        while at < ops.len() {
            let died = matches!(
                ops[at],
                Op::Kill
                    | Op::PowerCut { .. }
                    | Op::Open { stop: Some(_) }
                    | Op::Write { stop: Some(_), .. }
                    | Op::Close { stop: Some(_), .. }
            );
            at += 1;
            let cut_next = matches!(ops.get(at), Some(Op::PowerCut { .. }));
            if died && !cut_next && r.one_in(2) {
                let dev = r.pick(&[0, 1, 1, 0, 2]);
                ops.insert(at, Op::Renumber { dev });
                at += 1;
            }
        }
        ops
    }

    /// Every shape's bit.
    const ALL: u8 = START_OVER | HEAD_FIRST | LATE | OLDER | HEAD_UNSYNCED | RENUMBERED;

    /// Which defect a failing history met: the fewest shapes it fails
    /// with, every other off -- none where it fails with all of them off,
    /// as a rule one, two where one defect's history needs another shape's
    /// step (an older binary's write as the write no note was made for) or
    /// where the fsync either shape's absence adds would have hidden it.
    fn class(bench: &Bench, shape: Shape, ops: &[Op], off: u8) -> u8 {
        let mut sets: Vec<u8> = (0..=ALL).filter(|on| on & off == 0).collect();
        sets.sort_by_key(|on| on.count_ones());
        sets.into_iter()
            .find(|on| replay(bench, shape, ops, ALL & !on).0.is_some())
            .expect("it failed with these")
    }

    fn class_name(class: u8) -> String {
        let names: Vec<&str> = SHAPES
            .iter()
            .filter(|s| class & s.0 != 0)
            .map(|s| s.1)
            .collect();
        match names.is_empty() {
            true => "none of the shapes".to_string(),
            false => names.join(" + "),
        }
    }

    /// `ops` with steps taken out, and made simpler, while it still fails
    /// as the defect it met: with the shapes of `class` on and no other,
    /// and with none of them off.
    fn shrunk(bench: &Bench, shape: Shape, mut ops: Vec<Op>, class: u8) -> Vec<Op> {
        // A ring of the default size takes a tenth of a second an open.
        let mut tries = if shape.slots > 1 << 10 { 60 } else { 1500 };
        let mut fails = |ops: &[Op]| {
            tries -= 1;
            let fails = |on: u8| replay(bench, shape, ops, ALL & !on).0.is_some();
            tries >= 0
                && fails(class)
                && !SHAPES
                    .iter()
                    .any(|s| class & s.0 != 0 && fails(class & !s.0))
        };
        if let Some((at, _)) = replay(bench, shape, &ops, ALL & !class).0 {
            ops.truncate(at + 1);
        }
        loop {
            let mut shorter = false;
            for i in (0..ops.len()).rev() {
                let mut less = ops.clone();
                less.remove(i);
                if fails(&less) {
                    (ops, shorter) = (less, true);
                }
            }
            for i in 0..ops.len() {
                let simpler = match ops[i] {
                    Op::Fill { n, .. } if n > 1 => vec![
                        Op::Fill { n: n / 2, per: 1 },
                        Op::Fill { n: n - 1, per: 1 },
                        Op::Fill { n, per: 1 },
                    ],
                    Op::Append { n, dt, other } => vec![
                        Op::Append {
                            n: 1,
                            dt: 1,
                            other: false,
                        },
                        Op::Append { n: 1, dt, other },
                        Op::Append { n, dt: 1, other },
                        Op::Append {
                            n,
                            dt,
                            other: false,
                        },
                    ],
                    Op::Open { stop: Some(_) } => vec![Op::Open { stop: None }],
                    Op::Write {
                        which,
                        stop: Some(_),
                    } => vec![Op::Write { which, stop: None }],
                    Op::Close { note, late, .. } => vec![
                        Op::Close {
                            note: true,
                            late: false,
                            stop: None,
                        },
                        Op::Close {
                            note,
                            late: false,
                            stop: None,
                        },
                        Op::Close {
                            note,
                            late,
                            stop: None,
                        },
                    ],
                    Op::PowerCut { disk, keep, seed } => vec![
                        Op::Kill,
                        Op::PowerCut {
                            disk: Reached::Nothing,
                            keep: u8::MAX,
                            seed: 0,
                        },
                        Op::PowerCut {
                            disk,
                            keep: u8::MAX,
                            seed,
                        },
                        Op::PowerCut {
                            disk: Reached::HeadOnly,
                            keep,
                            seed: 0,
                        },
                    ],
                    Op::Read { since, short } if since > 0 || short > 0 => {
                        vec![Op::Read { since: 0, short: 0 }]
                    }
                    _ => Vec::new(),
                };
                for op in simpler {
                    let mut less = ops.clone();
                    less[i] = op;
                    if op != ops[i] && fails(&less) {
                        (ops, shorter) = (less, true);
                        break;
                    }
                }
            }
            if !shorter {
                return ops;
            }
        }
    }

    /// A failing history, as a test that replays it.
    fn printed(seed: u64, class: u8, shape: Shape, ops: &[Op], whole: usize, failed: &str) {
        println!(
            "\nseed {seed} ({}), {} steps of its {whole}:",
            class_name(class),
            ops.len()
        );
        println!("    #[test]\n    fn a_history_of_seed_{seed}() {{");
        println!("        use {{Op::*, Reached::*}};");
        println!(
            "        held(\n            \"seed-{seed}\",\n            {shape:?},\n            &["
        );
        for op in ops {
            println!("                {op:?},");
        }
        println!("            ],\n        );\n    }}");
        println!("  {failed}");
    }

    /// A history that must hold: replayed, the property kept at every step.
    fn held(name: &str, shape: Shape, ops: &[Op]) {
        let bench = Bench::new(name);
        if let (Some((at, what)), _) = replay(&bench, shape, ops, 0) {
            panic!("after step {at}, {:?}: {what}", ops[at]);
        }
    }

    /// The limit as the model takes it (`Rec::lent`), and no more. A
    /// binary that keeps no times makes a write a kill lost again, byte
    /// for byte, with no open of this binary between: the open after it
    /// gives the write the lost one's time, which the property lets
    /// through and counts. So it does a record of other bytes made before
    /// one made again, where both were noted at one mark. With an open of
    /// this binary between -- it cut the lost writes' entries -- or with
    /// other bytes where the mark was taken, the same writes are held to
    /// no time, as any other is.
    #[test]
    fn the_model_takes_the_limit_for_what_it_is_and_no_more() {
        use Op::*;
        let bench = Bench::new("model-limit");
        let shape = Shape {
            slots: 1024,
            page: 4096,
            before: 0,
        };
        let a_write = Append {
            n: 1,
            dt: 1,
            other: false,
        };
        let noted = [
            Note { take: true },
            Write {
                which: 0,
                stop: None,
            },
        ];
        // One write, then two a millisecond apart noted at one mark: each
        // killed between the times' write and the file's.
        let open = Open { stop: None };
        let one = [&[open, a_write][..], &noted, &[Kill]].concat();
        let two = [&[open, a_write, a_write][..], &noted, &[Kill]].concat();
        let after = |lost: &[Op], then: &[Op]| {
            let ops = [lost, then].concat();
            let (failed, stats) = replay(&bench, shape, &ops, 0);
            assert_eq!(failed, None, "{then:?}");
            stats.lent
        };
        // No writer of ours open: what is appended is the other binary's.
        let again = Again { dt: 0 };
        let other = Append {
            n: 1,
            dt: 1,
            other: true,
        };
        assert!(after(&one, &[again, open]) > 0, "the limit never taken");
        assert_eq!(after(&one, &[open, Kill, again, open]), 0, "a cut entry");
        assert_eq!(after(&one, &[other, open]), 0, "other bytes at the mark");
        assert!(after(&two, &[other, again, open]) > 0, "the mark held");
        assert!(after(&two, &[again, open]) > 0, "both made again");
        assert_eq!(after(&two, &[other, other, open]), 0, "neither made again");
    }

    /// With no death and no `Writes` lost, every noted write still in the
    /// ring is given its time, whatever order the `Writes` ran in and
    /// however often the file is closed and opened: a ring of four here,
    /// wrapped three times.
    #[test]
    fn a_history_no_death_touched_gives_each_noted_write_in_reach_its_time() {
        use Op::*;
        let write = Write {
            which: 0,
            stop: None,
        };
        let close = Close {
            note: true,
            late: false,
            stop: None,
        };
        let read = Read { since: 0, short: 0 };
        let mut ops = vec![Open { stop: None }];
        for round in 0..4u8 {
            ops.extend([
                Append {
                    n: 1 + round % 2,
                    dt: 1,
                    other: false,
                },
                Note { take: true },
                Append {
                    n: 2,
                    dt: 0,
                    other: round == 2,
                },
                Note { take: false },
                Append {
                    n: 1,
                    dt: 0,
                    other: false,
                },
                Note { take: true },
                Write {
                    which: 255,
                    stop: None,
                },
                Flush { part: 1 },
                read,
                write,
                Flush { part: 0 },
                read,
                Append {
                    n: 1,
                    dt: 3,
                    other: false,
                },
                close,
                Open { stop: None },
            ]);
        }
        let shape = Shape {
            slots: 4,
            page: 4096,
            before: 2,
        };
        let bench = Bench::new("model-sure");
        let (failed, did) = replay(&bench, shape, &ops, 0);
        assert_eq!(failed, None);
        // Each open after the first kept, and the reads were ones that had
        // to give the times -- three a round, with no `Writes` on its way.
        assert_eq!((did.kept, did.over, did.none), (4, 0, 0));
        assert!(did.sure >= 4 * 3, "{} reads sure of their times", did.sure);
        assert!(did.given * 4 >= did.noted, "{} of {}", did.given, did.noted);
    }

    /// An open that cuts an entry writes its head and then syncs it. Killed
    /// between the two, it leaves that head in the page cache alone: the
    /// next open reads it there, finds the entry counting no more, nothing
    /// to cut and so nothing to sync. A power cut before the kernel writes
    /// the head's page back brings the head before, under which the entry
    /// counts as it did, and the write made again byte for byte in the
    /// meantime is given the lost one's time. Found by the model.
    #[test]
    fn an_open_killed_before_its_heads_fsync_leaves_no_cut_entry_to_count_again() {
        use {Op::*, Reached::*};
        held(
            "model-head-unsynced",
            Shape {
                slots: 1024,
                page: 4096,
                before: 0,
            },
            &[
                Open { stop: None },
                // Write 1: its entry written, its record not yet.
                Append {
                    n: 1,
                    dt: 1,
                    other: false,
                },
                Note { take: true },
                Write {
                    which: 0,
                    stop: None,
                },
                // The power goes with the times on the disk as they stand.
                PowerCut {
                    disk: All,
                    keep: 0,
                    seed: 0,
                },
                // The open cuts entry 1; killed after its head's write, the
                // first of its two steps.
                Open { stop: Some(0) },
                Open { stop: None },
                // The client's retry, in the file.
                Again { dt: 1 },
                Flush { part: 0 },
                PowerCut {
                    disk: Nothing,
                    keep: 255,
                    seed: 0,
                },
                Open { stop: None },
            ],
        );
    }

    /// The times started over beside their own file, as the two tests of it
    /// above have them, by another road: no `Writes` left unwritten, but a
    /// power cut that kept the head's page -- the hint and the newest
    /// entries, a ring of 1 024 just wrapped -- and none of the pages
    /// behind it. The walk back from the newest entry ends at the first
    /// lost page, every entry it met being past the file's end, though 217
    /// entries of the head's page hold. Found by the model.
    #[test]
    fn times_started_over_past_pages_a_power_cut_took_lend_no_lost_writes_time() {
        use {Op::*, Reached::*};
        held(
            "model-start-over",
            Shape {
                slots: 1024,
                page: 16384,
                before: 0,
            },
            &[
                Open { stop: None },
                Fill { n: 1023, per: 1 },
                // Entries 1 024, which stores the hint, and 1 025, in the
                // head's page; their records not yet in the file.
                Append {
                    n: 1,
                    dt: 1,
                    other: false,
                },
                Append {
                    n: 1,
                    dt: 1,
                    other: false,
                },
                Note { take: true },
                Write {
                    which: 0,
                    stop: None,
                },
                PowerCut {
                    disk: HeadOnly,
                    keep: 255,
                    seed: 0,
                },
                // Starts over: no entry holds.
                Open { stop: None },
                Again { dt: 1 },
                Flush { part: 0 },
                PowerCut {
                    disk: Nothing,
                    keep: 255,
                    seed: 0,
                },
                Open { stop: None },
            ],
        );
    }

    /// Every entry the ring holds is for a write a kill lost -- a ring of
    /// four, each of its four notes written ahead of its record, the entry
    /// the first open wrote under the last of them -- so the open after it
    /// keeps none and begins the times over beside their own file. It
    /// syncs that head: left in the page cache, a power cut brought the
    /// one before back with every entry it counted, and the same writes
    /// made again took the lost ones' times. The kernel had written the
    /// times back before the open, as half a minute without a write does.
    #[test]
    fn times_begun_over_where_every_entry_is_a_lost_writes_lend_none_its_time() {
        use {Op::*, Reached::*};
        let ahead = [
            Append {
                n: 1,
                dt: 1,
                other: false,
            },
            Note { take: true },
            Write {
                which: 0,
                stop: None,
            },
        ];
        let mut ops = vec![Open { stop: None }];
        for _ in 0..4 {
            ops.extend(ahead);
        }
        ops.extend([
            Kill,
            WriteBack,
            Open { stop: None },
            Again { dt: 1 },
            Flush { part: 0 },
            PowerCut {
                disk: Nothing,
                keep: 255,
                seed: 0,
            },
            Open { stop: None },
        ]);
        let shape = Shape {
            slots: 4,
            page: 4096,
            before: 0,
        };
        let bench = Bench::new("model-over-own");
        let (failed, did) = replay(&bench, shape, &ops, 0);
        assert_eq!(failed, None);
        assert_eq!((did.kept, did.over), (1, 1), "begun over, then kept");
    }

    /// [`times_begun_over_under_another_device_number_lend_no_lost_writes_time`]
    /// as a history: the machine stops with a write noted and its record
    /// not in the file, comes up with the device numbered anew -- the open
    /// begins the times over, their head naming another device -- takes
    /// the write again, stops before the kernel has written the new head
    /// back, and comes up under the first number. Found by the last
    /// reading before the change landed, in no history the model then
    /// made: a device kept its number in all of them.
    #[test]
    fn a_device_numbered_anew_and_back_brings_no_head_before_back() {
        use {Op::*, Reached::*};
        let ops = [
            Open { stop: None },
            // Write 1: its entry written, its record not yet.
            Append {
                n: 1,
                dt: 1,
                other: false,
            },
            Note { take: true },
            Write {
                which: 0,
                stop: None,
            },
            // The machine stops, the times on the disk as they stand.
            PowerCut {
                disk: All,
                keep: 0,
                seed: 0,
            },
            Renumber { dev: 1 },
            // Begins over: the head there names another device.
            Open { stop: None },
            // The client's retry, in the file and synced.
            Again { dt: 1 },
            Flush { part: 0 },
            SyncDb,
            PowerCut {
                disk: Nothing,
                keep: 255,
                seed: 0,
            },
            Renumber { dev: 0 },
            Open { stop: None },
        ];
        let shape = Shape {
            slots: 1024,
            page: 4096,
            before: 0,
        };
        let bench = Bench::new("model-renumbered");
        let (failed, did) = replay(&bench, shape, &ops, 0);
        assert_eq!(failed, None);
        // Each open after the first met a head naming another device: the
        // one before's, then the one the second began and synced.
        assert_eq!((did.kept, did.over, did.none), (0, 0, 2));
        // The same history with the device never numbered anew keeps its
        // times at both opens: the step is what the property was held to.
        let (failed, did) = replay(&bench, shape, &ops, RENUMBERED);
        assert_eq!(failed, None);
        assert_eq!((did.kept, did.over, did.none), (2, 0, 0));
    }

    /// The power goes inside an open, between its head's write and the
    /// fsync, and the head's page alone has reached the disk: the new
    /// head, its base moved onto an entry the page cache held, over a ring
    /// as the fsync before left it -- in that entry's slot the one of the
    /// same number an earlier open cut, noted for a write a kill lost and
    /// since made again byte for byte. It is of another epoch than the
    /// life the head kept there, and counts no more for lying at or before
    /// the base ([`Lives`]).
    #[test]
    fn a_head_a_power_cut_kept_alone_counts_no_entry_an_open_cut() {
        use {Op::*, Reached::*};
        held(
            "model-head-alone",
            Shape {
                slots: 8,
                page: 4096,
                before: 3,
            },
            &[
                Open { stop: None },
                // Write 4: its entry written, its record lost to the kill.
                Append {
                    n: 1,
                    dt: 1,
                    other: false,
                },
                Note { take: true },
                Write {
                    which: 255,
                    stop: None,
                },
                Kill,
                // Cuts the entry, and syncs: the disk holds it in its slot.
                Open { stop: None },
                // The client's retry, noted: the same entry number, of this
                // open's epoch, in the page cache alone.
                Again { dt: 1 },
                Close {
                    note: true,
                    late: false,
                    stop: None,
                },
                // Its head written, base on that entry; then the power.
                Open { stop: Some(0) },
                PowerCut {
                    disk: HeadOnly,
                    keep: 255,
                    seed: 0,
                },
                Open { stop: None },
            ],
        );
    }

    /// The seeds a run takes: `FENNEC_TIMES_MODEL_SEEDS`, a count or
    /// `from..to`, and 0 to this many where it is not set -- some six
    /// seconds of a debug build, a third of that again where the defects
    /// it meets are shortened to be printed.
    const SEEDS: u64 = 5000;

    fn seeds() -> std::ops::Range<u64> {
        let number = |s: &str| {
            s.parse()
                .expect("FENNEC_TIMES_MODEL_SEEDS is a count or from..to")
        };
        match std::env::var("FENNEC_TIMES_MODEL_SEEDS") {
            Err(_) => 0..SEEDS,
            Ok(v) => match v.split_once("..") {
                Some((from, to)) => number(from)..number(to),
                None => 0..number(&v),
            },
        }
    }

    /// The shapes `FENNEC_TIMES_MODEL_WITHOUT` names, apart by commas:
    /// none where it is not set.
    fn without() -> u8 {
        let Ok(v) = std::env::var("FENNEC_TIMES_MODEL_WITHOUT") else {
            return 0;
        };
        v.split(',')
            .filter(|name| !name.is_empty())
            .fold(0, |off, name| {
                match SHAPES.iter().find(|s| s.1 == name.trim()) {
                    Some(s) => off | s.0,
                    None => panic!(
                        "FENNEC_TIMES_MODEL_WITHOUT names {name}: one of {:?}",
                        SHAPES.map(|s| s.1)
                    ),
                }
            })
    }

    /// Many seeded histories of the times and their file -- notes written
    /// in any order, late or never, kills and power cuts between any two
    /// steps and inside an open, a `Writes` or a drop, the same writes made
    /// again, the device numbered anew between two boots -- each held to
    /// the property above. Each defect met is printed
    /// by its shapes ([`SHAPES`]) with its seeds, the rings and pages they
    /// were of, and the first of them shortened, as a test that replays it
    /// ([`held`]).
    ///
    /// `FENNEC_TIMES_MODEL_SEEDS=<count or from..to>` for a long run or one
    /// seed, `FENNEC_TIMES_MODEL_THREADS=<count>` to run it on several
    /// threads, `FENNEC_TIMES_MODEL_WITHOUT=<shapes>` to look past the
    /// defects known; `-- --nocapture` shows what a run that holds counted.
    #[test]
    fn no_history_of_kills_and_power_cuts_gives_a_write_anothers_time() {
        let (seeds, off) = (seeds(), without());
        let threads = std::env::var("FENNEC_TIMES_MODEL_THREADS").map_or(1, |v| {
            v.parse().expect("FENNEC_TIMES_MODEL_THREADS is a count")
        });
        let began = std::time::Instant::now();
        let next = AtomicU64::new(seeds.start);
        let found = std::sync::Mutex::new((Vec::new(), Stats::default()));
        std::thread::scope(|s| {
            for thread in 0..threads {
                let (next, found, seeds) = (&next, &found, &seeds);
                s.spawn(move || {
                    let bench = Bench::new(&format!("model-{thread}"));
                    let (mut failing, mut stats) = (Vec::new(), Stats::default());
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if seed >= seeds.end {
                            break;
                        }
                        let (shape, ops) = history(seed);
                        let (failed, did) = replay(&bench, shape, &ops, off);
                        stats.add(&did);
                        if failed.is_some() {
                            let class = class(&bench, shape, &ops, off);
                            failing.push((seed, class, shape));
                        }
                    }
                    let mut found = found.lock().unwrap();
                    found.0.extend(failing);
                    found.1.add(&stats);
                });
            }
        });
        let (mut failing, stats) = found.into_inner().unwrap();
        failing.sort_by_key(|f| f.0);
        println!(
            "times model: seeds {seeds:?} without {:?}, {} histories of {} steps in {:.1} s",
            SHAPES
                .iter()
                .filter(|s| off & s.0 != 0)
                .map(|s| s.1)
                .collect::<Vec<_>>(),
            stats.histories,
            stats.steps,
            began.elapsed().as_secs_f64()
        );
        println!(
            "  deaths: {} kills, {} power cuts, {} inside an open, a write or a drop",
            stats.kills, stats.cuts, stats.inside
        );
        println!(
            "  opens after the first: {} kept their times, {} started over beside their own \
             file, {} found no head naming it",
            stats.kept, stats.over, stats.none
        );
        println!(
            "  of {} noted writes a reopened file held, {} were given their time; {} reads had \
             to give every one in reach its time",
            stats.noted, stats.given, stats.sure
        );
        println!(
            "  the limit: {} times a write a binary keeping no times made in a lost one's \
             place was given the lost one's",
            stats.lent
        );
        let mut classes: Vec<u8> = failing.iter().map(|f| f.1).collect();
        classes.sort();
        classes.dedup();
        let bench = Bench::new("model-found");
        for class in classes {
            let of: Vec<u64> = failing
                .iter()
                .filter(|f| f.1 == class)
                .map(|f| f.0)
                .collect();
            println!(
                "\n{} failing of {}: seeds {:?}{}",
                of.len(),
                class_name(class),
                &of[..of.len().min(40)],
                if of.len() > 40 { " ..." } else { "" }
            );
            // By ring and page, with the first seed of each: a defect only
            // a ring of four meets is not one a feed's ring does.
            let mut by = std::collections::BTreeMap::new();
            for f in failing.iter().filter(|f| f.1 == class) {
                let of = by.entry((f.2.slots, f.2.page)).or_insert((0, f.0));
                of.0 += 1;
            }
            for ((slots, page), (count, first)) in by {
                println!(
                    "  {count} in a ring of {slots} on pages of {page}, the first seed {first}"
                );
            }
            // One of a defect known by its shape; of the others, which may
            // be several, a few.
            for &seed in &of[..of.len().min(if class == 0 { 4 } else { 1 })] {
                let (shape, ops) = history(seed);
                let short = shrunk(&bench, shape, ops.clone(), class);
                let failed = replay(&bench, shape, &short, ALL & !class).0.unwrap();
                printed(seed, class, shape, &short, ops.len(), &failed.1);
            }
        }
        assert!(
            failing.is_empty(),
            "{} of {} histories broke the property: each defect's first is printed above",
            failing.len(),
            stats.histories
        );
    }
}
