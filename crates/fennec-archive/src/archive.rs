//! Backups, and restoring to a moment.
//!
//! An archive is the replication stream written to a directory instead of
//! applied: base images, and after them every write with the time the
//! primary appended it -- or, where that clock stepped back, the latest time
//! stored before it, which `verify` and a restore then report. A restore
//! takes the latest image at or before the point asked for and appends the
//! writes after it up to that point -- a fennecdb file is an image and the
//! writes after it, so that is the whole restore -- then forks the result's
//! history, since it leaves the primary's history at that point (see
//! [`fennec_core::history`]).
//!
//! The archive is fed like a replica, so it holds only writes that were on
//! the primary's disk, and a `compact` on the primary loses it nothing: the
//! writes were archived as they reached the disk, before any compact folded
//! them into an image.
//!
//! ```text
//! image-<seq>-<time>.fennec  a base image: the database at change <seq>,
//!                            taken at <time> (ms since the epoch)
//! writes-<first>.log         "FENECLG\x01", then per write [time u64][record],
//!                            numbered on from <first>
//! history                    the history the archive is on
//! ```
//!
//! With a key (`fennec archive --key-file`) every one of them is sealed
//! (`seal.rs`): an image and the history whole, a segment a frame for each
//! batch of writes the primary sent, so a crash cuts off at most the frame
//! it was writing, as it cut a record short before. An archive is sealed or
//! it is not: a file of the other kind in it is refused, rather than a key
//! given for nothing or a sealed file read as garbage.
//!
//! A sealed file says what it is under its tags (`seal::Binding`): its
//! role, the archive's id -- made as the archive began -- and its tenant,
//! a segment's first change, an image's change and time, and when the
//! archive took its first image. Every read holds a file to its name and to
//! the archive's other files (`Archive::learned`): a segment renamed into
//! another's place, a file of another archive or tenant, an image where a
//! backup is asked for, is refused by name. The plain `began` is held to
//! what the images say, and a tenant's `presence` is sealed. A line sealed
//! in an earlier version goes on from an image of its end sealed in this
//! one, and an older file is read only before it (`Archive::older`).

use crate::seal::{self, Binding, Frames, Key, Role};
use fennec_core::codec::get_uvarint;
use fennec_core::engine::PinnedImage;
use fennec_core::history::History;
use fennec_http::replication::{fresh_id, Asking, Message, Receiver, Upstream};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// A segment is closed at this size and the next begins.
const SEGMENT: usize = 64 << 20;

const LOG_MAGIC: &[u8; 8] = b"FENECLG\x01";

/// How often the archive's own writes are fsynced. A write archived and lost
/// to a crash of the archiver is sent again: it resumes from what its disk
/// holds.
const SYNC_EVERY: Duration = Duration::from_millis(250);

/// The fewest bytes of writes an image by bytes waits for ([`Own::due`]):
/// a database of a few kilobytes taking writes was imaged as often as its
/// writes outweighed it, every few seconds, each an image's file, fsync and
/// name in the directory. A restore replays a mebibyte of writes in
/// milliseconds.
const IMAGE_FLOOR: u64 = 1 << 20;

/// How often [`Own`]'s images beside the stream look whether one is due.
const IMAGE_LOOK: Duration = Duration::from_millis(200);

/// How long an image beside the stream that failed waits to be tried
/// again: a full disk is not asked once a look.
const IMAGE_RETRY: Duration = Duration::from_secs(60);

/// How often a server's own archive lets go of what `--archive-keep` no
/// longer needs besides after each image: the window moves when no image
/// comes too.
const PRUNE_EVERY: Duration = Duration::from_secs(600);

/// What a server archiving its own stream asks of [`Archive::follow_on`]
/// besides `fennec archive`'s loop (`fennec-server --archive-to`): images
/// of the live database, each pinned and sent on a stream of its own beside
/// the writes' -- not built from the archive, as `consolidate` builds
/// `fennec archive`'s -- and where the archive stands, which the server's
/// shutdown waits for.
pub struct Own {
    /// The longest between two images once writes came after the last
    /// (`--archive-image-every`); one comes sooner once the writes taken
    /// since outweigh the last, [`IMAGE_FLOOR`] at least.
    image_every: Duration,
    /// What no restore within it needs, let go of after each image and
    /// every [`PRUNE_EVERY`] (`--archive-keep`).
    keep: Option<Duration>,
    /// The last change the archive holds, stored as each batch is taken.
    at: AtomicU64,
    /// The latest time a write is archived at: no image is named before it.
    latest: AtomicU64,
    /// The history the writes' stream is on: an image on another is passed
    /// over.
    history: AtomicU64,
    /// The writes' bytes taken since the last image.
    since_image: AtomicU64,
    /// The last image's change, time and bytes: `None` until the writes'
    /// stream first said hello, which takes the first image.
    image: Mutex<Option<(u64, u64, u64)>>,
}

impl Own {
    pub fn new(image_every: Duration, keep: Option<Duration>) -> Own {
        Own {
            image_every,
            keep,
            at: AtomicU64::new(0),
            latest: AtomicU64::new(0),
            history: AtomicU64::new(0),
            since_image: AtomicU64::new(0),
            image: Mutex::new(None),
        }
    }

    /// The last change the archive holds, as the stream's writes are taken.
    pub fn at(&self) -> u64 {
        self.at.load(Ordering::SeqCst)
    }

    /// `bytes` of writes taken, the archive now at `w`'s place.
    fn took(&self, w: &Writer, bytes: usize) {
        self.since_image.fetch_add(bytes as u64, Ordering::SeqCst);
        self.latest.store(w.latest, Ordering::SeqCst);
        self.at.store(w.at, Ordering::SeqCst);
    }

    /// Why an image is due, if one is: writes came after the last, and
    /// either their bytes outweigh it or `image_every` has passed since it.
    fn due(&self) -> Option<&'static str> {
        let (seq, time, len) = (*self.image.lock().unwrap_or_else(|e| e.into_inner()))?;
        if self.at() <= seq {
            return None;
        }
        if self.since_image.load(Ordering::SeqCst) >= len.max(IMAGE_FLOOR) {
            return Some("the writes since the last outweighed it");
        }
        let every = self.image_every.as_millis() as u64;
        (now_ms().saturating_sub(time) >= every)
            .then_some("--archive-image-every passed since the last")
    }
}

/// Where a restore stops.
#[derive(Clone, Copy, Debug)]
pub enum Target {
    /// Everything archived.
    End,
    /// Up to and including this change.
    Change(u64),
    /// Up to the last write appended at or before this time, ms since the
    /// epoch.
    Time(u64),
}

/// What a restore put in its file.
#[derive(Debug)]
pub struct Restored {
    /// The change the file ends at, the image it started from, and when the
    /// last write it holds was appended (none when it holds only the image).
    pub seq: u64,
    pub image: u64,
    pub time: Option<u64>,
    /// The tenant whose line its sealed files say it is, where they name
    /// one: a line restored as one database's says whose it is, as
    /// [`Verified::tenant`] does.
    pub tenant: Option<String>,
}

/// Where a restore stops and the image it starts from ([`Archive::plan`]),
/// nothing of it written yet: [`Archive::restore_planned`] writes it.
#[derive(Debug)]
pub struct Plan {
    /// The segments as the plan found them, each by its first change.
    segments: Vec<u64>,
    stop: u64,
    /// When the last write kept was appended, for a moment's restore.
    time: Option<u64>,
    /// The image's change, and the time its name holds.
    image: u64,
    taken: u64,
}

/// What `verify` found an archive holds, whole.
#[derive(Debug)]
pub struct Verified {
    pub images: usize,
    pub segments: usize,
    /// The change the oldest image is at and when it was taken: nothing
    /// before it can be restored.
    pub first: u64,
    pub from: u64,
    /// The last change, and when it was appended (none when only images).
    pub last: u64,
    pub to: Option<u64>,
    /// Bytes of a last record cut short at the end of the last segment --
    /// an archiver stopped mid-write, or a copy taken while it wrote, the
    /// segment's own magic too as it was made -- which the next archive
    /// run cuts off and a restore passes over.
    pub torn: usize,
    /// Changes no segment holds between two images, first to last: a
    /// restore to the end passes over them from the later image, but not
    /// to a moment inside them. An archiver that fell behind the primary's
    /// feed was sent an image and left one; a segment gone leaves one too.
    pub gaps: Vec<(u64, u64)>,
    /// The tenant whose line its sealed files say it is, where they name
    /// one: a line read as one database's says whose it is.
    pub tenant: Option<String>,
}

pub struct Archive {
    dir: PathBuf,
    /// The key its files are sealed with, if they are.
    key: Option<Key>,
    /// Set once an image was taken here: the segment being written ends
    /// at its next write, so the writes before the image are in segments of
    /// their own, which `prune` can let go of whole -- in the segment going
    /// on, they stayed until it reached its 64 MB.
    roll: AtomicBool,
    /// Set as writes are taken, and let go of as an image of the end is
    /// taken ([`Self::consolidate`]): an archiver of many tenants looks
    /// only at those written since.
    fresh: AtomicBool,
    /// Held through a consolidating round, and by the sweep as a writer
    /// opens the archive ([`Self::sweep`]): the scratch files rounds left
    /// that could not be removed, each said in the log once.
    scratch: Mutex<Vec<String>>,
    /// Where this made its directory, its place among the directories made
    /// in `parent` (0 once synced, or not made here): until the directory
    /// it is in is synced ([`Self::sync_dir`]), a crash could lose the name
    /// and every file in it along.
    made: AtomicU64,
    parent: Arc<Parent>,
    /// The tenant whose line of history this is under a node's root, which
    /// every sealed file in it names; `None` for one database's archive, or
    /// a line read as one, whose sealed files need only agree.
    tenant: Option<String>,
    /// What its sealed files say it is ([`Self::learned`]), once read or
    /// made.
    identity: Mutex<Option<Identity>>,
    /// Held while the image of a line's end its upgrade goes on from is
    /// looked for and sealed ([`Self::seal_before_version`]): a node's
    /// archiver seals it beside the stream as it starts, and the stream's
    /// first write to the tenant meanwhile waits for that one rather than
    /// assembling a second.
    sealing: Mutex<()>,
    /// The time the last image taken off a stream here was named by
    /// ([`Self::image_time`]): a server's own archive takes images beside
    /// its stream ([`Own`]), and two of one change named in the same
    /// millisecond, the stream's and one beside it, were one side file
    /// written by both.
    timed: AtomicU64,
}

/// The directory archives are made in, synced once for every one made in
/// it before: a node's tenants made in a pass have their names synced into
/// its root by the first segment written after, not once a tenant, which
/// was two fsyncs on the stream thread for each tenant's first segment
/// rather than one. An archive of its own has a parent of its own.
#[derive(Default)]
pub(crate) struct Parent {
    /// Directories made in it so far.
    made: AtomicU64,
    /// How many of them the last sync of it covered.
    synced: Mutex<u64>,
}

impl Parent {
    /// A directory made in it, made before this is called: its place.
    fn made(&self) -> u64 {
        self.made.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// The directory `dir` is in synced, unless a sync since the `n`th
    /// directory was made in it covered it. The count is read before the
    /// sync, so a sync covers only the directories made before it began.
    fn sync(&self, dir: &Path, n: u64) -> io::Result<()> {
        let mut synced = self.synced.lock().unwrap_or_else(|e| e.into_inner());
        if *synced >= n {
            return Ok(());
        }
        let covers = self.made.load(Ordering::SeqCst);
        sync_dir_of(dir)?;
        *synced = covers;
        Ok(())
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Makes the names made, renamed or removed in the directory `path` is in
/// durable: fennec-core's `sync_dir`, as the rewrite's rename uses it.
fn sync_dir_of(path: &Path) -> io::Result<()> {
    fennec_core::fs::sync_dir(path).map_err(|e| io::Error::other(e.to_string()))
}

fn corrupt(msg: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// A sync of the segment a stream's writes go into that failed. Never tried
/// again, as the database's own is not (`Database::fail`): a failed fsync
/// may have let go of the pages it was to write -- Linux marks them clean --
/// and a sync after it succeed over their loss, so a session going on from
/// the file would count as archived writes its disk does not hold. It ends
/// the follow whatever else ended the stream, a stop's cut among them
/// ([`Archive::follow_on`]).
#[derive(Debug)]
struct Unsynced(io::Error);

impl std::fmt::Display for Unsynced {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the archive's segment could not be synced: {}", self.0)
    }
}

impl std::error::Error for Unsynced {}

/// `e`, a failed sync of a session's segment, marked [`Unsynced`].
fn unsynced(e: io::Error) -> io::Error {
    io::Error::new(e.kind(), Unsynced(e))
}

fn is_unsynced(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Unsynced>())
}

/// What a session says once it synced what it took: the sync's failure over
/// whatever ended its stream. A stop's cut, a dropped connection or a record
/// refused is mended by the next session; writes the disk may not hold are
/// not, and said as the stream's end they were connected again from.
fn ended(took: io::Result<()>, synced: io::Result<()>) -> io::Result<()> {
    match synced {
        Ok(()) => took,
        Err(e) => Err(unsynced(e)),
    }
}

/// A restore's refusal of a write between its image and its stop that no
/// segment holds ([`Archive::plan`], and `assemble_into` as it copies).
fn lacks(want: u64, image: u64, stop: u64) -> io::Error {
    io::Error::other(format!(
        "the archive lacks change {want}: between image {image} and change {stop} it holds \
         no write there"
    ))
}

/// The flags a sealed archive's key is given with, as its refusals name
/// them: the shell's, and the one a server reads its own archive's with.
pub(crate) const KEY_FLAGS: &str = "--key-file, or a server's --archive-key-file";

/// A file of the other kind than the archive: a sealed one with no key, or
/// a plain one where the archive is sealed.
fn mixed(path: &Path, sealed: bool) -> io::Error {
    corrupt(match sealed {
        true => format!(
            "{}: sealed; give the key it was sealed with ({KEY_FLAGS})",
            path.display()
        ),
        false => format!("{}: not sealed, where the archive is", path.display()),
    })
}

/// What an archive's sealed files are bound to beside their roles and
/// numbers: the archive's id and its tenant, read from the files or made as
/// the first is sealed, and when it took its first image, as its images
/// say.
#[derive(Clone, Debug)]
struct Identity {
    archive: [u8; 16],
    tenant: String,
    began: Option<u64>,
    /// The image `began` was read from, until its first frame vouched for
    /// it (`Archive::began_of`): `None` once it has, or where this process
    /// sealed it.
    began_from: Option<PathBuf>,
    /// Where the first image or segment sealed in this version stands in
    /// the archive's order, by its name ([`place`]): an older version's is
    /// read only before it, and an older image only where it is an image
    /// (`Archive::older`), as an upgraded archiver leaves a line
    /// (`Archive::seal_before_version`). Read off the directory, or noted
    /// as a file lands (`Archive::landed`), never as it is bound.
    newer: Option<(u64, u64)>,
}

/// Where what a file holds stands in an archive's order: an image of
/// change `c` taken at `t` at `(c, t)`; a write `w` -- a segment's, from
/// its first -- at `(w - 1, u64::MAX)`, after every image of the change
/// before it and before any of its own.
fn place(image: Option<u64>, change: u64) -> (u64, u64) {
    match image {
        Some(time) => (change, time),
        None => (change.saturating_sub(1), u64::MAX),
    }
}

/// [`place`] in words, as a refusal names it.
fn place_said((change, time): (u64, u64)) -> String {
    match time {
        u64::MAX => format!("its segment beginning at change {}", change + 1),
        _ => format!("its image of change {change} taken at {time}"),
    }
}

/// Whose archive files of `tenant` are, in words.
fn whose(tenant: &str) -> String {
    match tenant {
        "" => "one database's".into(),
        t => format!("tenant `{t}`'s"),
    }
}

/// An archive's id as a refusal names it.
fn hex(id: &[u8; 16]) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// `(seq, time)` of a base image named `name`.
fn image_name(name: &str) -> Option<(u64, u64)> {
    let rest = name.strip_prefix("image-")?.strip_suffix(".fennec")?;
    let (seq, time) = rest.split_once('-')?;
    Some((seq.parse().ok()?, time.parse().ok()?))
}

/// The first change of a segment named `name`.
fn segment_name(name: &str) -> Option<u64> {
    name.strip_prefix("writes-")?
        .strip_suffix(".log")?
        .parse()
        .ok()
}

/// A write's record, whole, from the front of `bytes`: its length, or
/// `None` when it is cut short.
fn record_len(bytes: &[u8]) -> Option<usize> {
    match framed(bytes) {
        Framed::Whole(len) => Some(len),
        _ => None,
    }
}

/// How the record at the front of a segment's bytes frames.
enum Framed {
    /// Whole by its length, this many bytes.
    Whole(usize),
    /// Its head or its length runs past the end of the bytes: cut short.
    Short,
    /// Its head does not read.
    Bad,
}

fn framed(bytes: &[u8]) -> Framed {
    if bytes.is_empty() {
        return Framed::Short;
    }
    let mut pos = 1;
    let mut len = 0;
    for _ in 0..2 {
        len = match get_uvarint(bytes, &mut pos) {
            Ok(v) => v,
            Err(_) if pos >= bytes.len() => return Framed::Short,
            Err(_) => return Framed::Bad,
        };
    }
    match (pos as u64).checked_add(len) {
        Some(end) if end <= bytes.len() as u64 => Framed::Whole(end as usize),
        _ => Framed::Short,
    }
}

/// `(time, start, end, writes)` of each record in a segment's bytes: a
/// statement's writes are one record, a block's too, numbered on from the
/// write before it.
type Entries = Vec<(u64, usize, usize, u64)>;

/// The writes a record holds -- one, when it cannot say.
fn writes(record: &[u8]) -> u64 {
    fennec_core::engine::writes_in(record).unwrap_or(1).max(1)
}

/// How [`entries`] takes damage in a segment's records -- a record failing
/// its checksum, a head no record reads from, a record carrying none after
/// one that does -- past a record that carries one: what a reader does
/// (`verify`, a restore, an image's assembly), judging it as a database's
/// open does (`fennec_core::engine::judge_after`: by heads past a record
/// that frames, a byte at a time past one that does not) by the segment's
/// own claims, which [`Archive::take`] writes into each record -- refused
/// where a whole record after it says the segment was synced past it, cut
/// as a power cut's hole otherwise; or what the archiver going on does
/// ([`Archive::position`]), cutting it whatever follows and taking the
/// writes after it again from its primary. A record whose head or length
/// runs past the segment's end is its end, either way, nothing after it
/// looked at.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Damage {
    Judge,
    Cut,
}

/// A segment's records, and where the last whole one ends -- a crash can
/// leave a torn one after it.
///
/// A segment that is only a start of its magic, empty included, was cut
/// as it was made: [`Archive::take`] creates the file and writes the magic
/// in two calls, and a crash or a sync tool's copy between them finds an
/// empty file. It holds no write, and nothing of it is whole (0). Refused
/// as no segment, it made a copy taken then "not an archive segment"
/// (docs/design/replication.md), and an archiver stopped then could not go
/// on.
fn entries(data: &[u8], damage: Damage) -> io::Result<(Entries, usize)> {
    if LOG_MAGIC.starts_with(data) && data.len() < LOG_MAGIC.len() {
        return Ok((Vec::new(), 0));
    }
    if data.len() < LOG_MAGIC.len() || &data[..LOG_MAGIC.len()] != LOG_MAGIC {
        return Err(corrupt("not an archive segment".into()));
    }
    let mut out = Vec::new();
    let mut pos = LOG_MAGIC.len();
    // Whether a record carrying a checksum came yet: from then on damage
    // is judged as `damage` says, and before it as a segment from before
    // checksums always was.
    let mut checked = false;
    // How far the segment was synced, by the newest claim of a whole
    // record before the damage: what a judgment's look past it filters the
    // records it sums by.
    let mut durable = LOG_MAGIC.len();
    // Damage, where it starts: the entry's time, its record's head, which
    // a refusal names, and where the record ends if its head frames.
    let mut stopped: Option<(usize, usize, Option<usize>)> = None;
    while pos + 8 < data.len() {
        // No kind is 0. Zeros from a record's head -- its time -- to the
        // end, after a byte that is not zero, are a torn tail, as a
        // database's open reads them (`zero_tail`): an append whose length
        // reached the disk before its bytes. Any other zero head is refused
        // in a segment from before checksums, judged once: read on, every
        // 11 zeros were a write of its own, and a run with a byte after it
        // was scanned again at each of them.
        if data[pos + 8] == 0 {
            if fennec_core::engine::zero_tail(data, pos, LOG_MAGIC.len()) {
                break;
            }
            if !checked {
                return Err(corrupt(format!("unknown record kind 0 at {}", pos + 8)));
            }
            stopped = Some((pos, pos + 8, None));
            break;
        }
        let time = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap());
        let len = match framed(&data[pos + 8..]) {
            Framed::Whole(len) => len,
            // Cut short at the end: the segment's torn tail, as before
            // checksums, however much of a large record came before it.
            Framed::Short => break,
            Framed::Bad => {
                stopped = checked.then_some((pos, pos + 8, None));
                break;
            }
        };
        let record = &data[pos + 8..pos + 8 + len];
        // A record whose checksum fails -- its length on the disk, part of
        // its bytes not -- is damage, judged as `damage` says; so is one
        // carrying none after one that does, which an archiver framing
        // every record it takes never writes: stale bytes, or a flipped
        // bit, read as a write they would have moved every number after.
        match fennec_core::engine::checked_claim(record, pos + 8) {
            Some((false, _)) => {
                stopped = Some((pos, pos + 8, Some(pos + 8 + len)));
                break;
            }
            Some((true, claimed)) => {
                checked = true;
                durable = durable.max(claimed);
            }
            None if checked => {
                stopped = Some((pos, pos + 8, None));
                break;
            }
            None => {}
        }
        out.push((time, pos + 8, pos + 8 + len, writes(record)));
        pos += 8 + len;
    }
    if let Some((entry, at, ends)) = stopped.filter(|_| damage == Damage::Judge) {
        use fennec_core::engine::{judge_after, After, Laid};
        let laid = Laid { prefix: 8, durable };
        match judge_after(data, at, ends, laid) {
            After::Torn => {}
            After::Whole(whole) => {
                return Err(corrupt(format!(
                    "the record at {at} is damaged, and the whole record at {whole} says the \
                     segment was synced past it"
                )))
            }
            After::Unjudged => {
                return Err(corrupt(format!(
                    "the record at {at} is damaged, and what follows it could not be judged"
                )))
            }
        }
        pos = entry;
    }
    Ok((out, pos))
}

/// The segment being written.
struct Segment {
    path: PathBuf,
    /// Open while it is written, and closed once synced with nothing more
    /// to write ([`Writer::park`]): an archiver of a node's tenants holds
    /// a file open for each tenant writing, not for each it archives --
    /// a thousand would pass a shell's 256 descriptors on macOS.
    file: Option<File>,
    /// The number the next write gets, and the bytes so far.
    next: u64,
    len: usize,
    /// The bytes an fsync that completed covered: what each record
    /// appended claims ([`fennec_core::engine::claimed_into`]), and a
    /// reader judges damage by. Nothing, until this process synced the
    /// segment: what a process before it left may not be on the disk.
    durable: usize,
    dirty: bool,
    synced: Instant,
    /// Sealed: what its next frame is sealed with -- always this version's:
    /// an older archiver's segment is gone on in by none -- and the writes
    /// waiting to be sealed, whole records in each frame.
    sealed: Option<(Frames, Vec<u8>)>,
}

impl Segment {
    fn file(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            self.file = Some(OpenOptions::new().append(true).open(&self.path)?);
        }
        Ok(self.file.as_mut().expect("opened above"))
    }

    /// `bytes` appended, sealed in frames of `frame` bytes at most --
    /// [`seal::FRAME`], or a test's edge of one: a frame holds whole
    /// records, and a record longer
    /// than one goes in frames of its own, beginning one. A frame's length
    /// is a `u32`, and a batch was sealed as one frame whatever its size: a
    /// record of 4 GiB, which the feed sends alone, wrote a length wrapped.
    fn write_by(&mut self, bytes: &[u8], frame: usize) -> io::Result<()> {
        self.len += bytes.len();
        self.dirty = true;
        let Some((_, pending)) = &mut self.sealed else {
            return self.file()?.write_all(bytes);
        };
        // A frame written before the next is sealed: a seal refused after
        // it leaves the file holding every frame its chain counts.
        if !pending.is_empty() && pending.len() + bytes.len() > frame {
            self.flush_by(frame)?;
        }
        if let Some((_, pending)) = &mut self.sealed {
            pending.extend_from_slice(bytes);
            if pending.len() > frame {
                self.flush_by(frame)?;
            }
        }
        Ok(())
    }

    /// Seals what waits as a frame, and writes it.
    fn flush(&mut self) -> io::Result<()> {
        self.flush_by(seal::FRAME)
    }

    /// [`Self::flush`] in frames of `frame` bytes at most: more only where
    /// one record is longer.
    fn flush_by(&mut self, frame: usize) -> io::Result<()> {
        let Some(sealed) = &mut self.sealed else {
            return Ok(());
        };
        let out = frames_waiting(sealed, frame)?;
        if out.is_empty() {
            return Ok(());
        }
        self.file()?.write_all(&out)
    }

    fn sync(&mut self) -> io::Result<()> {
        self.flush()?;
        if self.dirty {
            self.file()?.sync_data()?;
            self.dirty = false;
            self.durable = self.len;
        }
        self.synced = Instant::now();
        Ok(())
    }

    fn park(&mut self) -> io::Result<()> {
        self.sync()?;
        self.file = None;
        Ok(())
    }
}

/// What waits sealed as a frame, in frames of `frame` bytes at most: more
/// only where one record is longer. Sealed on a copy of what the next
/// frame is sealed with, so a seal refused part way leaves it as it was.
fn frames_waiting(sealed: &mut (Frames, Vec<u8>), frame: usize) -> io::Result<Vec<u8>> {
    let (frames, pending) = sealed;
    if pending.is_empty() {
        return Ok(Vec::new());
    }
    let frame = frame.clamp(1, seal::FRAME);
    let mut out = Vec::with_capacity(pending.len() + pending.len() / frame * 32 + 32);
    let mut next = frames.clone();
    for chunk in pending.chunks(frame) {
        next.seal(false, chunk, &mut out)?;
    }
    *frames = next;
    pending.clear();
    Ok(out)
}

/// A batch's writes as a primary's stream sends them -- `times`, and
/// their records one after another -- each record whole beside its time.
pub(crate) fn batch_writes<'a>(
    times: &[u64],
    records: &'a [u8],
) -> io::Result<Vec<(u64, &'a [u8])>> {
    let mut out = Vec::with_capacity(times.len());
    let mut pos = 0;
    for &time in times {
        let len = record_len(&records[pos..])
            .ok_or_else(|| io::Error::other("a write record cut short"))?;
        out.push((time, &records[pos..pos + len]));
        pos += len;
    }
    if pos != records.len() {
        return Err(io::Error::other("records past the batch's times"));
    }
    Ok(out)
}

/// A segment of writes encoded whole, as its file reads once every write
/// is in it and synced: the log's magic, then each of `writes` as
/// [`Archive::take`] lays it -- `[time][record]`, the record framed as
/// this version frames one and claiming the object durable up to it, as a
/// segment put whole is -- sealed where `seal` says with what, the magic
/// a frame of its own after the head and the entries framed as
/// [`Segment::write_by`] frames a batch. An object a line in a bucket puts
/// whole, never appended to (`bucket_line::writer`).
pub(crate) fn segment_whole(
    seal: Option<(&Key, &Binding)>,
    writes: &[(u64, &[u8])],
    checked: &mut bool,
) -> io::Result<Vec<u8>> {
    let mut entries = Vec::with_capacity(writes.len());
    let mut at = LOG_MAGIC.len();
    for &(time, record) in writes {
        let mut e = Vec::with_capacity(record.len() + 16);
        e.extend_from_slice(&time.to_le_bytes());
        let pos = (at + 8) as u64;
        fennec_core::engine::claimed_into(&mut e, record, pos, pos, checked)
            .map_err(|e| corrupt(format!("a write at {pos}: {e}")))?;
        at += e.len();
        entries.push(e);
    }
    let Some((key, binding)) = seal else {
        let mut out = Vec::with_capacity(at);
        out.extend_from_slice(LOG_MAGIC);
        for e in &entries {
            out.extend_from_slice(e);
        }
        return Ok(out);
    };
    let mut out = Vec::new();
    let mut frames = seal::begin(key, binding, &mut out)?;
    frames.seal(false, LOG_MAGIC, &mut out)?;
    // As `write_by` frames them, into one object: refused part way, no
    // object is put.
    let mut sealed = (frames, Vec::new());
    for e in &entries {
        if !sealed.1.is_empty() && sealed.1.len().saturating_add(e.len()) > seal::FRAME {
            out.extend_from_slice(&frames_waiting(&mut sealed, seal::FRAME)?);
        }
        sealed.1.extend_from_slice(e);
        if sealed.1.len() > seal::FRAME {
            out.extend_from_slice(&frames_waiting(&mut sealed, seal::FRAME)?);
        }
    }
    out.extend_from_slice(&frames_waiting(&mut sealed, seal::FRAME)?);
    Ok(out)
}

/// [`segment_span`]'s answer: the last change and its time, where the last
/// whole record ends, and how many records there are.
pub(crate) type Span = (Option<(u64, u64)>, usize, usize);

/// What a segment's plain bytes hold, as a restore reads them: the last
/// change and the time it was appended at, none where it holds no write,
/// and where its last whole record ends -- short of its length where a
/// record is cut short after it, which an object put whole never is. A
/// line in a bucket holds each object it fetches to the changes its key
/// and the next object's say before it is placed (`bucket_line::read`).
/// Last, how many records it holds.
pub(crate) fn segment_span(plain: &[u8], first: u64) -> io::Result<Span> {
    let (list, end) = entries(plain, Damage::Judge)?;
    let mut last = None;
    let mut seq = first;
    for &(time, _, _, n) in &list {
        let to = seq
            .checked_add(n - 1)
            .ok_or_else(|| corrupt("a segment's changes run past the counter's end".into()))?;
        last = Some((to, time));
        seq = to
            .checked_add(1)
            .ok_or_else(|| corrupt("a segment's changes run past the counter's end".into()))?;
    }
    Ok((last, end, list.len()))
}

/// How many bytes a segment's plain bytes take where it holds its first
/// write alone, as that write's head says: the magic, the write's time and
/// its record whole. Read off the segment's first bytes before the rest:
/// a line in a bucket reads a segment past what one PUT of writes holds
/// whole only once this accounts for it (`bucket_line::read::one_write`).
/// Refused where the head is cut short in `head` or does not read.
pub(crate) fn one_write_len(head: &[u8]) -> io::Result<u64> {
    let at = LOG_MAGIC.len() + 8;
    if head.len() <= at || &head[..LOG_MAGIC.len()] != LOG_MAGIC {
        return Err(corrupt("not an archive segment's head".into()));
    }
    let record = &head[at..];
    let mut pos = 1;
    let mut len = 0;
    for _ in 0..2 {
        len = get_uvarint(record, &mut pos)
            .map_err(|_| corrupt("its first record's head does not read".into()))?;
    }
    (at as u64)
        .checked_add(pos as u64)
        .and_then(|n| n.checked_add(len))
        .ok_or_else(|| corrupt("its first record's length runs past the counter".into()))
}

/// An archive being written from a stream: where it stands, the history it
/// is on, and the segment its writes go on in.
pub(crate) struct Writer {
    at: u64,
    history: History,
    images: bool,
    segment: Option<Segment>,
    /// Writes taken since [`Self::taken`] was last asked.
    taken: u64,
    /// A record with a sum came on this stream: one without after it is
    /// damage ([`fennec_core::engine::claimed_into`]).
    checked: bool,
    /// The latest time a write is archived at, which no write after it is
    /// archived before ([`Archive::take`]): read from the last segment as
    /// the archive is opened to be written.
    latest: u64,
}

/// An image a hello brings, taken as it comes ([`Archive::hello_with`]):
/// what writes its bytes, checked as they stream, into the file it goes to
/// -- off a primary's stream (`Receiver::take_image`), or a node's.
pub(crate) type Incoming<'a> = &'a mut Writes<'a>;

/// What writes a file's bytes into the writer it is handed: an image
/// taken off a stream, or one written from a pin ([`Archive::put_with`]).
pub(crate) type Writes<'a> = dyn FnMut(&mut dyn Write) -> io::Result<()> + 'a;

/// What `write` writes, into `out`: after `head`, sealed a frame at a time
/// where `frames` is the seal begun under it ([`seal::Sealing`]: a frame
/// held at a time, never the file), plain through a buffer of a message's
/// size otherwise. [`Archive::put_with`]'s file, and an object of a line
/// in a bucket that a store takes in parts (`bucket_line::writer`), which
/// is no file: the sealing writer, split from where it writes.
pub(crate) fn written_into(
    head: &[u8],
    frames: Option<Frames>,
    write: &mut Writes<'_>,
    out: &mut dyn Write,
) -> io::Result<()> {
    match frames {
        // A frame of a mebibyte a write: no buffer besides.
        Some(frames) => {
            out.write_all(head)?;
            let mut sealing = seal::Sealing::new(frames, out);
            write(&mut sealing)?;
            sealing.finish()?;
        }
        None => {
            let mut out = io::BufWriter::with_capacity(fennec_http::replication::MESSAGE, out);
            write(&mut out)?;
            out.flush()?;
        }
    }
    Ok(())
}

/// What a stream's hello did to an archive.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Took {
    /// It goes on from where the hello says, from an image or not.
    Went,
    /// The image is not of the database the archive holds, as it stood at
    /// the archive's place: of a history that does not lead from the place,
    /// at or before it -- a database restored to an earlier moment, or
    /// another of the same name -- or another database's, wherever it is.
    /// Taken here, its writes would land among changes of the same numbers
    /// the archive holds -- a segment of the same name written over -- or
    /// after them, one archive then holding two databases; so it is not
    /// taken.
    Diverged,
}

impl Took {
    /// A stream's hello judged against an archive's place, wherever the
    /// archive is: at `at` on the history `ours`, holding an image or not;
    /// the hello at `seq` of `theirs`, bringing an image or not. An image
    /// on a history that does not lead from the place, at or before it, is
    /// [`Took::Diverged`] -- unless the archive ends on an image whose own
    /// history `theirs` goes on from, which `ends_on_image` answers from
    /// the archive's own store, that image's history or none, asked last
    /// and only then. Past the place nothing of it lands among the
    /// archive's changes, and a fork of the database it holds goes on from
    /// its image: a replica promoted short of the archive's last writes
    /// does. Another database's is diverged there too, told by its
    /// lineage's first id, which every fork keeps
    /// ([`fennec_core::history::History::forked`]): an archiver of B given
    /// A's archive, B further on than A ever was, ended it on B's image,
    /// and A's own was refused from then on. A history of no lineage names
    /// no database: a primary's before it had one of its own, and an
    /// archive's of backups alone, whose last image's is asked for it.
    /// Without an image, a hello somewhere else than the place is refused.
    /// A directory's archive ([`Archive::hello_with`]), a line in a bucket
    /// (`bucket_line::follow`) and a node's root there
    /// (`node_archive::bucket`) each call it.
    pub(crate) fn judge(
        (at, ours, holds_image): (u64, &History, bool),
        theirs: &History,
        seq: u64,
        brings_image: bool,
        ends_on_image: &mut dyn FnMut() -> io::Result<Option<History>>,
    ) -> io::Result<Took> {
        if !brings_image {
            return match seq == at {
                true => Ok(Took::Went),
                false => Err(io::Error::other("the primary started somewhere else")),
            };
        }
        if !holds_image {
            return Ok(Took::Went);
        }
        let diverged = if seq > at {
            let another = |ours: &History| match (ours.lineage.first(), theirs.lineage.first()) {
                (Some(a), Some(b)) => a.0 != b.0,
                _ => false,
            };
            match ours.lineage.is_empty() {
                true => ends_on_image()?.is_some_and(|ours| another(&ours)),
                false => another(ours),
            }
        } else {
            let leads = |ours: &History| theirs.continues(ours.current(), at, seq);
            !leads(ours) && !ends_on_image()?.is_some_and(|ours| leads(&ours))
        };
        Ok(match diverged {
            true => Took::Diverged,
            false => Took::Went,
        })
    }

    /// The refusal of a hello [`Took::Diverged`] from the place `at`: `what`
    /// it is, an archive or a line, `at`, and `own`, where to archive the
    /// primary instead.
    pub(crate) fn refused(seq: u64, at: u64, (what, own): (&str, &str)) -> io::Error {
        let why = match seq > at {
            true => format!("it is another database, and {what} holds one"),
            false => format!(
                "it was restored to an earlier moment, or is another database. Its writes would \
                 land among those {what} holds"
            ),
        };
        corrupt(format!(
            "the primary is at change {seq} on a history that does not lead from {what}'s \
             change {at}: {why}; archive it {own} of its own"
        ))
    }
}

impl Writer {
    /// The last change the archive holds, and the history it is on.
    pub(crate) fn place(&self) -> (u64, u64) {
        (self.at, self.history.current())
    }

    /// Whether it holds no image to start from.
    pub(crate) fn wants_image(&self) -> bool {
        !self.images
    }

    /// Writes taken since last asked.
    pub(crate) fn taken(&mut self) -> u64 {
        std::mem::take(&mut self.taken)
    }

    /// Its writes on disk.
    pub(crate) fn sync(&mut self) -> io::Result<()> {
        match &mut self.segment {
            Some(s) => s.sync(),
            None => Ok(()),
        }
    }

    /// Whether its file is open and its last sync [`SYNC_EVERY`] ago: what
    /// it took since is synced and the file closed, where the next batch
    /// would otherwise be what synced it -- a tenant that wrote once would
    /// keep its file open as long as the stream ran.
    pub(crate) fn due(&self) -> bool {
        self.segment
            .as_ref()
            .is_some_and(|s| s.file.is_some() && s.synced.elapsed() >= SYNC_EVERY)
    }

    /// Synced, and its file closed until the next write.
    pub(crate) fn park(&mut self) -> io::Result<()> {
        if let Some(s) = &mut self.segment {
            s.sync()?;
            s.file = None;
        }
        Ok(())
    }
}

/// A segment's writes, and for a sealed one where its last whole frame
/// ends and what the frame after it is sealed with: none where it is not
/// gone on in -- cut inside its head, or of a version before this one,
/// which a segment of this version follows.
struct Read {
    plain: Vec<u8>,
    sealed: Option<(usize, Option<Frames>)>,
    /// The file's own length.
    len: usize,
}

impl Archive {
    pub fn new(dir: impl AsRef<Path>) -> io::Result<Archive> {
        Archive::with_key(dir, None)
    }

    /// An archive whose files are sealed with `key`, or plain without one.
    pub fn with_key(dir: impl AsRef<Path>, key: Option<Key>) -> io::Result<Archive> {
        Archive::in_parent(dir, key, None, &Arc::default())
    }

    /// [`Self::with_key`] of tenant `tenant`'s line under a node's root:
    /// every sealed file in it must name the tenant, so another tenant's
    /// files put in its place are refused rather than restored as its own.
    pub fn of_tenant(dir: impl AsRef<Path>, key: Option<Key>, tenant: &str) -> io::Result<Archive> {
        Archive::in_parent(dir, key, Some(tenant), &Arc::default())
    }

    /// [`Self::with_key`], of `tenant`'s line where it is one, in a
    /// directory whose sync it shares with the other archives made in it
    /// ([`Parent`]): a node's tenants in its root.
    pub(crate) fn in_parent(
        dir: impl AsRef<Path>,
        key: Option<Key>,
        tenant: Option<&str>,
        parent: &Arc<Parent>,
    ) -> io::Result<Archive> {
        let made = !dir.as_ref().is_dir();
        fennec_core::fs::create_dir_private(dir.as_ref())?;
        Ok(Archive {
            dir: dir.as_ref().to_path_buf(),
            key,
            roll: AtomicBool::new(false),
            fresh: AtomicBool::new(true),
            scratch: Mutex::new(Vec::new()),
            made: AtomicU64::new(if made { parent.made() } else { 0 }),
            parent: Arc::clone(parent),
            tenant: tenant.map(str::to_string),
            identity: Mutex::new(None),
            sealing: Mutex::new(()),
            timed: AtomicU64::new(0),
        })
    }

    /// What this archive's sealed files say it is: its id, its tenant and
    /// when it began, read from their heads ([`seal::bound_in`]) once and
    /// kept. Refused where two disagree -- two archives' files in one
    /// directory, two tenants', two first images -- or where they name
    /// another tenant than the one this is the line of. The file the id and
    /// tenant are taken from is vouched for by its first frame
    /// ([`seal::vouched_in`]), and `began` by its image's once it is asked
    /// for ([`Self::began_of`]); the other heads need only agree, each file
    /// held to this once its frames open ([`Self::held`]): a head changed to
    /// agree opens nothing. `None` where no file is sealed in this version: a
    /// plain archive, one sealed before, or one not begun.
    fn learned(&self) -> io::Result<Option<Identity>> {
        let mut held = self.identity.lock().unwrap_or_else(|e| e.into_inner());
        if held.is_none() {
            *held = self.scan()?;
        }
        Ok(held.clone())
    }

    /// [`Self::learned`]'s reading of the files' heads.
    fn scan(&self) -> io::Result<Option<Identity>> {
        let Some(key) = &self.key else {
            return Ok(None);
        };
        let mut names = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            let name = e?.file_name().to_string_lossy().into_owned();
            let kept = matches!(name.as_str(), "history" | "presence");
            if kept || image_name(&name).is_some() || segment_name(&name).is_some() {
                names.push(name);
            }
        }
        names.sort_unstable();
        let mut found: Option<(Identity, PathBuf)> = None;
        // When the archive began, the image it was read from, and whether
        // that image's first frame vouched for it here.
        let mut began: Option<(u64, PathBuf, bool)> = None;
        // The first image or segment sealed in this version, by its name.
        let mut newer: Option<(u64, u64)> = None;
        for name in names {
            let path = self.dir.join(&name);
            // A head is read before its file is opened, and anyone who can
            // write the file can change it: the one the archive's id and
            // tenant are taken from is vouched for by its first frame, a
            // segment's few bytes as a rule, the history's or an image's
            // mebibyte at most. The others need only agree with it.
            let vouch = found.is_none();
            let most = if vouch {
                seal::FIRST_MAX
            } else {
                seal::HEAD_MAX
            };
            let mut head = Vec::new();
            match File::open(&path) {
                Ok(f) => f.take(most as u64).read_to_end(&mut head)?,
                // Let go of meanwhile, by `prune` or a round.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            let bound = match vouch {
                true => seal::vouched_in(key, &head)
                    .map_err(|e| corrupt(format!("{}: {e}", path.display())))?,
                false => seal::bound_in(&head),
            };
            let Some(b) = bound else {
                continue;
            };
            let at = match (image_name(&name), segment_name(&name)) {
                (Some((change, time)), _) => Some(place(Some(time), change)),
                (_, Some(first)) => Some(place(None, first)),
                _ => None,
            };
            if let Some(at) = at {
                newer = Some(newer.map_or(at, |n| n.min(at)));
            }
            let two = |what: &str, p: &Path| {
                corrupt(format!(
                    "{} and {}: {what} -- files put among the archive's that are not its own",
                    p.display(),
                    path.display()
                ))
            };
            if b.role == Role::Image {
                match &began {
                    Some((t, p, _)) if *t != b.began => {
                        return Err(two(
                            &format!("images of archives begun at {t} and {}", b.began),
                            p,
                        ))
                    }
                    Some(_) => {}
                    None => began = Some((b.began, path.clone(), vouch)),
                }
            }
            match &found {
                Some((id, p)) if id.archive != b.archive => {
                    return Err(two(
                        &format!(
                            "files of two archives, {} and {}",
                            hex(&id.archive),
                            hex(&b.archive)
                        ),
                        p,
                    ))
                }
                Some((id, p)) if id.tenant != b.tenant => {
                    return Err(two(
                        &format!("{} and {} files", whose(&id.tenant), whose(&b.tenant)),
                        p,
                    ))
                }
                Some(_) => {}
                None => {
                    let id = Identity {
                        archive: b.archive,
                        tenant: b.tenant,
                        began: None,
                        began_from: None,
                        newer: None,
                    };
                    found = Some((id, path.clone()));
                }
            }
        }
        let Some((mut id, path)) = found else {
            return Ok(None);
        };
        if let Some(t) = self.tenant.as_deref().filter(|t| *t != id.tenant) {
            return Err(corrupt(format!(
                "{}: {} file, in the archive of tenant `{t}`",
                path.display(),
                whose(&id.tenant)
            )));
        }
        if let Some((t, from, vouched)) = began {
            id.began = Some(t);
            id.began_from = (!vouched).then_some(from);
        }
        id.newer = newer;
        Ok(Some(id))
    }

    /// `id`'s `began`, vouched for by the first frame of the image it was
    /// read from once ([`seal::vouched_in`]): every image of a line says it
    /// in its head, which anyone who can write the files can change, and
    /// those heads edited with the plain `began` chose another line for a
    /// restore to a moment, or passed the tenant over as not yet archived,
    /// and sealed the archive's next images so. An image let go of
    /// meanwhile -- by `prune` -- is looked for again.
    fn began_of(&self, id: Identity) -> io::Result<Option<u64>> {
        let (Some(began), Some(from), Some(key)) = (id.began, &id.began_from, &self.key) else {
            return Ok(id.began);
        };
        let mut bytes = Vec::new();
        match File::open(from) {
            Ok(f) => f.take(seal::FIRST_MAX as u64).read_to_end(&mut bytes)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                *self.identity.lock().unwrap_or_else(|e| e.into_inner()) = None;
                return match self.learned()? {
                    Some(again) if again.began_from.as_ref() != Some(from) => self.began_of(again),
                    _ => Err(e),
                };
            }
            Err(e) => return Err(e),
        };
        let vouched = seal::vouched_in(key, &bytes)
            .map_err(|e| corrupt(format!("{}: {e}", from.display())))?;
        if vouched.map(|b| (b.role, b.began)) != Some((Role::Image, began)) {
            return Err(corrupt(format!(
                "{}: an image whose head its first frame does not vouch for",
                from.display()
            )));
        }
        if let Some(held) = self
            .identity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            held.began_from = None;
        }
        Ok(Some(began))
    }

    /// What a file of `role` sealed into this archive now is bound to: the
    /// archive's id and tenant -- made as its first sealed file is, the id
    /// from the system's randomness -- and `change` and `time` as its name
    /// says them; an image, when the archive took its first image: what
    /// its images say, or else the plain `began`, its oldest image's time,
    /// or this image's own.
    fn binding(&self, role: Role, change: u64, time: u64) -> io::Result<Binding> {
        let id = match self.learned()? {
            Some(id) => id,
            None => {
                let mut held = self.identity.lock().unwrap_or_else(|e| e.into_inner());
                if held.is_none() {
                    let archive = fennec_http::crypto::system_random(16)
                        .and_then(|b| b.try_into().ok())
                        .ok_or_else(|| {
                            io::Error::other("no randomness from the system for an archive's id")
                        })?;
                    *held = Some(Identity {
                        archive,
                        tenant: self.tenant.clone().unwrap_or_default(),
                        began: None,
                        began_from: None,
                        newer: None,
                    });
                }
                held.clone().expect("made above")
            }
        };
        let began = match role {
            Role::Image => match self.began_of(id.clone())? {
                Some(b) => b,
                None => self.began_unsealed()?.unwrap_or(time),
            },
            _ => 0,
        };
        // Where it stands among the files sealed in this version is noted
        // once it is in its place ([`Self::landed`]), never here. The id
        // made above is kept as it is made, written or not: whatever binds
        // a file beside this -- the round beside the stream -- seals it
        // under the same id, and a file failed here leaves none holding it.
        Ok(Binding {
            role,
            archive: id.archive,
            change,
            time,
            began,
            tenant: id.tenant,
        })
    }

    /// `path`, opened, held to what it is read as: its role, the archive
    /// and tenant the others name ([`Self::learned`]), and the numbers its
    /// name says -- a segment's first change, an image's change and time --
    /// each refused by name where it says another. A file sealed before
    /// this version (`bound` none) says nothing of itself: an image is held
    /// to its place among the files sealed in this one ([`Self::older`]),
    /// and a presence refused, which no archiver sealed before it. A history
    /// has no place, and is read wherever it is: by the archiver going on
    /// and by `verify` alone, never a restore, it says only whether a
    /// primary's hello leads from the archive (`Took::Diverged`).
    fn held(
        &self,
        path: &Path,
        bound: Option<&Binding>,
        role: Role,
        change: u64,
        time: u64,
    ) -> io::Result<()> {
        let Some(b) = bound else {
            return match role {
                Role::Image => self.older(
                    path,
                    place(Some(time), change),
                    &format!("an image of change {change}"),
                ),
                Role::Presence => Err(corrupt(format!(
                    "{}: a presence sealed before version 3, which no archiver wrote: \
                     before it, a presence was plain",
                    path.display()
                ))),
                _ => Ok(()),
            };
        };
        let refused = |what: String| Err(corrupt(format!("{}: {what}", path.display())));
        if b.role != role {
            return refused(format!(
                "sealed as {}, read as {}",
                b.role.name(),
                role.name()
            ));
        }
        let Some(id) = self.learned()? else {
            return refused("sealed for an archive, and gone from it as it was read".into());
        };
        if b.archive != id.archive {
            return refused(format!(
                "a file of archive {}, among archive {}'s",
                hex(&b.archive),
                hex(&id.archive)
            ));
        }
        if b.tenant != id.tenant {
            return refused(format!(
                "{} file, among {}",
                whose(&b.tenant),
                whose(&id.tenant)
            ));
        }
        match role {
            Role::Segment if b.change != change => refused(format!(
                "its writes begin at change {}, where its name says {change}",
                b.change
            )),
            Role::Image if (b.change, b.time) != (change, time) => refused(format!(
                "an image of change {} taken at {}, where its name says change {change} at {time}",
                b.change, b.time
            )),
            Role::Image if id.began.is_some_and(|t| t != b.began) => refused(format!(
                "an image of an archive begun at {}, where the others' began at {}",
                b.began,
                id.began.unwrap_or(0)
            )),
            _ => Ok(()),
        }
    }

    /// A file sealed before this version, what it holds standing at `at`
    /// in the archive's order ([`place`]), read only before the first image
    /// or segment sealed in this one: it names no archive, tenant or change,
    /// so one of another archive or tenant under the key -- an image from
    /// before an upgrade copied in under a later change, or a segment named
    /// before it whose writes run on past it -- read as this archive's after
    /// its upgrade. Refused by name at or past it; before it, such a file
    /// still reads (SECURITY.md).
    ///
    /// That first file is an image, the one an upgraded archiver seals of
    /// the line's end before it writes on ([`Self::seal_before_version`]),
    /// so a restore past the upgrade starts from it or a later one. Where
    /// the first is a segment -- that image gone, which `prune` lets go of
    /// only after every image before it, or a line with no image -- an older
    /// image is refused wherever it stands: one of the change before that
    /// segment stood before it, and was the base its writes were read on.
    /// No archiver puts an older file where either refuses it, so the
    /// refusal names the way out, never a file of the archive's.
    fn older(&self, path: &Path, at: (u64, u64), what: &str) -> io::Result<()> {
        let Some(newer) = self.learned()?.and_then(|id| id.newer) else {
            return Ok(());
        };
        let image = at.1 != u64::MAX;
        let first_a_segment = newer.1 == u64::MAX;
        if at < newer && !(image && first_a_segment) {
            return Ok(());
        }
        let stands = match at < newer {
            true => format!(
                "where the first file this archive holds of version 3 is {}, and an older \
                 image is read only before an image of version 3",
                place_said(newer)
            ),
            false => format!(
                "at or past {}, the first file this archive holds of version 3",
                place_said(newer)
            ),
        };
        Err(corrupt(format!(
            "{}: {what}, sealed before version 3, {stands}: no archiver puts it there, so it is \
             not this archive's. Move it out of the archive's directory, and the archive is read \
             without it",
            path.display(),
        )))
    }

    /// [`Self::older`] of a segment sealed before this version: its last
    /// write's place, its writes counted as a reader counts them, read only
    /// where the archive has files of this version.
    fn older_segment(&self, path: &Path, first: u64, plain: &[u8]) -> io::Result<()> {
        if self.learned()?.and_then(|id| id.newer).is_none() {
            return Ok(());
        }
        // Not a segment: its reader refuses it as one.
        let Ok((list, _)) = entries(plain, Damage::Cut) else {
            return Ok(());
        };
        match list.iter().map(|e| e.3).sum::<u64>() {
            0 => Ok(()),
            n => {
                let last = first.saturating_add(n - 1);
                self.older(
                    path,
                    place(None, last),
                    &format!("a segment holding change {last}"),
                )
            }
        }
    }

    /// Makes every file made, renamed in or removed in the archive's
    /// directory so far durable ([`names_synced`]), and the directory's
    /// own name where this made it ([`Parent::sync`]). Until then a crash
    /// can lose a name or bring one back, in any order on some file
    /// systems, so it runs before a step that stands on the ones before it
    /// rather than after each (docs/design/replication.md, "A node's
    /// archive").
    fn sync_dir(&self) -> io::Result<()> {
        names_synced(&self.dir.join("history"))?;
        let n = self.made.load(Ordering::SeqCst);
        if n != 0 {
            self.parent.sync(&self.dir, n)?;
            self.made.store(0, Ordering::SeqCst);
        }
        Ok(())
    }

    /// A file of the kind this archive is, as it was written: sealed, held
    /// to `role` and the numbers its name says ([`Self::held`]).
    fn read_whole(&self, path: &Path, role: Role, change: u64, time: u64) -> io::Result<Vec<u8>> {
        self.opened(path, fs::read(path)?, role, change, time)
    }

    /// [`Self::read_whole`] of the bytes read off `path`.
    fn opened(
        &self,
        path: &Path,
        bytes: Vec<u8>,
        role: Role,
        change: u64,
        time: u64,
    ) -> io::Result<Vec<u8>> {
        match (seal::is_sealed(&bytes), &self.key) {
            (true, Some(key)) => {
                let (plain, bound) = seal::open_whole(key, &bytes)
                    .map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
                self.held(path, bound.as_ref(), role, change, time)?;
                Ok(plain)
            }
            (false, None) => Ok(bytes),
            (sealed, _) => Err(mixed(path, sealed)),
        }
    }

    /// The segment at `path`, whose name says its writes begin at `first`.
    fn read_segment(&self, path: &Path, first: u64) -> io::Result<Read> {
        let bytes = fs::read(path)?;
        let len = bytes.len();
        // Sealed, cut inside the seal's magic, the file's id or what it is
        // as it was made: no frame, and no write (`entries`), so nothing
        // goes on in it -- `position` removes it, and the id it is given is
        // never sealed under. Past the head, a first frame cut short opens
        // as no frame as well.
        if self.key.is_some() && seal::cut_in_head(&bytes) {
            return Ok(Read {
                plain: Vec::new(),
                sealed: Some((0, None)),
                len,
            });
        }
        match (seal::is_sealed(&bytes), &self.key) {
            (true, Some(key)) => {
                let o = seal::open_appended(key, &bytes)
                    .map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
                // A head no frame opened after vouches for nothing, and holds
                // no write: a segment cut as it was made, read as empty.
                if o.next.index() > 0 {
                    self.held(path, o.binding.as_ref(), Role::Segment, first, 0)?;
                    if o.binding.is_none() {
                        self.older_segment(path, first, &o.plain)?;
                    }
                }
                // Gone on in only in this version: frames of two versions
                // in one file would open as neither, and an older one's
                // frames are bound to nothing the readers hold them to.
                let next = (o.next.version() == 3).then_some(o.next);
                Ok(Read {
                    plain: o.plain,
                    sealed: Some((o.end, next)),
                    len,
                })
            }
            (false, None) => Ok(Read {
                plain: bytes,
                sealed: None,
                len,
            }),
            (sealed, _) => Err(mixed(path, sealed)),
        }
    }

    /// Where a sealed segment's whole frames end once cut to hold `plain`
    /// bytes, and what the frame after is sealed with there: a record longer
    /// than a frame goes in frames of its own, and a crash between them
    /// leaves it cut short after whole frames, which is cut off where it
    /// began, a frame's end. Refused where no frame ends there.
    fn cut_back(&self, path: &Path, plain: usize) -> io::Result<(usize, Option<Frames>)> {
        let Some(key) = &self.key else {
            return Err(corrupt(format!("{}: sealed, and no key", path.display())));
        };
        let o = seal::open_appended_to(key, &fs::read(path)?, plain)
            .map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
        Ok((o.end, (o.next.version() == 3).then_some(o.next)))
    }

    /// `(seq, time)` of each base image, oldest first.
    fn images(&self) -> io::Result<Vec<(u64, u64)>> {
        let mut out = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            if let Some(image) = image_name(&e?.file_name().to_string_lossy()) {
                out.push(image);
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    /// The first change of each segment, oldest first.
    fn segments(&self) -> io::Result<Vec<u64>> {
        let mut out = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            if let Some(first) = segment_name(&e?.file_name().to_string_lossy()) {
                out.push(first);
            }
        }
        out.sort_unstable();
        Ok(out)
    }

    fn image_path(&self, seq: u64, time: u64) -> PathBuf {
        self.dir.join(format!("image-{seq:020}-{time:013}.fennec"))
    }

    fn segment_path(&self, first: u64) -> PathBuf {
        self.dir.join(format!("writes-{first:020}.log"))
    }

    /// Writes `bytes` under `path` whole or not at all: a side file,
    /// fsynced, then renamed over ([`renamed`]), the directory not synced:
    /// what depends on the name syncs it first ([`Self::sync_dir`]): an
    /// fsync more a tenant made a node's first pass 44% longer (`keep_began`).
    /// Sealed, it is bound as a file of `role` with the numbers its name
    /// says ([`Self::binding`]).
    fn put(&self, path: &Path, role: Role, change: u64, time: u64, bytes: &[u8]) -> io::Result<()> {
        // Sealed before the side file is made, as `backup` seals: a seal the
        // system's randomness refused left an empty `.tmp` a try, never
        // removed.
        let sealed;
        let mut began = None;
        let bytes = match &self.key {
            Some(key) => {
                let binding = self.binding(role, change, time)?;
                began = (role == Role::Image).then_some(binding.began);
                sealed = seal::seal_whole(key, &binding, bytes)?;
                &sealed[..]
            }
            None => bytes,
        };
        let tmp = path.with_extension("tmp");
        let mut f = fennec_core::fs::create_like(&tmp, path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        renamed(&f, &tmp, path)?;
        if self.key.is_some() {
            self.landed(role, change, time, began);
        }
        Ok(())
    }

    /// [`Self::put`] of an image `write` writes as it comes -- off a
    /// primary's stream, or from a pin of the archive's end -- sealed a
    /// frame at a time where the archive is sealed ([`seal::Sealing`]): a
    /// frame held at a time, never the image. Its file's head is sealed
    /// before the side file is made, as `put` seals first; refused part
    /// way, the side file goes.
    fn put_with(
        &self,
        path: &Path,
        role: Role,
        change: u64,
        time: u64,
        write: &mut Writes<'_>,
    ) -> io::Result<()> {
        let mut began = None;
        let mut head = Vec::new();
        let frames = match &self.key {
            Some(key) => {
                let binding = self.binding(role, change, time)?;
                began = (role == Role::Image).then_some(binding.began);
                Some(seal::begin(key, &binding, &mut head)?)
            }
            None => None,
        };
        let tmp = path.with_extension("tmp");
        let f = fennec_core::fs::create_like(&tmp, path)?;
        let written = (|| -> io::Result<()> {
            written_into(&head, frames, write, &mut &f)?;
            f.sync_all()
        })();
        if let Err(e) = written {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        renamed(&f, &tmp, path)?;
        if self.key.is_some() {
            self.landed(role, change, time, began);
        }
        Ok(())
    }

    /// A file of `role` sealed in this version, its name's numbers `change`
    /// and `time`, now in its place: every image after says the archive
    /// began when this one says (`began`), and the line's first file of
    /// this version stands at it if none stands before (`Identity::newer`).
    /// Noted only once the file is there, as a scan of the directory would
    /// find it. Noted as the file was bound (1.0's third review of version
    /// 3), the upgrade's image failed to write -- a full disk, on Windows a
    /// scanner holding its side file -- left the line taken for one whose
    /// first file of this version was that image: the archiver, going on
    /// on the same archive, sealed no image and began the line with a
    /// segment, after which every older image was refused and no restore
    /// past the upgrade had a base.
    fn landed(&self, role: Role, change: u64, time: u64, began: Option<u64>) {
        let at = match role {
            Role::Image => Some(place(Some(time), change)),
            Role::Segment => Some(place(None, change)),
            _ => None,
        };
        let mut held = self.identity.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(id) = held.as_mut() {
            if let Some(t) = began {
                id.began.get_or_insert(t);
            }
            if let Some(at) = at {
                id.newer = Some(id.newer.map_or(at, |n| n.min(at)));
            }
        }
    }

    /// When its oldest image was taken, ms since the epoch: nothing before
    /// it can be restored. `None` when it holds none.
    pub fn first_image_time(&self) -> io::Result<Option<u64>> {
        Ok(self.images()?.first().map(|i| i.1))
    }

    /// When the archive took its first image, ms since the epoch: its oldest
    /// image's time, or once `prune` has let that go, what it wrote in
    /// `began` before it did -- so a moment before the oldest image kept is
    /// told from one before the archive began.
    ///
    /// Sealed, the archive's images say it ([`seal::Binding::began`]), and
    /// a plain `began` saying otherwise is refused by name: edited, it
    /// chose which of a tenant's lines a restore to a moment read, or
    /// passed the tenant over as not yet archived.
    pub fn began(&self) -> io::Result<Option<u64>> {
        let path = self.dir.join("began");
        let plain = match fs::read_to_string(&path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let sealed = match self.learned()? {
            Some(id) => self.began_of(id)?,
            None => None,
        };
        if let Some(began) = sealed {
            if let Some(t) = plain.filter(|t| t.trim().parse::<u64>().ok() != Some(began)) {
                return Err(corrupt(format!(
                    "{}: says {:?}, where the archive's sealed images say it began at {began}",
                    path.display(),
                    t.trim()
                )));
            }
            return Ok(Some(began));
        }
        match plain {
            Some(t) => Ok(t.trim().parse().ok()),
            None => self.first_image_time(),
        }
    }

    /// [`Self::began`] as the plain file and the images' names say it: what
    /// the first image sealed in this version is told, in an archive begun
    /// before it.
    fn began_unsealed(&self) -> io::Result<Option<u64>> {
        match fs::read_to_string(self.dir.join("began")) {
            Ok(t) => Ok(t.trim().parse().ok()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => self.first_image_time(),
            Err(e) => Err(e),
        }
    }

    /// What the node said of the tenant whose line this is, oldest first:
    /// gone (`true`) or back, and when, ms since the epoch -- `presence`, a
    /// line each, sealed as the archive's other files are: in a plain
    /// archive an operator may edit it by hand; sealed, only through the
    /// key, and one of another tenant's line is refused.
    pub fn presence(&self) -> io::Result<Vec<(bool, u64)>> {
        let Some((text, _)) = self.presence_text()? else {
            return Ok(Vec::new());
        };
        Ok(String::from_utf8_lossy(&text)
            .lines()
            .filter_map(|l| {
                let (what, at) = l.trim().split_once(' ')?;
                Some((what == "gone", at.parse().ok()?))
            })
            .collect())
    }

    /// `presence` as it is stored, and whether plain where the archive is
    /// sealed: written so by an archiver before this version, which
    /// sealed it nowhere. Taken so only while no file of the line is sealed
    /// in this version -- an archive no archiver of it touched -- which an
    /// archiver's start seals ([`Self::seal_presence`]) before it writes
    /// one: after, a plain one is refused, or editing it by hand would mark
    /// a tenant gone or back unheard.
    fn presence_text(&self) -> io::Result<Option<(Vec<u8>, bool)>> {
        let path = self.dir.join("presence");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if self.key.is_some() && !seal::is_sealed(&bytes) && self.learned()?.is_none() {
            return Ok(Some((bytes, true)));
        }
        Ok(Some((self.read_whole(&path, Role::Presence, 0, 0)?, false)))
    }

    /// A `presence` an archiver before this version left plain in a sealed
    /// archive, sealed: an archiver's start does it to every line it keeps,
    /// before it seals anything else there ([`Self::presence_text`]).
    pub(crate) fn seal_presence(&self) -> io::Result<()> {
        if let Some((text, true)) = self.presence_text()? {
            self.put(&self.dir.join("presence"), Role::Presence, 0, 0, &text)?;
            self.sync_dir()?;
        }
        Ok(())
    }

    /// Notes the node said the tenant was gone, or back, at `at` -- the
    /// node's time, as its writes' are -- durable once it returns: lost in
    /// a crash, a deleted tenant came back at a restore. A `presence` that
    /// does not read is refused, never written over.
    pub(crate) fn note(&self, gone: bool, at: u64) -> io::Result<()> {
        let path = self.dir.join("presence");
        let mut text = self.presence_text()?.map(|t| t.0).unwrap_or_default();
        text.extend_from_slice(format!("{} {at}\n", if gone { "gone" } else { "back" }).as_bytes());
        self.put(&path, Role::Presence, 0, 0, &text)?;
        // The rename durable too. On Windows the renamed file is flushed
        // by `put` as well as the directory here.
        self.sync_dir()
    }

    /// Writes `began` from the oldest image, unless it is there: before
    /// that image goes. Written with the first image instead, it was an
    /// fsync more for each tenant a node's first archive takes up, which
    /// one stream takes in turn: 1 001 tenants' first images took
    /// 21.3-21.4 s against 14.8-15.2 (`make node-archive-bench`, in turns).
    fn keep_began(&self, first: u64) -> io::Result<()> {
        let began = self.dir.join("began");
        if began.exists() {
            return Ok(());
        }
        // Plain, sealed or not: a time, which the images' names say.
        let tmp = began.with_extension("tmp");
        let mut f = fennec_core::fs::create_private(&tmp)?;
        f.write_all(format!("{first}\n").as_bytes())?;
        f.sync_all()?;
        renamed(&f, &tmp, &began)
    }

    /// Adds a base image of the database at change `seq`. Taking one now and
    /// then keeps a restore from replaying every write since the first.
    pub fn add_image(&self, seq: u64, image: &[u8]) -> io::Result<()> {
        let time = now_ms();
        self.put(&self.image_path(seq, time), Role::Image, seq, time, image)
    }

    /// [`Self::add_image`] of an image `write` writes as it comes: a
    /// backup's off its primary's stream ([`backup`]).
    pub fn add_image_with(&self, seq: u64, write: &mut Writes<'_>) -> io::Result<()> {
        let time = now_ms();
        self.put_with(&self.image_path(seq, time), Role::Image, seq, time, write)
    }

    /// The history the archive is on, as its `history` says it, read as the
    /// archive is about to be written to ([`Self::position`],
    /// [`Self::leads`]): `None` where it has none -- an archive of backups
    /// alone, one a crash cut as it began, one not begun.
    ///
    /// Every file of an archive is sealed or none is, so its kind is held to
    /// what is there first, by the head of `history`, or of the newest image
    /// where there is none ([`Self::alike`]): with no look at the images, an
    /// archiver given no key wrote a sealed archive's rows in the clear
    /// beside its backups, and no restore read either after. A node's root
    /// is refused before that ([`Self::no_root`]).
    fn history(&self) -> io::Result<Option<History>> {
        self.no_root()?;
        let path = self.dir.join("history");
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if let Some((path, head)) = self.kind()? {
                    self.alike(&path, &head)?;
                }
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        self.alike(&path, &bytes)?;
        let plain = self.opened(&path, bytes, Role::History, 0, 0)?;
        (History::decode(&plain).map(Some)).map_err(|e| corrupt(format!("{}: {e}", path.display())))
    }

    /// The file that says whether the archive is sealed, and how it begins:
    /// its `history`, or its newest image where it has none. `None` where it
    /// holds neither.
    fn kind(&self) -> io::Result<Option<(PathBuf, Vec<u8>)>> {
        let head = |path: PathBuf| -> io::Result<Option<(PathBuf, Vec<u8>)>> {
            let mut head = Vec::new();
            match File::open(&path) {
                Ok(f) => f.take(seal::HEAD_MAX as u64).read_to_end(&mut head)?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(e),
            };
            Ok(Some((path, head)))
        };
        if let Some(said) = head(self.dir.join("history"))? {
            return Ok(Some(said));
        }
        match self.images()?.last() {
            Some(&(seq, time)) => head(self.image_path(seq, time)),
            None => Ok(None),
        }
    }

    /// The file of the archive that says it is sealed, if it is: what a
    /// node's root given no key is held to ([`NodeArchive::new`]).
    ///
    /// [`NodeArchive::new`]: crate::node_archive::NodeArchive::new
    pub(crate) fn sealed(&self) -> io::Result<Option<PathBuf>> {
        let said = self.kind()?;
        Ok(said.and_then(|(path, head)| seal::is_sealed(&head).then_some(path)))
    }

    /// Whether what the archive holds opens with its key, read as little as
    /// says so, nothing written: `false` where it holds nothing yet, the
    /// refusal of what does not open. What a node's root given a key is held
    /// to, one line of it opening enough.
    pub(crate) fn opens(&self) -> io::Result<bool> {
        if self.history()?.is_some() {
            return Ok(true);
        }
        match self.images()?.last() {
            Some(&(seq, time)) => self.image_history(seq, time).map(|_| true),
            None => Ok(false),
        }
    }

    /// Refuses one database's archive in a node's root, whose tenants'
    /// archives are each in a directory of their own: written into the root
    /// itself, a backup was read by no `--tenants` command, and `verify
    /// --tenants` went on saying every one of them whole. A bucket's prefix
    /// refuses it too (`bucket_line::Line::open_or_make`), and a root begun
    /// in one database's archive is refused the other way round
    /// ([`one_databases_file`]).
    fn no_root(&self) -> io::Result<()> {
        if self.tenant.is_some() {
            return Ok(());
        }
        for mark in [
            crate::node_archive::NODE_FILE,
            crate::node_archive::LOCK_FILE,
        ] {
            if self.dir.join(mark).exists() {
                return Err(corrupt(format!(
                    "{}: a node's root (`{mark}`), its tenants' archives each in a directory of \
                     its own there: one database's archive goes into another directory",
                    self.dir.display()
                )));
            }
        }
        Ok(())
    }

    /// Whether the file at `path`, which begins with `head`, is sealed as
    /// what this archive is about to write would be.
    fn alike(&self, path: &Path, head: &[u8]) -> io::Result<()> {
        match (seal::is_sealed(head), &self.key) {
            (true, None) => Err(mixed(path, true)),
            (false, Some(_)) => Err(corrupt(format!(
                "{}: not sealed, and a key was given: an archive is sealed whole or not at \
                 all, so make a directory of its own (mkdir) for a sealed one",
                self.dir.display()
            ))),
            _ => Ok(()),
        }
    }

    /// Whether the archive goes on from its end to change `seq` of `theirs`,
    /// or already held it there: what a backup's image is held to before it
    /// is added ([`backup_into`]), as a line in a bucket holds it
    /// (`bucket_line::follow::backup_image`), an archive holding nothing
    /// taking any. Added unasked, another database's image was the one the
    /// next restore gave, and one of this database restored to an earlier
    /// moment had the writes the archive held after it laid over it: a
    /// database that never was, `verify` finding nothing wrong. Read alone,
    /// an archiver perhaps running beside it: nothing is cut or removed, as
    /// `position` does.
    fn leads(&self, theirs: &History, seq: u64) -> io::Result<()> {
        let history = self.history()?;
        let Some(&(image, time)) = self.images()?.last() else {
            return Ok(());
        };
        let (end, _, reached) = self.ends()?;
        let at = end.min(seq);
        let ours = history.map_or(0, |h| h.current());
        // Where the last image is the end, no segment reaching it, its own
        // history is asked too: a backup writes no `history`, so one left by
        // an archiver is behind the images added since.
        if theirs.continues(ours, at, seq)
            || !reached && theirs.continues(self.image_history(image, time)?.current(), at, seq)
        {
            return Ok(());
        }
        // `fennec backup` makes a file of a name with nothing at it, where
        // `fennec archive` makes a directory: told of "a directory of its
        // own" alone, a user named one, had a file, and was refused the
        // next night.
        Err(io::Error::other(format!(
            "the primary is at change {seq} on a history that does not lead from this \
             archive's change {end}: it was restored to an earlier moment, or is another \
             database; make a directory of its own (mkdir) and back it up into that"
        )))
    }

    /// The last change the archive holds, the history it is on, the
    /// segment that ends there, opened to go on -- its torn tail, if a crash
    /// left one, cut off -- and the latest time the last segment holding a
    /// write archived one at.
    fn position(&self) -> io::Result<(u64, History, Option<Segment>, u64)> {
        let history = self.history()?.unwrap_or_default();
        let mut at = self.images()?.last().map_or(0, |i| i.0);
        let mut open = None;
        let mut removed = false;
        let mut latest = 0;
        for &first in self.segments()?.iter().rev() {
            let path = self.segment_path(first);
            let read = self.read_segment(&path, first)?;
            // Damage in the segment going on is cut whatever follows it: the
            // writes after it are taken again from the primary.
            let (list, end) = entries(&read.plain, Damage::Cut)?;
            if list.is_empty() {
                // Made, and stopped before its first write was whole: `take`
                // creates the file, writes its magic, then the write. It
                // holds nothing: the archive goes on in the segment before,
                // as it would have without it. Left, the archive went on
                // from its last image, its writes after it taken again into
                // a segment of their own, and a hello's image put the next
                // segment after one cut short, which no `verify` passes.
                fs::remove_file(&path)?;
                removed = true;
                continue;
            }
            let last = first + list.iter().map(|e| e.3).sum::<u64>() - 1;
            // The latest of them, not the last: an archive written before
            // its times ran in order may hold an earlier one after it.
            latest = list.iter().map(|e| e.0).max().unwrap_or(0);
            if last >= at {
                at = last;
                // Plain, a record cut short is cut off; sealed, a frame is,
                // and a frame holds whole records -- but for a record longer
                // than a frame, cut after some of its own, which is cut off
                // where it began.
                let sealed = read.sealed.is_some();
                let (cut, next) = match read.sealed {
                    Some(_) if end < read.plain.len() => self.cut_back(&path, end)?,
                    Some((whole, next)) => (whole, next),
                    None => (end, None),
                };
                if !sealed && cut < read.plain.len() {
                    fennec_http::log!(
                        "{}: cut {} bytes at {cut}, a torn tail; the writes after it are taken \
                         again from the primary",
                        path.display(),
                        read.plain.len() - cut
                    );
                }
                let mut file = OpenOptions::new().write(true).open(&path)?;
                file.set_len(cut as u64)?;
                file.seek(io::SeekFrom::End(0))?;
                if self.key.is_some() && next.is_none() {
                    // Sealed in a version before this one: no write goes on
                    // in it -- its frames are bound to nothing a reader holds
                    // them to -- and the next begins a segment of this
                    // version after it, and after an image of this version
                    // of its end (`seal_before_version`). Its cut durable
                    // first: brought back
                    // by a crash, a tail cut short with a segment after it is
                    // what `verify` refuses.
                    if cut < read.len {
                        file.sync_data()?;
                    }
                    break;
                }
                open = Some(Segment {
                    path,
                    file: Some(file),
                    next: last + 1,
                    len: end,
                    // Claimed only once synced, by the sync after the next
                    // write, which covers them: a crash of the process, not
                    // the machine, leaves its writes in the page cache, which
                    // a power cut after can still lose. No sync of its own:
                    // a node's archiver opens one a tenant.
                    durable: 0,
                    dirty: false,
                    synced: Instant::now(),
                    sealed: next.map(|frames| (frames, Vec::new())),
                });
            }
            break;
        }
        if removed {
            // Durable before the archiver writes on in the segment before:
            // brought back by a crash, the removed one is a segment holding
            // no write with segments after it, which `verify` refuses.
            self.sync_dir()?;
            // Read again where the first file of this version stands: the
            // one removed may have been it -- a line's first segment of this
            // version, its name landed by a crash and its image's not --
            // and kept as it, no image would be sealed before the next, and
            // every older image would be refused (`Self::older`).
            let newer = self.scan()?.and_then(|id| id.newer);
            let mut held = self.identity.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(id) = held.as_mut() {
                id.newer = newer;
            }
        }
        Ok((at, history, open, latest))
    }

    /// Follows `upstream` into the archive until `stop` is set, connecting
    /// again whenever the stream ends. `report` hears each thing worth
    /// telling an operator.
    pub fn follow(
        &self,
        upstream: &Upstream,
        stop: &AtomicBool,
        report: &(dyn Fn(&str) + Sync),
    ) -> io::Result<()> {
        // Marked an archiver's: no promotion takes a write from it, so the
        // primary's hooks never wait for it.
        let upstream = upstream.clone().archiving();
        let open = |a: Asking| upstream.open(a.since, a.history, a.image);
        self.follow_on(&open, None, stop, report)
    }

    /// [`Self::follow`] of the streams `open` opens: a primary's, or a
    /// server's own over a loopback pair (`fennec-server --archive-to`,
    /// [`fennec_http::replication::serve_self`]), whose images `own` takes beside
    /// the stream, each on a stream of its own that brings the image alone
    /// ([`Asking::alone`]): an image of the database's size never holds the
    /// writes up, and the writes' stream is never made again for one.
    pub fn follow_on(
        &self,
        open: &(dyn Fn(Asking) -> io::Result<Receiver> + Sync),
        own: Option<&Own>,
        stop: &AtomicBool,
        report: &(dyn Fn(&str) + Sync),
    ) -> io::Result<()> {
        // Set as the writes' loop ends, however it ends.
        let ended = AtomicBool::new(false);
        std::thread::scope(|s| {
            if let Some(own) = own {
                s.spawn(|| self.images_beside(open, own, stop, &ended, report));
            }
            let session = || self.session(open, own, stop, report);
            let followed = Self::follow_loop(stop, report, session);
            ended.store(true, Ordering::SeqCst);
            followed
        })
    }

    /// The writes' streams, one `session` after another until `stop` is
    /// set.
    fn follow_loop(
        stop: &AtomicBool,
        report: &(dyn Fn(&str) + Sync),
        mut session: impl FnMut() -> io::Result<()>,
    ) -> io::Result<()> {
        let mut pause = Duration::from_millis(100);
        while !stop.load(Ordering::SeqCst) {
            match session() {
                Ok(()) => pause = Duration::from_millis(100),
                // Never tried again, at a stop or not: an archive it cannot
                // go on with, and a sync that failed ([`Unsynced`]).
                Err(e) if e.kind() == io::ErrorKind::InvalidData || is_unsynced(&e) => {
                    return Err(e)
                }
                // The stop's own cut of the stream (a server's shutdown):
                // nothing to say, and nothing to connect again to.
                Err(_) if stop.load(Ordering::SeqCst) => break,
                Err(e) => {
                    report(&format!("{e}; connecting again"));
                    pause = (pause * 2).min(Duration::from_secs(5));
                }
            }
            let until = Instant::now() + pause;
            while Instant::now() < until && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(())
    }

    fn session(
        &self,
        open: &(dyn Fn(Asking) -> io::Result<Receiver> + Sync),
        own: Option<&Own>,
        stop: &AtomicBool,
        report: &(dyn Fn(&str) + Sync),
    ) -> io::Result<()> {
        let mut w = self.writer()?;
        let (at, history) = w.place();
        // A restore starts from an image, so an archive without one asks for
        // one, even where the primary could have sent every write instead.
        let mut rx = open(Asking {
            since: at,
            history,
            image: w.wants_image(),
            alone: false,
        })?;
        let Message::Hello {
            image,
            seq,
            lineage,
            ..
        } = rx.receive()?
        else {
            return Err(io::Error::other("the primary did not say hello"));
        };
        let len = match image {
            true => match rx.receive()? {
                Message::Image(len) => Some(len),
                _ => return Err(io::Error::other("the primary promised an image")),
            },
            false => None,
        };
        // Taken as it comes, into the archive's file, checked as it streams
        // ([`fennec_http::replication::take_image`]): read whole, it was the
        // database in the archiver's memory.
        let mut take = |out: &mut dyn Write| rx.take_image(len.unwrap_or(0), out);
        let incoming = len.map(|_| &mut take as Incoming<'_>);
        if self.hello_with(&mut w, incoming, seq, lineage)? == Took::Diverged {
            return Err(Took::refused(seq, at, ("this archive", "into a directory")));
        }
        if let Some(len) = len {
            report(&format!(
                "image at change {seq} ({:.1} MB)",
                len as f64 / 1e6
            ));
        }
        // A line sealed before this version goes on from an image of its
        // end sealed in this one, made here rather than at the first write:
        // an end that does not restore stops the archiver by name, where
        // `take` refusing it had the stream made again, and the end
        // assembled again, every few seconds. A node's archiver makes each
        // tenant's beside its stream as it starts (`Self::seal_end`), or at
        // a tenant's first write that comes before it.
        self.seal_before_version(w.at, w.latest, w.images)?;
        if let Some(own) = own {
            self.stands(own, &w)?;
        }
        // What it took synced however the stream ends -- a stop, a cut, a
        // record refused -- not left to the next session's first sync: a
        // server's shutdown cuts its own stream once the archive holds what
        // it synced last, and exits.
        let took = self.take_all(&mut w, &mut rx, own, stop, report);
        ended(took, w.sync())
    }

    /// The stream's writes into the archive until `stop` is set or the
    /// stream ends.
    fn take_all(
        &self,
        w: &mut Writer,
        rx: &mut Receiver,
        own: Option<&Own>,
        stop: &AtomicBool,
        report: &(dyn Fn(&str) + Sync),
    ) -> io::Result<()> {
        let mut told = Instant::now();
        loop {
            if stop.load(Ordering::SeqCst) {
                return Ok(());
            }
            match rx.receive()? {
                // A record that fails its sum made again: the next stream
                // sends it again, where the primary's file holds it whole.
                Message::Writes {
                    first,
                    times,
                    records,
                } => {
                    match self.take(w, first, &times, &records) {
                        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                            return Err(io::Error::other(e.to_string()))
                        }
                        r => r?,
                    }
                    if let Some(own) = own {
                        own.took(w, records.len());
                    }
                }
                Message::Alive { .. } => w.sync().map_err(unsynced)?,
                Message::End(why) => return Err(io::Error::other(why)),
                _ => return Err(io::Error::other("the primary sent a message it should not")),
            }
            // A server's own archive says nothing of each ten seconds' writes:
            // a line of its log for as long as writes come.
            if own.is_none() && told.elapsed() >= Duration::from_secs(10) {
                let n = w.taken();
                if n > 0 {
                    report(&format!("{n} writes archived, at change {}", w.at));
                }
                told = Instant::now();
            }
        }
    }

    /// Where a session of [`Own`]'s stream starts: the archive's place, its
    /// history and latest time, its last image and the bytes of the segments
    /// begun after it, which the images beside the stream go by.
    fn stands(&self, own: &Own, w: &Writer) -> io::Result<()> {
        let image = match self.images()?.last() {
            Some(&(seq, time)) => {
                let size = |path: PathBuf| fs::metadata(path).map_or(0, |m| m.len());
                let after: u64 = (self.segments()?.into_iter())
                    .filter(|&first| first > seq)
                    .map(|first| size(self.segment_path(first)))
                    .sum();
                own.since_image.store(after, Ordering::SeqCst);
                Some((seq, time, size(self.image_path(seq, time))))
            }
            None => None,
        };
        *own.image.lock().unwrap_or_else(|e| e.into_inner()) = image;
        own.history.store(w.history.current(), Ordering::SeqCst);
        own.latest.store(w.latest, Ordering::SeqCst);
        own.at.store(w.at, Ordering::SeqCst);
        Ok(())
    }

    /// [`Own`]'s images, beside the writes' stream until it has `ended`:
    /// each taken once due ([`Own::due`]), then what `keep` no longer needs
    /// let go of, as it is every [`PRUNE_EVERY`] besides. One that fails is
    /// tried again [`IMAGE_RETRY`] on.
    fn images_beside(
        &self,
        open: &(dyn Fn(Asking) -> io::Result<Receiver> + Sync),
        own: &Own,
        stop: &AtomicBool,
        ended: &AtomicBool,
        report: &(dyn Fn(&str) + Sync),
    ) {
        let mut pruned = Instant::now();
        let mut next = Instant::now();
        let going = || !stop.load(Ordering::SeqCst) && !ended.load(Ordering::SeqCst);
        while going() {
            std::thread::sleep(IMAGE_LOOK);
            let mut prune = pruned.elapsed() >= PRUNE_EVERY;
            match own.due().filter(|_| Instant::now() >= next) {
                None => {}
                Some(why) => match self.image_beside(open, own) {
                    Ok(Some((seq, len))) => {
                        report(&format!(
                            "image at change {seq} ({:.1} MB), taken beside the stream: {why}",
                            len as f64 / 1e6
                        ));
                        prune = true;
                    }
                    Ok(None) => {}
                    // A stop cuts the image's stream: nothing to say.
                    Err(_) if !going() => return,
                    Err(e) => {
                        report(&format!(
                            "no image taken: {e}; trying again in {} s",
                            IMAGE_RETRY.as_secs()
                        ));
                        next = Instant::now() + IMAGE_RETRY;
                    }
                },
            }
            let Some(keep) = own.keep.filter(|_| prune) else {
                continue;
            };
            pruned = Instant::now();
            match self.prune(keep.as_millis() as u64, now_ms()) {
                Ok((0, 0)) => {}
                Ok((i, s)) => report(&format!("let go of {i} images and {s} segments")),
                Err(e) => report(&format!("nothing let go: {e}")),
            }
        }
    }

    /// One of [`Own`]'s images, on a stream asked for it alone, into the
    /// archive as it comes and checked as it streams, as a hello's is; the
    /// segment the writes' stream is in then ends at its next write, as
    /// after an image `consolidate` takes, so that `prune` lets go of the
    /// writes before it whole. The change it is of and its bytes, or `None`
    /// where it is passed over: on another history than the writes' stream
    /// -- a promotion between the two, which that stream takes up as it says
    /// hello again -- or of no change past the last image.
    fn image_beside(
        &self,
        open: &(dyn Fn(Asking) -> io::Result<Receiver> + Sync),
        own: &Own,
    ) -> io::Result<Option<(u64, u64)>> {
        let mut rx = open(Asking {
            since: 0,
            history: 0,
            image: true,
            alone: true,
        })?;
        let Message::Hello {
            image: true,
            seq,
            lineage,
            ..
        } = rx.receive()?
        else {
            return Err(io::Error::other("the server sent no image"));
        };
        let Message::Image(len) = rx.receive()? else {
            return Err(io::Error::other("the server promised an image"));
        };
        let last = own
            .image
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(0, |i| i.0);
        let theirs = History {
            lineage,
            following: true,
        };
        if theirs.current() != own.history.load(Ordering::SeqCst) || seq <= last {
            return Ok(None);
        }
        let time = self.image_time(own.latest.load(Ordering::SeqCst));
        let path = self.image_path(seq, time);
        self.put_with(&path, Role::Image, seq, time, &mut |out| {
            rx.take_image(len, out)
        })?;
        self.roll.store(true, Ordering::SeqCst);
        own.since_image.store(0, Ordering::SeqCst);
        *own.image.lock().unwrap_or_else(|e| e.into_inner()) = Some((seq, time, len));
        Ok(Some((seq, len)))
    }

    /// The time an image taken off a stream now is named by: the clock, but
    /// never before `latest`, the latest write the archive holds -- a clock
    /// behind the one that timed the writes dated the image before writes it
    /// follows, and `prune`, reading image times as in order, took it for
    /// the base of a window those writes are in, letting go of the image a
    /// restore inside it starts from -- and after the last one named here
    /// ([`Archive::timed`]).
    fn image_time(&self, latest: u64) -> u64 {
        let want = now_ms().max(latest);
        let mut last = self.timed.load(Ordering::SeqCst);
        loop {
            let time = want.max(last.saturating_add(1));
            match (self.timed).compare_exchange(last, time, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return time,
                Err(now) => last = now,
            }
        }
    }

    /// Where the archive stands, opened to be written on from a stream: its
    /// last segment's torn tail, if a crash left one, cut off, and what
    /// consolidating rounds left removed ([`Self::sweep`]) -- an archiver
    /// started again, or one no write comes to, kept a database-sized
    /// file for every sync of the archive to copy until its next round.
    /// Not while a round runs beside it: that round's own file is there,
    /// and the round sweeps as it begins.
    pub(crate) fn writer(&self) -> io::Result<Writer> {
        if let Ok(mut said) = self.scratch.try_lock() {
            self.sweep(&mut said);
        }
        let (at, history, segment, latest) = self.position()?;
        Ok(Writer {
            at,
            history,
            images: !self.images()?.is_empty(),
            segment,
            taken: 0,
            checked: false,
            latest,
        })
    }

    /// A stream's hello: the image it sends, which the archive takes and
    /// goes on from, or the place it goes on from without one, and the
    /// history its writes are on. An image on a history that does not lead
    /// from the archive's place, and at or before it, is not taken
    /// ([`Took::Diverged`]). The tests' way in, an image in memory; a
    /// stream's is taken as it comes ([`Self::hello_with`]).
    #[cfg(test)]
    pub(crate) fn hello(
        &self,
        w: &mut Writer,
        image: Option<&[u8]>,
        seq: u64,
        lineage: Vec<(u64, u64)>,
    ) -> io::Result<Took> {
        let mut put = |out: &mut dyn Write| out.write_all(image.unwrap_or_default());
        let incoming = image.map(|_| &mut put as Incoming<'_>);
        self.hello_with(w, incoming, seq, lineage)
    }

    /// [`Self::hello`] of an image taken as it comes ([`Incoming`]): into
    /// its file as its bytes arrive, never held whole. Not taken -- an
    /// image on another history ([`Took::Diverged`]) -- none of it is
    /// read, and the stream goes no further.
    pub(crate) fn hello_with(
        &self,
        w: &mut Writer,
        image: Option<&mut Writes<'_>>,
        seq: u64,
        lineage: Vec<(u64, u64)>,
    ) -> io::Result<Took> {
        let theirs = History {
            lineage,
            following: true,
        };
        let place = (w.at, &w.history, w.images);
        let mut ends_on_image = || self.ends_on_image(w);
        let took = Took::judge(place, &theirs, seq, image.is_some(), &mut ends_on_image)?;
        if took == Took::Diverged {
            return Ok(Took::Diverged);
        }
        let had = w.images;
        let taken = image.is_some();
        // Judged above: a hello with no image is at the place.
        if let Some(image) = image {
            // Timed by the archiver's clock, but never before the latest
            // write the archive holds ([`Self::take`]): a clock behind the
            // one that timed the writes dated the image before writes it
            // follows, and `prune`, reading image times as in order, took
            // it for the base of a window those writes are in, letting go
            // of the image a restore inside it starts from.
            let time = self.image_time(w.latest);
            let path = self.image_path(seq, time);
            self.put_with(&path, Role::Image, seq, time, image)?;
            if let Some(s) = &mut w.segment {
                s.sync().map_err(unsynced)?;
            }
            w.segment = None;
            w.at = seq;
            w.images = true;
        }
        // Written, and fsynced, only when it moved: an archiver of a node
        // says hello to every tenant each time it connects, and a thousand
        // fsyncs of the same bytes were seconds of `F_FULLFSYNC` on macOS.
        if w.history != theirs {
            // An image taken where the archive held one: durable before the
            // history naming its lineage. Landed alone, that history said
            // the writes the archive holds past its fork were the new
            // lineage's, and the primary sent the writes after them from
            // there, two histories mixed with nothing to tell. A first
            // image needs nothing, so a node's first pass pays no sync a
            // tenant: without its history a new archive asks for an image
            // again, and an image without one is read for it
            // (`ends_on_image`).
            if taken && had {
                self.sync_dir()?;
            }
            self.put(
                &self.dir.join("history"),
                Role::History,
                0,
                0,
                &theirs.encode(),
            )?;
            // With no image, the writes after it go on in the open segment:
            // the history durable before any of them, or a crash left a new
            // lineage's writes under the old one's, which the primary's
            // next hello took for another database's. With one, the next
            // segment's sync (`take`) covers it.
            if !taken {
                self.sync_dir()?;
            }
            w.history = theirs;
        }
        Ok(Took::Went)
    }

    /// The history of the image the archive ends at, where no segment
    /// reaches that end: a crash landed a hello's image and not the
    /// `history` written after it, which a new archive lacks or an old one
    /// has a lineage behind, and an archive of backups alone has none.
    /// Without this, the primary sending that image again, nothing written
    /// since, was refused as another database. Read only where the
    /// `history` file would refuse the primary, or says nothing
    /// ([`Took::judge`]), so a hello pays nothing for it; an image
    /// `consolidate` took is not asked, since a segment reaches it and its
    /// history is its base image's.
    ///
    /// It also takes a sibling fork: the history file moved by `lineage`
    /// (a promotion here) with nothing written after it, and a hello from
    /// another promotion of the image's lineage at or past `w.at`. Safe, as
    /// the image at `w.at` with no segment after it is all the archive
    /// holds: every change in it is the image's lineage's, which `theirs`
    /// holds too, and the moved file is the one trace of the other fork, no
    /// write of which is here to be mixed with `theirs`. It is the archive a
    /// crash before `lineage`'s sync leaves, which the `history` file takes
    /// anyway; the other fork saying hello later is refused, as any is.
    fn ends_on_image(&self, w: &Writer) -> io::Result<Option<History>> {
        if w.segment.is_some() {
            return Ok(None);
        }
        let Some(&(_, time)) = self.images()?.iter().rev().find(|i| i.0 == w.at) else {
            return Ok(None);
        };
        self.image_history(w.at, time).map(Some)
    }

    /// The history the image of change `seq` taken at `time` holds, read off
    /// its front alone (`engine::image_front`): read whole for it, a sealed
    /// one was the database in memory twice over. Held to its change as
    /// `verify` holds it: a history read from an image of another change
    /// says nothing of `seq`.
    fn image_history(&self, seq: u64, time: u64) -> io::Result<History> {
        let path = self.image_path(seq, time);
        let damaged = |e: &dyn std::fmt::Display| corrupt(format!("{}: {e}", path.display()));
        let mut front = Vec::new();
        (File::open(&path)?.take(seal::FIRST_MAX as u64)).read_to_end(&mut front)?;
        let front = match (seal::is_sealed(&front), &self.key) {
            (true, Some(key)) => {
                let (plain, bound) = seal::open_front(key, &front).map_err(|e| damaged(&e))?;
                self.held(&path, bound.as_ref(), Role::Image, seq, time)?;
                plain
            }
            (false, None) => front,
            (sealed, _) => return Err(mixed(&path, sealed)),
        };
        let (at, history) = fennec_core::engine::image_front(&front).map_err(|e| damaged(&e))?;
        match at == seq {
            true => Ok(history),
            false => Err(damaged(&format!("the image is at change {at}, not {seq}"))),
        }
    }

    /// The image of change `seq` taken at `time`, opened, and refused where
    /// it holds another change than its name says: what it would vouch for,
    /// a restore's start or the history a hello is held to, it does not.
    fn open_image(&self, seq: u64, time: u64) -> io::Result<fennec_core::engine::Database> {
        let path = self.image_path(seq, time);
        let opened = match &self.key {
            None => fennec_core::fs::open_read_only(&path),
            Some(_) => {
                let mut db = fennec_core::engine::Database::new();
                db.load(&self.read_whole(&path, Role::Image, seq, time)?)
                    .map(|_| db)
            }
        };
        let db = opened.map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
        if db.change_seq() != seq {
            return Err(corrupt(format!(
                "{}: the image is at change {}, not {seq}",
                path.display(),
                db.change_seq()
            )));
        }
        Ok(db)
    }

    /// The history the writes are on moved -- a promotion -- before the
    /// writes after it.
    pub(crate) fn lineage(&self, w: &mut Writer, lineage: Vec<(u64, u64)>) -> io::Result<()> {
        let h = History {
            lineage,
            following: true,
        };
        self.put(&self.dir.join("history"), Role::History, 0, 0, &h.encode())?;
        // Durable before the writes after it, which go on in the open
        // segment, as a hello's with no image (a promotion is rare).
        self.sync_dir()?;
        w.history = h;
        Ok(())
    }

    /// Writes a stream sent, numbered on from `first`, each record with the
    /// time it was appended.
    pub(crate) fn take(
        &self,
        w: &mut Writer,
        first: u64,
        times: &[u64],
        records: &[u8],
    ) -> io::Result<()> {
        self.take_by(w, first, times, records, seal::FRAME)
    }

    /// [`Self::take`], a sealed segment's frames `frame` bytes at most: a
    /// test drives a frame's edge with a small one.
    fn take_by(
        &self,
        w: &mut Writer,
        first: u64,
        times: &[u64],
        records: &[u8],
        frame: usize,
    ) -> io::Result<()> {
        if first != w.at + 1 {
            return Err(io::Error::other(format!(
                "the primary sent write {first}, the archive is at {}",
                w.at
            )));
        }
        let mut pos = 0;
        let mut entry = Vec::new();
        for &time in times {
            // Never before the write before it. The times are the clock of
            // whatever appended each write: a copy's writes carry its
            // primary's, and once it is promoted its own, which may be
            // behind them, as a clock set back is. A restore to a moment
            // stops at the first write timed after it either way, but
            // `prune` and a restore to a moment before every write kept
            // read the images' times -- each its last write's -- as in
            // order, and with a write timed back an image let go of was
            // one a restore inside `--keep` started from.
            let time = time.max(w.latest);
            let len = record_len(&records[pos..])
                .ok_or_else(|| io::Error::other("a write record cut short"))?;
            let record = &records[pos..pos + len];
            // Numbered by its first write here, as a segment's name is: a
            // block's writes are one record.
            let n = writes(record);
            let seq = w.at + 1;
            let rolled = self.roll.swap(false, Ordering::SeqCst);
            let s = match &mut w.segment {
                Some(s) if s.next == seq && s.len < SEGMENT && !rolled => s,
                _ => {
                    if let Some(s) = &mut w.segment {
                        s.park().map_err(unsynced)?;
                    }
                    // A line's first segment of this version follows an
                    // image of this version of the change before it.
                    self.seal_before_version(w.at, w.latest, w.images)?;
                    let path = self.segment_path(seq);
                    // Sealed, the log's magic is a frame of its own after
                    // the seal's head -- which binds the segment to its
                    // first change, its archive and its tenant -- so a
                    // segment the archiver made and died in reads as an
                    // empty one; sealed before the file is made, so a
                    // refused seal leaves none.
                    let head = match &self.key {
                        Some(key) => {
                            let mut head = Vec::new();
                            let binding = self.binding(Role::Segment, seq, 0)?;
                            let mut frames = seal::begin(key, &binding, &mut head)?;
                            frames.seal(false, LOG_MAGIC, &mut head)?;
                            Some((head, frames))
                        }
                        None => None,
                    };
                    let mut file = fennec_core::fs::create_private(&path)?;
                    file.write_all(head.as_ref().map_or(&LOG_MAGIC[..], |h| &h.0))?;
                    if head.is_some() {
                        self.landed(Role::Segment, seq, 0, None);
                    }
                    let sealed = head.map(|(_, frames)| (frames, Vec::new()));
                    // The directory synced before the segment's first write:
                    // its name then lasts as long as its writes do, where an
                    // fsync of the file alone left a segment written for an
                    // hour to a crash on some file systems, and so do the
                    // names made before it -- the image a hello brought and
                    // the history after it, the segment before. Landed
                    // without them, it began after a gap no image ends, which
                    // no restore passes. A crash before the sync leaves at
                    // most this segment holding no write, which `position`
                    // removes. One sync a segment: one each 64 MB, or each
                    // image taken.
                    self.sync_dir()?;
                    w.segment.insert(Segment {
                        path,
                        file: Some(file),
                        next: seq,
                        len: LOG_MAGIC.len(),
                        durable: 0,
                        dirty: true,
                        synced: Instant::now(),
                        sealed,
                    })
                }
            };
            // The record as the segment's own: held to its checksum, and
            // claiming how far the segment was synced, never how far the
            // primary's file was -- a reader judges a power cut's hole in
            // what the archiver had not synced by it -- and one from a
            // primary before checksums framed as this version frames one:
            // a segment, and an image consolidated from it, then holds no
            // record without a sum after one with, which a database's open
            // reads as damage (docs/design/storage.md#file-format).
            entry.clear();
            entry.extend_from_slice(&time.to_le_bytes());
            fennec_core::engine::claimed_into(
                &mut entry,
                record,
                (s.len + 8) as u64,
                s.durable as u64,
                &mut w.checked,
            )
            // Damage, the record's alone: a node's archiver passes over its
            // tenant and goes on with the others (`NodeArchive::follow`),
            // where ending the stream had the same record sent again, and
            // archived no tenant of the node.
            .map_err(|e| corrupt(format!("the primary's write {seq}: {e}")))?;
            s.write_by(&entry, frame)?;
            s.next += n;
            pos += len;
            w.at = seq + n - 1;
            w.taken += n;
            w.latest = time;
        }
        self.fresh.store(true, Ordering::SeqCst);
        if let Some(s) = &mut w.segment {
            // The batch's writes a frame, whole records in it.
            s.flush_by(frame)?;
            if s.synced.elapsed() >= SYNC_EVERY {
                s.sync().map_err(unsynced)?;
            }
        }
        Ok(())
    }

    /// Writes the database as it stood at `to` into `out`, a new file.
    pub fn restore(&self, out: &Path, to: Target) -> io::Result<Restored> {
        self.restore_planned(out, self.plan(to)?)
    }

    /// [`Self::restore`]'s second half: the database [`Self::plan`] worked
    /// out written into `out`.
    pub fn restore_planned(&self, out: &Path, plan: Plan) -> io::Result<Restored> {
        self.restore_begun(out, plan, false)?.finish()
    }

    /// [`Self::restore_planned`] as far as its file is written, at
    /// `<out>.restoring`, held open to go on ([`Self::restore_on`]) before
    /// it is finished ([`Restoring::finish`]): a server taking a line in a
    /// bucket from a live holder restores the line as it stands, then asks
    /// the holder to hand over and applies only the segments put since
    /// (docs/design/replication.md#an-archive-in-a-bucket). With `let_go`,
    /// each file of the archive is removed once its bytes are in: fetched
    /// into a scratch directory on a disk that is memory, the restore holds
    /// the image twice at most.
    pub fn restore_begun(&self, out: &Path, plan: Plan, let_go: bool) -> io::Result<Restoring> {
        // Through a link, the file it leads to (`fennec_core::fs::resolved`),
        // as an open writes it: renamed over, the link would be another file.
        let given = out.to_path_buf();
        let out = fennec_core::fs::resolved(out);
        // Written at `<file>.restoring`, then renamed to `<file>.saving`
        // once it is done and from there over the file.
        // The file reads whole long before it is done -- the archive's
        // image, its head's length in it, then a record a write -- so the
        // open of a name gone never takes `.restoring` in: it refuses it,
        // where it made an empty database beside it. Written at `.saving`
        // itself, a restore killed at 1.5 MB, or one failed as it found a
        // change missing, was taken in by the next open as the database,
        // "finished", 89 704 rows of 300 000 (#782's review). A cut in the
        // rename over the file that leaves the name gone -- NTFS's two steps
        // over a file another handle holds, a classic rename on FAT32 or a
        // share -- leaves `.saving` whole and done, which the open finishes
        // as a swap's image; at `<stem>.restoring`, which no open looked at,
        // the next open made an empty database beside it.
        sides_free(&out, &[SAVING])?;
        let tmp = side_of(&out, RESTORING)?;
        let (r, file) = self.assemble_into(&tmp, plan, let_go)?;
        Ok(Restoring {
            given,
            out,
            tmp,
            file,
            r,
        })
    }

    /// More of this archive's writes applied to a restore begun -- the
    /// segments after the change it stands at, up to `stop` or, without
    /// one, as far as they run unbroken -- each removed once applied with
    /// `let_go`. A change missing before `stop` -- a segment beginning
    /// past the change wanted, at the first or after others applied -- is
    /// a gap, refused by the change, as a damaged segment is. What was
    /// applied stays applied, refused or not: [`Restoring::at`] is where
    /// the file stands after the call, whole to it, and the next call goes
    /// on from there.
    pub fn restore_on(
        &self,
        restoring: &mut Restoring,
        stop: Option<u64>,
        let_go: bool,
    ) -> io::Result<()> {
        let mut want = restoring.r.seq + 1;
        let bounded = stop.is_some();
        let stop = stop.unwrap_or(u64::MAX);
        let segments = self.segments()?;
        if let Some(&first) = segments.first() {
            if first > want && want <= stop {
                return Err(lacks(want, restoring.r.image, first.saturating_sub(1)));
            }
        }
        let applied = self.apply(&mut restoring.file, &segments, &mut want, stop, let_go);
        // Noted before a refusal is answered: a segment refused after
        // others were applied, and their files let go of, left the file
        // holding writes past the change it said, which the next call
        // appended again after (#848's review).
        restoring.r.seq = want - 1;
        applied?;
        restoring.file.sync_all()?;
        // `apply` stops at a gap as at the stop: a stop short of it is the
        // gap, as `assemble_into` holds the first restore to its own.
        if bounded && want <= stop {
            return Err(lacks(want, restoring.r.image, stop));
        }
        Ok(())
    }
}

/// A restore whose file is written and not yet in its place
/// ([`Archive::restore_begun`]): gone on with by [`Archive::restore_on`],
/// put in place by [`Self::finish`]. Dropped unfinished, its file stays at
/// `<out>.restoring`, which no open takes in.
pub struct Restoring {
    given: PathBuf,
    out: PathBuf,
    tmp: PathBuf,
    file: File,
    r: Restored,
}

impl Restoring {
    /// The change its file stands at.
    pub fn at(&self) -> u64 {
        self.r.seq
    }

    /// [`Archive::restore_planned`]'s second half: the file opened to check
    /// it whole, forked, checkpointed and renamed over `out`.
    pub fn finish(self) -> io::Result<Restored> {
        let Restoring {
            given,
            out,
            tmp,
            file: written,
            r,
        } = self;
        let (given, out) = (given.as_path(), out.as_path());
        // The mode of the file it replaces, set on the handle that wrote it
        // (`fennec_core::fs::mode_like`), never by a name a link could
        // move: the checkpoint below renames its image over with this
        // file's mode, as every rewrite keeps a database's.
        fennec_core::fs::mode_like(&written, out)?;
        // Opened to check it whole, and forked: from here its writes are no
        // longer the primary's. The checkpoint lands the graph the open just
        // built in the file, as a clean shutdown would, so the database's
        // first real open does not build it a second time. Opened by its
        // name, as a database is (`fs::open`, through a link): held to the
        // handle that wrote it first, a link or another file put there
        // since the copy is refused, but one put there between the two is
        // opened, forked and renamed over `out` -- by a writer of the
        // directory, whom the database's files are trusted to (SECURITY.md:
        // that writer may remove or replace the database itself). Closing
        // it would take an open of a database over a handle, which
        // fennec-core has not, and the rename below held to the file the
        // checkpoint renamed in (`swap_in`), which it does not hand back.
        #[cfg(unix)]
        fennec_core::fs::still_named(&written, &tmp)?;
        drop(written);
        let mut db = fennec_core::fs::open(&tmp).map_err(|e| corrupt(e.to_string()))?;
        if db.change_seq() != r.seq {
            return Err(corrupt(format!(
                "the restored file is at change {}, not {}",
                db.change_seq(),
                r.seq
            )));
        }
        db.fork(fennec_http::replication::fork_id(db.history(), fresh_id()))
            .and_then(|_| db.checkpoint())
            .map_err(|e| io::Error::other(e.to_string()))?;
        drop(db);
        // Asked again, as a restore takes a while and the rename below goes
        // over what is there: a database made at `.saving` meanwhile went
        // with it. Before anything of the file at `out` is let go of.
        sides_free(out, &[SAVING])?;
        // A log left beside `out` by a database there before would be
        // another file's (`fennec_core::fs`): gone before the rename. So is
        // a node's identity of a tenant file there (`fennec_http::instance`).
        fennec_core::fs::forget_sync_log(out)?;
        fennec_http::instance::put_away_beside(given)?;
        fennec_http::tenant_hooks::put_away_beside(given)?;
        // Done -- written, forked, checkpointed, synced -- and only now at
        // `<file>.saving`, the name the open of a name gone takes an image in
        // from: a cut in the rename over `out` that leaves the name gone
        // leaves the restore done beside it, finished by the next open. A
        // `.saving` there -- a stale one beside a file there, or what
        // `--force` replaces -- is renamed over; one a refusal kept beside a
        // name gone refused the restore before it began, unless `--force`
        // said replace. A rename to a name beside the same file, durable by
        // the directory's sync after the rename over `out`: lost to a cut
        // before it, the restore is `.restoring`, never answered.
        let saving = fennec_core::fs::beside(out, SAVING);
        #[cfg(test)]
        cut_at("before it was done")?;
        fennec_core::fs::rename_over(&tmp, &saving)?;
        // A file replaced (`--force`) let go of in steps
        // (`fennec_core::fs::rename_over`), as a compact's is.
        #[cfg(test)]
        cut_at("before the rename")?;
        fennec_core::fs::rename_over(&saving, out)?;
        // Durable once it returns: lost to a crash, the file a server is
        // started on next was whatever was there before.
        sync_dir_of(out)?;
        fennec_http::instance::replaced_beside(given);
        Ok(r)
    }
}

impl Archive {
    /// The last change the segments hold and when it was appended: the
    /// last segment's last whole record, or the one's before it where the
    /// last holds none -- caught as it was made, the end is in the segment
    /// before, and read from the last alone `consolidate` let a round go by.
    fn last_write(&self) -> io::Result<Option<(u64, u64)>> {
        for &first in self.segments()?.iter().rev() {
            let bytes = self.read_segment(&self.segment_path(first), first)?.plain;
            let (list, _) = entries(&bytes, Damage::Judge)?;
            let writes: u64 = list.iter().map(|e| e.3).sum();
            if let Some(e) = list.last() {
                return Ok(Some((first + writes - 1, e.0)));
            }
        }
        Ok(None)
    }

    /// Takes an image of the database as the archive's end holds it -- its
    /// last image and the writes after it, opened -- and adds it, named by
    /// when its last write was appended: the database stood so from then
    /// on. Nothing is asked of the primary. `None` when no write came after
    /// the last image.
    ///
    /// Without it an archive kept its first image for good: a restore
    /// replayed every write since, and nothing could be let go.
    /// Whether writes were taken since this was last asked, which it then
    /// lets go of: a new archive's first ask is yes, so an archiver looks
    /// at each once after it starts.
    pub(crate) fn take_fresh(&self) -> bool {
        self.fresh.swap(false, Ordering::SeqCst)
    }

    /// Asks [`Self::take_fresh`] to say yes again: an image that failed.
    pub(crate) fn mark_fresh(&self) {
        self.fresh.store(true, Ordering::SeqCst);
    }

    pub fn consolidate(&self) -> io::Result<Option<u64>> {
        let Some(&(last_image, _)) = self.images()?.last() else {
            return Ok(None);
        };
        let Some((end, time)) = self.last_write()? else {
            return Ok(None);
        };
        if end <= last_image {
            return Ok(None);
        }
        // The image is assembled in a file of the round's own: one name for
        // every round, `consolidating.fennec`, was held by whatever copied
        // the archive as a round ended -- a sync tool, an indexer, on
        // Windows sharing no deletion (32) -- so it stayed, a sync after
        // copied a stale database-sized file, and the next round could not
        // write over it and took no image. What rounds before left goes
        // first; a name one of them still holds is not taken.
        let (seq, put) = self.end_image(end, &mut |seq, image| {
            // The segments may have gone on while this read them: the image
            // is of the change it holds, timed by that change's write.
            let time = if seq == end {
                time
            } else {
                self.time_of(seq)?.unwrap_or(time)
            };
            // Not synced here: what stands on it syncs first -- `prune`
            // before it lets go of what the image replaces, the next
            // segment (`roll`) before its first write. Lost alone, the
            // segments it was taken from are still there, and the next
            // round takes it again.
            let path = self.image_path(seq, time);
            self.put_with(&path, Role::Image, seq, time, &mut |w| image.write_to(w))
        })?;
        put?;
        self.roll.store(true, Ordering::SeqCst);
        Ok(Some(seq))
    }

    /// The database as the archive's end holds it -- its last image and the
    /// writes after it, assembled in a file of the round's own, which `end`,
    /// the end looked for, names -- opened, and its image handed to `then`
    /// as a pin ([`PinnedImage`]) to write where it goes: the change it is
    /// at, and what `then` answered. The file is mapped through the handle
    /// that wrote it, never opened again by its name -- on Windows a copier
    /// that opened it between could hold it from being opened to write --
    /// its documents read where they lie, what an open builds alone in
    /// memory, and the image written from it as it is read. Read whole and
    /// loaded, then snapshotted, the end was the database three times over
    /// in the archiver's memory, and one larger than it was never
    /// consolidated.
    fn end_image(
        &self,
        end: u64,
        then: &mut dyn FnMut(u64, &PinnedImage) -> io::Result<()>,
    ) -> io::Result<(u64, io::Result<()>)> {
        let mut said = self.scratch.lock().unwrap_or_else(|e| e.into_inner());
        self.sweep(&mut said);
        let tmp = self.dir.join(scratch_name(end, &said));
        let image = self.walk(Target::End).and_then(|plan| {
            let (r, f) = self.assemble_into(&tmp, plan, false)?;
            let corrupted = |e: fennec_core::error::Error| corrupt(e.to_string());
            let mut db = fennec_core::engine::Database::new();
            db.load_mapped(fennec_core::fs::mapped(&f).map_err(corrupted)?)
                .map_err(corrupted)?;
            drop(f);
            if db.change_seq() != r.seq {
                return Err(corrupt(format!(
                    "the archive's end is change {}, the database opened at {}",
                    r.seq,
                    db.change_seq()
                )));
            }
            let image = db.pin_image(false).map_err(corrupted)?;
            Ok((r.seq, then(r.seq, &image)))
        });
        // Not synced: brought back by a crash, the file is no image or
        // segment by name, and the next round, or the next writer's open,
        // removes it. Let go of once the database and its pin, which map
        // it, are gone: Windows refuses a mapped file's removal.
        self.let_go(&tmp, &mut said);
        image
    }

    /// A line sealed in an earlier version -- or none -- goes on in this
    /// one from an image of its end at change `at`, sealed in this version
    /// before its first segment of it (1.0's second review of version 3):
    /// assembled from what the line holds, as `consolidate` takes one,
    /// timed as a hello's image is (never before `latest`, the latest write
    /// it holds) and after every image the line holds, so it is a name of
    /// its own that every older image stands before (`Self::older`). Begun
    /// with a segment, the line's first file of this version left an older
    /// image of the change before it, copied in under a later time, before
    /// it in the archive's order: every restore past the upgrade started
    /// from it until the first round's image, which then sealed it in.
    /// Nothing where the line holds a file of this version, holds no image
    /// to begin from, or is plain. One assembly a line, once: what the
    /// first round would have taken of it within the hour. Looked for and
    /// sealed under `sealing`: a node's archiver seals it beside the stream
    /// as it starts ([`Self::seal_end`]), and a first write meanwhile waits
    /// for that one, then finds it.
    ///
    /// An end that does not restore is the line's damage, refused as such
    /// (`InvalidData`), naming the ways out: a node's archiver passes over
    /// that tenant alone, one database's stops (`Self::session`); the
    /// disk's own error is tried again, as a write's is.
    fn seal_before_version(&self, at: u64, latest: u64, images: bool) -> io::Result<()> {
        if self.key.is_none() || !images {
            return Ok(());
        }
        let _one = self.sealing.lock().unwrap_or_else(|e| e.into_inner());
        if self.learned()?.and_then(|id| id.newer).is_some() {
            return Ok(());
        }
        self.seal_end_at(at, latest)
    }

    /// [`Self::seal_before_version`] of the line's end as its files say it,
    /// read as `position` reads it and nothing written: a node's archiver
    /// seals each tenant's so as it starts, on the thread beside the stream,
    /// so a line no write reaches after the upgrade is not left with no
    /// file of this version -- an older image put in meanwhile was the base
    /// the image was assembled from at its first write, and read in every
    /// restore past it (1.0's third review of version 3). The change it
    /// sealed an image of, where it did.
    pub(crate) fn seal_end(&self) -> io::Result<Option<u64>> {
        if self.key.is_none() {
            return Ok(None);
        }
        let _one = self.sealing.lock().unwrap_or_else(|e| e.into_inner());
        if self.learned()?.and_then(|id| id.newer).is_some() || self.images()?.is_empty() {
            return Ok(None);
        }
        let (at, latest, _) = self.ends()?;
        self.seal_end_at(at, latest).map(|()| Some(at))
    }

    /// Where the archive ends, the latest time the last segment holding a
    /// write archived one at, as [`Self::position`] reads them, and whether
    /// a segment reaches that end, or its last image alone does: cutting,
    /// removing and opening nothing, a segment holding no write passed
    /// over, as `position` removes it, and a torn tail left out.
    fn ends(&self) -> io::Result<(u64, u64, bool)> {
        let at = self.images()?.last().map_or(0, |i| i.0);
        for &first in self.segments()?.iter().rev() {
            let plain = self.read_segment(&self.segment_path(first), first)?.plain;
            let (list, _) = entries(&plain, Damage::Cut)?;
            if list.is_empty() {
                continue;
            }
            let last = first + list.iter().map(|e| e.3).sum::<u64>() - 1;
            let latest = list.iter().map(|e| e.0).max().unwrap_or(0);
            return Ok((at.max(last), latest, last >= at));
        }
        Ok((at, 0, false))
    }

    /// The image of the end at change `at`, assembled, timed after `latest`
    /// and every image the line holds, and sealed: under `sealing`.
    fn seal_end_at(&self, at: u64, latest: u64) -> io::Result<()> {
        let refused = |e: io::Error| match e.raw_os_error() {
            Some(_) => e,
            None => corrupt(format!(
                "{}: its end, change {at}, does not restore, and a line sealed before version 3 \
                 goes on from an image of its end sealed in version 3: {e}. Put right what \
                 `fennec verify` refuses in it, or begin a new line, keeping this one for \
                 restores to earlier moments: {}",
                self.dir.display(),
                match &self.tenant {
                    Some(t) => format!(
                        "with the archiver stopped, move this directory aside as `{t}.<any \
                         name>` beside it, and the archiver begins the new line with the node's \
                         image"
                    ),
                    None => "archive into a new directory".into(),
                }
            )),
        };
        let (seq, put) = self
            .end_image(at, &mut |seq, image| {
                // Of another change, refused below with nothing written.
                if seq != at {
                    return Ok(());
                }
                let last = self.images()?.last().map_or(0, |i| i.1);
                let time = now_ms().max(latest).max(last.saturating_add(1));
                let path = self.image_path(at, time);
                self.put_with(&path, Role::Image, at, time, &mut |w| image.write_to(w))
            })
            .map_err(refused)?;
        if seq != at {
            return Err(refused(io::Error::other(format!(
                "its end restores to change {seq}"
            ))));
        }
        put
    }

    /// When change `seq` was appended, from the segment that holds it.
    fn time_of(&self, seq: u64) -> io::Result<Option<u64>> {
        let segments = self.segments()?;
        let Some(&first) = segments.iter().rev().find(|&&f| f <= seq) else {
            return Ok(None);
        };
        let bytes = self.read_segment(&self.segment_path(first), first)?.plain;
        let (list, _) = entries(&bytes, Damage::Judge)?;
        let mut at = first;
        for &(time, _, _, n) in &list {
            if seq < at + n {
                return Ok(Some(time));
            }
            at += n;
        }
        Ok(None)
    }

    /// Lets go of what a restore to any moment in the last `keep_ms` does
    /// not need: the images before the newest one taken by then -- a
    /// restore to that moment starts from it -- and the segments whose
    /// writes all came before the oldest image kept. The segment being
    /// written is never among them. Returns the images and segments removed.
    pub fn prune(&self, keep_ms: u64, now_ms: u64) -> io::Result<(usize, usize)> {
        let images = self.images()?;
        let cutoff = now_ms.saturating_sub(keep_ms);
        // The newest image at or before the cutoff, or the oldest there is.
        let base = match images.iter().rposition(|i| i.1 <= cutoff) {
            Some(k) => k,
            None => return Ok((0, 0)),
        };
        let oldest = images[base].0;
        let segments = self.segments()?;
        // A segment's writes end where the next one's begin.
        let gone: Vec<u64> = (0..segments.len().saturating_sub(1))
            .filter(|&k| segments[k + 1] - 1 <= oldest)
            .map(|k| segments[k])
            .collect();
        if base == 0 && gone.is_empty() {
            return Ok((0, 0));
        }
        if base > 0 {
            self.keep_began(images[0].1)?;
        }
        // What is kept durable before what it stands for goes: the image a
        // restore now starts from, which a hello or `consolidate` renamed in
        // with no sync of its own, and `began`. Lost to a crash after the
        // files before it went, nothing before the next image restored.
        self.sync_dir()?;
        // An image is as large as the database: let go of in steps
        // (`fennec_core::fs::remove_in_steps`), a segment at most 64 MiB.
        for &(seq, time) in &images[..base] {
            fennec_core::fs::remove_in_steps(&self.image_path(seq, time))?;
        }
        // The images gone for good before a segment goes: one a crash
        // brought back, the segments after it gone, began changes no segment
        // holds and no image ends, which `verify` refuses.
        if base > 0 && !gone.is_empty() {
            self.sync_dir()?;
        }
        // Not synced after: a segment a crash brings back holds writes
        // before the oldest image, which a restore and `verify` pass over,
        // and the next prune lets go of again.
        for &first in &gone {
            fs::remove_file(self.segment_path(first))?;
        }
        Ok((base, gone.len()))
    }

    /// Beside `follow`: an image of the archive's end every `every` once a
    /// write came after the last, and what a restore within `keep` does not
    /// need let go after it, until `stop` is set.
    pub fn keep_up(
        &self,
        every: Duration,
        keep: Option<Duration>,
        stop: &AtomicBool,
        report: &dyn Fn(&str),
    ) -> io::Result<()> {
        let mut last = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
            if last.elapsed() < every {
                continue;
            }
            last = Instant::now();
            match self.consolidate() {
                Ok(Some(seq)) => report(&format!("image at change {seq}, taken here")),
                Ok(None) => {}
                Err(e) => report(&format!("no image taken: {e}")),
            }
            if let Some(keep) = keep {
                match self.prune(keep.as_millis() as u64, now_ms()) {
                    Ok((0, 0)) => {}
                    Ok((i, s)) => report(&format!("let go of {i} images and {s} segments")),
                    Err(e) => report(&format!("nothing let go: {e}")),
                }
            }
        }
        Ok(())
    }

    /// Reads the whole archive the way a restore would, and says what it
    /// holds: each image opens and is at the change its name says, the
    /// segments run on from the oldest image with no change missing -- a
    /// gap is the start of a later image, where the primary sent one --
    /// only the last segment may end in a record cut short or hold no
    /// write, and a restore to the end opens. A backup no restore can be
    /// made from is not one, and this is how to know before it is needed.
    /// Sealed, every file is of this archive and its tenant, and is what
    /// its name says (`Archive::learned`, `Archive::held`): its history and
    /// a tenant's presence are opened too.
    pub fn verify(&self) -> io::Result<Verified> {
        let tenant = self.tenant_named()?;
        let images = self.images()?;
        let Some(&(first, from)) = images.first() else {
            return Err(corrupt(
                "no image: a restore has nothing to start from".into(),
            ));
        };
        let history = self.dir.join("history");
        match self.read_whole(&history, Role::History, 0, 0) {
            Ok(b) => {
                History::decode(&b).map_err(|e| corrupt(format!("{}: {e}", history.display())))?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        // A tenant's presence read as `restore --tenants` reads it: one an
        // archiver before this version left plain in a sealed line is read
        // until an archiver of this version seals it. Read as a sealed file
        // alone, every line 0.2.0 sealed with a presence beside it failed
        // its verify.
        self.presence_text()?;
        // Every record of each image held to its checksum, which an open
        // does not ask of an image's: written whole and renamed into
        // place, it is read as a whole file is, here alone -- a stretch at
        // a time where it is plain, never held whole beside the open.
        for &(seq, time) in &images {
            self.open_image(seq, time)?;
            let path = self.image_path(seq, time);
            let checked = match &self.key {
                None => fennec_core::engine::check_reader(&mut fs::File::open(&path)?),
                Some(_) => fennec_core::engine::check_records(&self.read_whole(
                    &path,
                    Role::Image,
                    seq,
                    time,
                )?),
            };
            checked.map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
        }
        let segments = self.segments()?;
        let (mut covered, mut to, mut torn) = (first, None, 0);
        let mut gaps = Vec::new();
        for (k, &start) in segments.iter().enumerate() {
            let path = self.segment_path(start);
            let read = self.read_segment(&path, start)?;
            let (list, end) = entries(&read.plain, Damage::Judge)
                .map_err(|e| corrupt(format!("{}: {e}", path.display())))?;
            // Only the last may hold no write, caught as it was made: one
            // before it, empty or only its magic, is no segment `take`
            // leaves, and `position` removes the last before going on.
            if list.is_empty() && k + 1 < segments.len() {
                return Err(corrupt(format!(
                    "{}: holds no write, with segments after it",
                    path.display(),
                )));
            }
            // Cut short: a record, plain, or a frame, sealed -- or a record
            // longer than a frame after some of its own.
            let cut = match read.sealed {
                Some(_) if end < read.plain.len() => read.len - self.cut_back(&path, end)?.0,
                Some((whole, _)) => read.len - whole,
                None => read.plain.len() - end,
            };
            if cut > 0 {
                if k + 1 < segments.len() {
                    return Err(corrupt(format!(
                        "{}: cut short {cut} bytes before its end, with segments after it",
                        path.display(),
                    )));
                }
                torn = cut;
            }
            if start > covered + 1 {
                if !images.iter().any(|i| i.0 + 1 == start) {
                    return Err(corrupt(format!(
                        "changes {} to {} are missing: no segment holds them and no image starts after them",
                        covered + 1,
                        start - 1
                    )));
                }
                gaps.push((covered + 1, start - 1));
            }
            let writes: u64 = list.iter().map(|e| e.3).sum();
            if writes > 0 {
                covered = covered.max(start + writes - 1);
                to = list.last().map(|e| e.0);
            }
        }
        // An image past the segments' end, with no segment after it -- an
        // archive given an image and no write since, which the node's
        // archiver makes of a tenant come back -- leaves the changes before
        // it in no segment as well; counted only before a segment, it went
        // unsaid.
        if let Some(&(image, _)) = images.last() {
            if image > covered {
                gaps.push((covered + 1, image));
            }
        }
        let last = covered.max(images.last().map_or(0, |i| i.0));
        let probe = Probe::make()?;
        let restored = self.restore(&probe.0.join("verify.fennec"), Target::End);
        drop(probe);
        let r = restored?;
        if r.seq != last {
            return Err(corrupt(format!(
                "a restore to the end reached change {}, the archive holds {last}",
                r.seq
            )));
        }
        Ok(Verified {
            images: images.len(),
            segments: segments.len(),
            first,
            from,
            last,
            to,
            torn,
            gaps,
            tenant,
        })
    }

    /// [`Self::restore`]'s first half: where a restore to `to` stops and
    /// the image it starts from, read off the archive with nothing written
    /// -- whatever refuses the restore before its file is begun: a change or
    /// a moment the archive does not hold, no image to start from, a segment
    /// that does not read, a write between the image and the stop in no
    /// segment ([`Self::walk`]), an image its key does not open or that is
    /// not the archive's ([`Self::ask_image`]). `fennec restore` asks it
    /// before it takes the lock of a file with nothing at its name: taken
    /// first, the refusal left `<file>.lock` beside no file, and a lock file
    /// is never removed (docs/design/engine.md#single-writer).
    pub fn plan(&self, to: Target) -> io::Result<Plan> {
        let plan = self.walk(to)?;
        self.ask_image(plan.image, plan.taken)?;
        Ok(plan)
    }

    /// [`Self::plan`] but for the image, which a consolidation reads whole
    /// next: where to stop, the image to start from, and the writes between
    /// in the segments.
    ///
    /// The first of two passes over the segments, one in memory at a time:
    /// this one finds where to stop, [`Self::assemble_into`] copies the
    /// writes up to there.
    fn walk(&self, to: Target) -> io::Result<Plan> {
        let images = self.images()?;
        let segments = self.segments()?;
        let last_image = images.last().map_or(0, |i| i.0);

        // Where to stop, and when the last write kept was appended. A
        // record's writes are kept or left together: a block landed whole,
        // so the database never stood at a change inside one, and a change
        // asked for there is the one before the block.
        let mut last = last_image;
        let mut kept: Option<(u64, u64)> = None;
        // The first write past the moment asked for.
        let mut after: Option<u64> = None;
        // The change before the record that holds the one asked for, when
        // that one is not the record's last.
        let mut inside: Option<u64> = None;
        let mut past = false;
        // Each segment's first change and its last.
        let mut held = Vec::with_capacity(segments.len());
        for &first in &segments {
            let bytes = self.read_segment(&self.segment_path(first), first)?.plain;
            let (list, _) = entries(&bytes, Damage::Judge)?;
            let mut seq = first - 1;
            for &(time, _, _, n) in &list {
                let from = seq + 1;
                seq += n;
                last = last.max(seq);
                if let Target::Change(c) = to {
                    if from <= c && c < seq {
                        inside = Some(from - 1);
                    }
                }
                if let Target::Time(t) = to {
                    // The first write appended after `t` ends it.
                    past |= time > t;
                    match past {
                        true => after = after.or(Some(from)),
                        false => kept = Some((seq, time)),
                    }
                }
            }
            held.push((first, seq));
        }
        let (stop, time) = match to {
            Target::End => (last, None),
            Target::Change(c) if c > last => {
                return Err(io::Error::other(format!(
                    "the archive holds changes up to {last}, not {c}"
                )))
            }
            Target::Change(c) => (inside.unwrap_or(c), None),
            Target::Time(t) => {
                // An image taken by then is the answer before any write, and
                // past the last write kept where no segment holds one between
                // the two: it ends the gap an archiver left that was away, or
                // a backup put there, and the writes before the gap are the
                // older database. Answered by the write alone, a restore to
                // now of an archiver's archive given a backup since went back
                // to where the archiver stopped. An image of a change a
                // segment holds says nothing of the moment: its time is this
                // machine's clock, the writes' the primary's.
                let image = (images.iter().rev().find(|i| i.1 <= t))
                    .filter(|i| after.is_none_or(|first| i.0 < first));
                match (kept, image) {
                    (Some((seq, _)), Some(i)) if i.0 > seq => (i.0, None),
                    (Some((seq, time)), _) => (seq, Some(time)),
                    (None, Some(i)) => (i.0, None),
                    (None, None) => {
                        return Err(io::Error::other(
                            "the archive holds nothing from before that time",
                        ))
                    }
                }
            }
        };
        let Some(&(image, taken)) = images.iter().rev().find(|i| i.0 <= stop) else {
            return Err(io::Error::other(format!(
                "no image at or before change {stop}: restoring needs one to start from"
            )));
        };
        // The writes from the image to the stop, taken as `assemble_into`
        // takes them -- a segment passed over where the next begins at or
        // before the change wanted, each one's writes running unbroken from
        // its first change -- so that one the archive lacks, in a gap
        // between two archivers' runs, is refused before the restore's file
        // is begun. Found only there, it left `<file>.restoring` and the
        // lock file beside no database.
        let mut want = image + 1;
        for (k, &(first, last)) in held.iter().enumerate() {
            let next = held.get(k + 1).map_or(u64::MAX, |h| h.0);
            if want > stop || next <= want || first > stop {
                continue;
            }
            if first <= want && want <= last {
                want = last.min(stop) + 1;
            }
        }
        if want != stop + 1 {
            return Err(lacks(want, image, stop));
        }
        Ok(Plan {
            segments,
            stop,
            time,
            image,
            taken,
        })
    }

    /// The image `plan` starts from and the writes after it up to its
    /// stop, copied into `tmp` -- a fennecdb file, not yet opened -- and
    /// `tmp` as it was written: one handle, open to read it back, from its
    /// making to its last write.
    fn assemble_into(&self, tmp: &Path, plan: Plan, let_go: bool) -> io::Result<(Restored, File)> {
        let Plan {
            segments,
            stop,
            time,
            image,
            taken,
        } = plan;
        // The image, then the writes after it: that is a fennecdb file,
        // which reads whole from the image's last byte on, at `tmp`, a name
        // no open takes in.
        let _ = fs::remove_file(tmp);
        let mut f = match &self.key {
            None => fennec_core::fs::copy_private(&self.image_path(image, taken), tmp)?,
            Some(_) => {
                let mut f = fennec_core::fs::create_private(tmp)?;
                f.write_all(&self.read_whole(
                    &self.image_path(image, taken),
                    Role::Image,
                    image,
                    taken,
                )?)?;
                f
            }
        };
        if let_go {
            fs::remove_file(self.image_path(image, taken))?;
        }
        #[cfg(test)]
        cut_at("as it wrote")?;
        let mut want = image + 1;
        self.apply(&mut f, &segments, &mut want, stop, let_go)?;
        if want != stop + 1 {
            return Err(lacks(want, image, stop));
        }
        f.sync_all()?;
        let r = Restored {
            seq: stop,
            image,
            time,
            tenant: self.tenant_named()?,
        };
        Ok((r, f))
    }

    /// The writes of `segments` from change `want` up to `stop` appended to
    /// `f`, a restore's file -- a segment passed over where the next begins
    /// at or before the change wanted, each one's writes running unbroken
    /// from its first change -- and `want` moved past the last; each
    /// segment removed once its writes are in with `let_go`, and those
    /// wholly before `want` too. Refused part way, `f` ends at the last
    /// record whole in it, the change before `want`: a write cut short is
    /// taken back.
    fn apply(
        &self,
        f: &mut File,
        segments: &[u64],
        want: &mut u64,
        stop: u64,
        let_go: bool,
    ) -> io::Result<()> {
        let mut whole = f.stream_position()?;
        for (k, &first) in segments.iter().enumerate() {
            let next = segments.get(k + 1).copied().unwrap_or(u64::MAX);
            if *want > stop || first > stop {
                continue;
            }
            if next <= *want {
                if let_go {
                    fs::remove_file(self.segment_path(first))?;
                }
                continue;
            }
            let bytes = self.read_segment(&self.segment_path(first), first)?.plain;
            let (list, _) = entries(&bytes, Damage::Judge)?;
            let mut seq = first;
            for &(_, start, end, n) in &list {
                let (from, to) = (seq, seq + n - 1);
                seq += n;
                if to < *want {
                    continue;
                }
                if to > stop || from != *want {
                    break;
                }
                if let Err(e) = f.write_all(&bytes[start..end]) {
                    let _ = f.set_len(whole);
                    let _ = f.seek(io::SeekFrom::Start(whole));
                    return Err(e);
                }
                whole += (end - start) as u64;
                *want = to + 1;
            }
            if let_go && seq <= *want {
                fs::remove_file(self.segment_path(first))?;
            }
        }
        Ok(())
    }

    /// The image a restore starts from, asked as far as it refuses without
    /// being read whole, before anything is written: sealed where the
    /// archive has a key and plain where it has none, its first frame
    /// opened with the key and its head held to the archive and to what its
    /// name says ([`Self::held`]). Copied whole only by `assemble_into`,
    /// which found these: a wrong key or none, where no segment was read
    /// with it first, left `<file>.restoring` and the lock file beside no
    /// database. A mebibyte at most, against the image the restore copies.
    fn ask_image(&self, image: u64, taken: u64) -> io::Result<()> {
        let path = self.image_path(image, taken);
        let mut head = Vec::new();
        File::open(&path)?
            .take(seal::FIRST_MAX as u64)
            .read_to_end(&mut head)?;
        match (seal::is_sealed(&head), &self.key) {
            (true, Some(key)) => match seal::vouched_in(key, &head)
                .map_err(|e| corrupt(format!("{}: {e}", path.display())))?
            {
                Some(b) => self.held(&path, Some(&b), Role::Image, image, taken),
                // Sealed before version 3, or cut in its first frame:
                // opened whole as it is copied.
                None => Ok(()),
            },
            (false, None) => Ok(()),
            (sealed, _) => Err(mixed(&path, sealed)),
        }
    }

    /// The tenant this archive's sealed files name, where they name one:
    /// only `--tenants` holds a line to its directory's name, so a line read
    /// as one database's says whose it is.
    fn tenant_named(&self) -> io::Result<Option<String>> {
        Ok(self
            .learned()?
            .map(|id| id.tenant)
            .filter(|t| !t.is_empty()))
    }

    /// Removes what consolidating rounds left -- a crash's, or one a copy
    /// of the archive held as its round ended -- and keeps in `said` the
    /// names that would not go, each said in the log once: a name a round
    /// does not take ([`scratch_name`]).
    fn sweep(&self, said: &mut Vec<String>) {
        let mut left = Vec::new();
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !is_scratch(&name) {
                continue;
            }
            if let Err(e) = fs::remove_file(entry.path()) {
                if e.kind() != io::ErrorKind::NotFound {
                    self.unremoved(said, &name, &e);
                    left.push(name);
                }
            }
        }
        *said = left;
    }

    /// Removes a round's own file, or says once why it stays.
    fn let_go(&self, tmp: &Path, said: &mut Vec<String>) {
        if let Err(e) = fs::remove_file(tmp) {
            if e.kind() != io::ErrorKind::NotFound {
                let name = tmp.file_name().unwrap_or_default().to_string_lossy();
                self.unremoved(said, &name, &e);
                said.push(name.into_owned());
            }
        }
    }

    fn unremoved(&self, said: &[String], name: &str, e: &io::Error) {
        if !said.iter().any(|s| s == name) {
            fennec_http::log!(
                "archive {}: {name}, a consolidating round's scratch file, could not be \
                 removed: {e}; a copy of the archive may hold it (on Windows, 32). The next \
                 round takes another name, and removes it once it can",
                self.dir.display()
            );
        }
    }
}

/// Whether `name` is a consolidating round's scratch file: this one's
/// `consolidating-<end>[-<k>].fennec`, or `consolidating.fennec`, every
/// round's before.
fn is_scratch(name: &str) -> bool {
    name.starts_with("consolidating") && name.ends_with(".fennec")
}

/// The file the round ending at change `end` consolidates in:
/// `consolidating-<end>.fennec`, or where one of that name stays (`left`,
/// a round before whose end was the same), the first
/// `consolidating-<end>-<k>.fennec` that does not. A round never writes
/// over a file another left, which on Windows a copier may hold.
fn scratch_name(end: u64, left: &[String]) -> String {
    let mut name = format!("consolidating-{end}.fennec");
    let mut k = 1;
    while left.contains(&name) {
        name = format!("consolidating-{end}-{k}.fennec");
        k += 1;
    }
    name
}

/// Where `verify` restores the archive's end to: a directory of its own a
/// call, made new and its owner's alone in the process's temp directory
/// (`fennec_core::fs::create_dir_new`), a random name refused where
/// anything is there, and removed whole with what the restore left in it
/// as it is dropped. It was a file there named by the process and a count,
/// `fennec-verify-<pid>-<n>.fennec`, which another user of the machine
/// could put first as a link to a file of theirs: the restore followed it
/// (`fs::resolved`), took that file's `0644` and renamed the archive's
/// plaintext over it, the cleanup removing the link alone -- an archive's
/// rows, unsealed by root's `FENNEC_KEY_FILE`, in another user's file
/// (G14's review, F5). Named by the count alone before, two verifies in
/// one process within a millisecond restored into the same `.restoring`
/// file.
struct Probe(PathBuf);

impl Probe {
    fn make() -> io::Result<Probe> {
        let temp = std::env::temp_dir();
        // A name taken is another's: tried again under a new one, a few
        // times, since 64 random bits are not guessed.
        for _ in 0..8 {
            let dir = temp.join(format!("fennec-verify-{:016x}", fresh_id()));
            match fennec_core::fs::create_dir_new(&dir) {
                Ok(()) => return Ok(Probe(dir)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "no directory of verify's own could be made in {}: every name tried was taken",
                temp.display()
            ),
        ))
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// One image of the database behind `upstream`, taken while it runs, into
/// `out`: a file, or an archive directory. A file gets its history forked,
/// as a restore's does, so it can be opened as a primary of its own.
pub fn backup(upstream: &Upstream, out: &Path, key: Option<&Key>) -> io::Result<u64> {
    backup_into(backup_from(upstream)?, out, key)
}

/// A backup's image as its primary began to send it: nothing of it read
/// yet, nothing written ([`backup_from`]).
pub struct Taking {
    pub(crate) rx: fennec_http::replication::Receiver,
    pub(crate) seq: u64,
    pub(crate) lineage: Vec<(u64, u64)>,
    pub(crate) len: u64,
}

/// [`backup`]'s first half: the primary asked, and its answer read up to
/// the image's length -- whatever refuses a backup before anything of it
/// is written, which `fennec backup` asks before it takes the lock of a
/// file with nothing at its name. Taken first, a primary unreached or a
/// token refused left `<file>.lock` beside no file, and a lock file is
/// never removed (docs/design/engine.md#single-writer).
pub fn backup_from(upstream: &Upstream) -> io::Result<Taking> {
    let mut rx = upstream.clone().archiving().open(0, 0, true)?;
    let Message::Hello {
        image: true,
        seq,
        lineage,
        ..
    } = rx.receive()?
    else {
        return Err(io::Error::other("the primary sent no image"));
    };
    let Message::Image(len) = rx.receive()? else {
        return Err(io::Error::other("the primary promised an image"));
    };
    Ok(Taking {
        rx,
        seq,
        lineage,
        len,
    })
}

/// `<out>.<suffix>`, what a copy is written at before it is renamed over
/// `out`: what a copy cut before this one left there let go of, and said
/// here alone, the shell's refusals leaving it to this; one with a lock file
/// beside it, which is a database a user named so
/// (`fennec_core::fs::remove_left`), kept and the copy refused.
fn side_of(out: &Path, suffix: &str) -> io::Result<PathBuf> {
    let side = fennec_core::fs::beside(out, suffix);
    if let Some(left) = fennec_core::fs::remove_left(&side) {
        if left.kept {
            return Err(side_taken(&left, out));
        }
        let whose = match suffix {
            RESTORING => "a restore's",
            _ => "a backup's",
        };
        fennec_http::log!(
            "{}: {whose} file, cut before it was done ({} bytes): written anew",
            side.display(),
            left.bytes
        );
    }
    Ok(side)
}

/// The refusal of a copy into `out` whose side file's name `left`, a
/// database, has.
fn side_taken(left: &fennec_core::fs::Swept, out: &Path) -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, left.said(&out.display()))
}

/// Refuses a copy into `out` where a database has one of the names it goes
/// through, `<out>.<side>` for each of `sides` -- [`BACKUP_SIDES`],
/// [`RESTORE_SIDES`] -- in [`side_of`]'s words, which refuses the first as
/// the copy begins: asked with no lock held and nothing removed, as whatever
/// else can refuse a copy is asked, before the lock of a file with nothing
/// at its name is taken. Refused after, it left `<out>.lock` beside no file,
/// and a lock file is never removed (docs/design/engine.md#single-writer).
pub fn sides_free(out: &Path, sides: &[&str]) -> io::Result<()> {
    let out = fennec_core::fs::resolved(out);
    let kept = |side: &&str| fennec_core::fs::would_keep(&fennec_core::fs::beside(&out, side));
    match sides.iter().find_map(kept) {
        Some(left) => Err(side_taken(&left, &out)),
        None => Ok(()),
    }
}

/// The names a copy is written at beside its file ([`side_of`]): a
/// restore's, and a backup's.
const RESTORING: &str = "restoring";
const COPYING: &str = "copying";

/// The name a restore's file is renamed to once it is done, and from there
/// over its own.
const SAVING: &str = "saving";

/// Every name a backup's file goes through, and a restore's ([`sides_free`]).
pub const BACKUP_SIDES: &[&str] = &[COPYING];
pub const RESTORE_SIDES: &[&str] = &[RESTORING, SAVING];

/// The first file of one database's archive in `dir`, by name, if any: what
/// a node's root is not begun beside.
pub(crate) fn one_databases_file(dir: &Path) -> io::Result<Option<String>> {
    let mut found: Option<String> = None;
    for e in fs::read_dir(dir)? {
        let name = e?.file_name().to_string_lossy().into_owned();
        let of_one =
            name == "history" || image_name(&name).is_some() || segment_name(&name).is_some();
        if of_one && found.as_ref().is_none_or(|f| name < *f) {
            found = Some(name);
        }
    }
    Ok(found)
}

/// [`backup`]'s second half: the image `taking` holds, taken into `out`.
pub fn backup_into(taking: Taking, out: &Path, key: Option<&Key>) -> io::Result<u64> {
    let Taking {
        mut rx,
        seq,
        lineage,
        len,
    } = taking;
    // A file through a link is the one it leads to, as a restore's.
    let resolved = fennec_core::fs::resolved(out);
    let given = out;
    let out = match out.is_dir() {
        true => out,
        false => &resolved,
    };
    // Taken as it comes, into its file, every record held to its sum as it
    // streams ([`fennec_http::replication::take_image`]): read whole, the backup
    // was the database in the memory of the machine taking it, and one
    // larger than that memory was never backed up.
    let history = History {
        lineage,
        following: false,
    };
    if out.is_dir() {
        // Durable once said taken, as a backup into a file.
        let archive = Archive::with_key(out, key.cloned())?;
        archive.leads(&history, seq)?;
        archive.add_image_with(seq, &mut |w| rx.take_image(len, w))?;
        archive.sync_dir()?;
    } else {
        let id = fennec_http::replication::fork_id(&history, fresh_id());
        let forked = history.forked(id, seq).record();
        // Sealed, its head before the side file is made: a seal the
        // system's randomness refused left an empty one a try.
        let mut head = Vec::new();
        let frames = match key {
            Some(key) => Some(seal::begin(key, &Binding::backup(), &mut head)?),
            None => None,
        };
        // At `<file>.copying`: at `<stem>.tmp` a backup into `app.fennec`
        // removed `app.tmp`, a file of the user's, another server's
        // database among them, and one into `app.sealed` beside it wrote
        // the same side file.
        let tmp = side_of(out, COPYING)?;
        let f = fennec_core::fs::create_like(&tmp, out)?;
        let written = (|| -> io::Result<()> {
            match frames {
                // A frame of a mebibyte a write: no buffer besides.
                Some(frames) => {
                    (&f).write_all(&head)?;
                    let mut sealing = seal::Sealing::new(frames, &f);
                    rx.take_image(len, &mut sealing)?;
                    sealing.write_all(&forked)?;
                    sealing.finish()?;
                }
                None => {
                    let mut w = io::BufWriter::with_capacity(fennec_http::replication::MESSAGE, &f);
                    rx.take_image(len, &mut w)?;
                    w.write_all(&forked)?;
                    w.flush()?;
                }
            }
            f.sync_all()
        })();
        if let Err(e) = written {
            drop(f);
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        fennec_core::fs::forget_sync_log(out)?;
        fennec_http::instance::put_away_beside(given)?;
        fennec_http::tenant_hooks::put_away_beside(given)?;
        // The rename goes by the name: held to the file written first, as
        // a record's (`renamed`).
        #[cfg(unix)]
        fennec_core::fs::still_named(&f, &tmp)?;
        fennec_core::fs::rename_over(&tmp, out)?;
        sync_dir_of(out)?;
        fennec_http::instance::replaced_beside(given);
    }
    Ok(seq)
}

/// [`backup`]'s second half into an object of a bucket, `name` created
/// once (`objects::Objects::create_with`, in parts above 16 MiB): the file
/// [`backup_into`] writes, its history forked, sealed as a backup where
/// `key` is given -- what `fennec restore` takes back from the bucket.
/// The change it holds.
pub fn backup_into_object(
    taking: Taking,
    objects: &dyn fennec_http::objects::Objects,
    name: &str,
    key: Option<&Key>,
) -> io::Result<u64> {
    let Taking {
        mut rx,
        seq,
        lineage,
        len,
    } = taking;
    let history = History {
        lineage,
        following: false,
    };
    let id = fennec_http::replication::fork_id(&history, fresh_id());
    let forked = history.forked(id, seq).record();
    let mut head = Vec::new();
    let mut frames = match key {
        Some(key) => Some(seal::begin(key, &Binding::backup(), &mut head)?),
        None => None,
    };
    let plain = len.saturating_add(forked.len() as u64);
    let total = match frames {
        Some(_) => crate::bucket_line::writer::sealed_len(head.len(), plain),
        None => plain,
    };
    let mut write = |out: &mut dyn Write| {
        rx.take_image(len, out)?;
        out.write_all(&forked)
    };
    let created = objects.create_with(name, total, &mut |out| {
        written_into(&head, frames.take(), &mut write, out)
    })?;
    match created {
        fennec_http::objects::Created::Theirs => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{name} is there already: a backup never writes over one"),
        )),
        _ => Ok(seq),
    }
}

/// A backup file sealed with `key` (`backup` with a key), opened into
/// `out`: the database file it holds. A file sealed as another -- an
/// archive's image, whose history goes on as its primary's and is no
/// database of its own -- is refused by what it is.
pub fn unseal(sealed: &Path, key: &Key, out: &Path) -> io::Result<u64> {
    unseal_into(sealed, &open_sealed(sealed, key)?, out)
}

/// [`unseal`]'s first half: the database `sealed` holds, opened whole with
/// `key` and held to a backup's role -- whatever refuses the restore before
/// anything of it is written, which `fennec restore` asks before it takes
/// the lock of a file with nothing at its name, as of a backup
/// ([`backup_from`]).
pub fn open_sealed(sealed: &Path, key: &Key) -> io::Result<Vec<u8>> {
    let (bytes, bound) = seal::open_whole(key, &fs::read(sealed)?)
        .map_err(|e| corrupt(format!("{}: {e}", sealed.display())))?;
    if let Some(b) = bound.filter(|b| b.role != Role::Backup) {
        return Err(corrupt(format!(
            "{}: sealed as {}, not a backup: restore an archive from its directory",
            sealed.display(),
            b.role.name()
        )));
    }
    Ok(bytes)
}

/// [`unseal`]'s second half: `bytes`, what [`open_sealed`] read off
/// `sealed`, written into `out`.
pub fn unseal_into(sealed: &Path, bytes: &[u8], out: &Path) -> io::Result<u64> {
    unseal_into_by(sealed, out, &mut |f| f.write_all(bytes))
}

/// [`unseal_into`] of what `write` writes: a database from `sealed`, a
/// backup's object fetched to disk among them, copied as it is read.
pub fn unseal_into_by(
    sealed: &Path,
    out: &Path,
    write: &mut dyn FnMut(&mut File) -> io::Result<()>,
) -> io::Result<u64> {
    // A file through a link is the one it leads to, as a restore's.
    let given = out;
    let out = &fennec_core::fs::resolved(out);
    // Under the names a restore from an archive writes (`Archive::restore`):
    // `.restoring` while it is written, which the open of a name gone
    // refuses -- a backup's image and its records read whole cut between
    // two records -- then `.saving`, done, which it finishes where a cut in
    // the rename left the name gone.
    sides_free(out, &[SAVING])?;
    let tmp = side_of(out, RESTORING)?;
    let mut f = fennec_core::fs::create_like(&tmp, out)?;
    write(&mut f)?;
    #[cfg(test)]
    cut_at("as it wrote")?;
    // Opened to check it whole, as a restore checks its file: by its name,
    // held to the handle that wrote it first as a restore's is, to be read
    // alone, mapped as a server maps it. A link put there in the moment
    // between is read in its place, written to never, and the rename below
    // refused. Read from `bytes` instead, it was every document copied
    // into memory, where the mapped open adopts the image's offset index.
    #[cfg(unix)]
    fennec_core::fs::still_named(&f, &tmp)?;
    let seq = fennec_core::fs::open_read_only(&tmp)
        .map_err(|e| corrupt(format!("{}: {e}", sealed.display())))?
        .change_seq();
    // Through the handle that wrote it, which may write: opened again by
    // the name, a link there was synced in its place, and on Windows a
    // read-only handle's `FlushFileBuffers` is refused (5, access denied),
    // which failed every `fennec unseal` there until it opened one to write.
    f.sync_all()?;
    // Asked again, as a restore from an archive asks.
    sides_free(out, &[SAVING])?;
    fennec_core::fs::forget_sync_log(out)?;
    fennec_http::instance::put_away_beside(given)?;
    fennec_http::tenant_hooks::put_away_beside(given)?;
    #[cfg(unix)]
    fennec_core::fs::still_named(&f, &tmp)?;
    // Done, and only now at `.saving`, as a restore from an archive.
    let saving = fennec_core::fs::beside(out, SAVING);
    #[cfg(test)]
    cut_at("before it was done")?;
    fennec_core::fs::rename_over(&tmp, &saving)?;
    #[cfg(unix)]
    fennec_core::fs::still_named(&f, &saving)?;
    #[cfg(test)]
    cut_at("before the rename")?;
    fennec_core::fs::rename_over(&saving, out)?;
    sync_dir_of(out)?;
    fennec_http::instance::replaced_beside(given);
    Ok(seq)
}

/// Where a test cuts a restore ([`CUT`], the point's name): "as it wrote",
/// its file holding the image alone; "before it was done", written whole
/// and not yet at `.saving`; "before the rename", at `.saving` and not yet
/// renamed over the file -- what a cut there leaves of it.
#[cfg(test)]
fn cut_at(point: &str) -> io::Result<()> {
    match CUT.with(|c| c.get() == point) {
        true => {
            CUT.with(|c| c.set(""));
            Err(io::Error::other(format!("cut {point}, as the test asked")))
        }
        false => Ok(()),
    }
}

#[cfg(test)]
thread_local! {
    static CUT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

/// `tmp`, written through `f` and fsynced, renamed to `to`. On Windows `f`
/// flushes the file again once it is renamed, as fennec-core's `sync_dir`
/// flushes a renamed file before its directory (docs/design/windows.md,
/// decision 3); [`names_synced`] then flushes the directory alone, once
/// for every name renamed in before it, as a Unix's directory fsync does.
/// On a Unix `tmp` is first held to `f` (`fennec_core::fs::still_named`):
/// the rename goes by the name, and another file put there since -- by a
/// writer of the archive's directory -- is renamed into no record's place,
/// the write failing as a failed rename fails it. On Windows a rename
/// another handle refuses -- a scanner's or an indexer's on the side file
/// just written, opened without `FILE_SHARE_DELETE` -- is tried again
/// within the engine's bound (`fennec_core::fs::rename_tried_again`, as its
/// swap's is): refused once, std's rename alone failed the image, which
/// [`IMAGE_RETRY`] then put off a minute.
#[cfg(not(windows))]
fn renamed(f: &File, tmp: &Path, to: &Path) -> io::Result<()> {
    fennec_core::fs::still_named(f, tmp)?;
    fs::rename(tmp, to)
}

#[cfg(windows)]
fn renamed(f: &File, tmp: &Path, to: &Path) -> io::Result<()> {
    fennec_core::fs::rename_tried_again(tmp, to)?;
    f.sync_all()
}

/// The names made, renamed or removed in the archive's directory made
/// durable, `path` any name in it: its fsync on a Unix (`sync_dir`); on
/// Windows its flush alone, each file renamed in flushed by [`renamed`] --
/// `sync_dir` would flush whatever `path` names besides.
#[cfg(not(windows))]
fn names_synced(path: &Path) -> io::Result<()> {
    sync_dir_of(path)
}

#[cfg(windows)]
fn names_synced(path: &Path) -> io::Result<()> {
    fennec_core::fs::sync_dir_alone(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every case of a hello against a place, wherever the place is kept: a
    /// directory's archive, a line in a bucket and a node's root there each
    /// judge by it. Mutations: a hello past the place taken whatever its
    /// lineage; judged there by `continues`, which refuses the fork of a
    /// replica promoted short of it; a history of no lineage held to be
    /// another database's.
    #[test]
    fn a_hello_is_judged_against_a_place() {
        let h = |lineage: Vec<(u64, u64)>| History {
            lineage,
            following: true,
        };
        let ours = h(vec![(7, 0)]);
        let forked = h(vec![(7, 0), (9, 10)]);
        let (other, root) = (h(vec![(8, 0)]), h(vec![]));
        let mut never = || -> io::Result<Option<History>> { panic!("asked where it need not be") };
        let mut none = || -> io::Result<Option<History>> { Ok(None) };
        let ends_on = |h: &History| {
            let h = h.clone();
            move || -> io::Result<Option<History>> { Ok(Some(h.clone())) }
        };
        let (mut on_ours, mut on_other) = (ends_on(&ours), ends_on(&other));
        let judge = |held: (&History, bool),
                     theirs: &History,
                     seq,
                     brings,
                     image: &mut dyn FnMut() -> io::Result<Option<History>>| {
            Took::judge((20, held.0, held.1), theirs, seq, brings, image)
        };
        // No image: at the place, or refused.
        assert_eq!(
            judge((&ours, true), &ours, 20, false, &mut never).unwrap(),
            Took::Went
        );
        assert!(judge((&ours, true), &ours, 21, false, &mut never).is_err());
        // No image held: any image goes.
        for (theirs, seq) in [(&other, 5), (&other, 21), (&forked, 5)] {
            assert_eq!(
                judge((&ours, false), theirs, seq, true, &mut never).unwrap(),
                Took::Went
            );
        }
        // An image past the place: of the database the archive holds, a fork
        // that left it short of the place too; another's is not taken.
        for (theirs, took) in [
            (&ours, Took::Went),
            (&forked, Took::Went),
            (&root, Took::Went),
            (&other, Took::Diverged),
        ] {
            assert_eq!(
                judge((&ours, true), theirs, 21, true, &mut never).unwrap(),
                took
            );
        }
        // On an archive that names no lineage, by the image it ends on, or
        // not at all.
        for (image, took) in [
            (&mut on_ours as &mut dyn FnMut() -> _, Took::Went),
            (&mut on_other, Took::Diverged),
            (&mut none, Took::Went),
        ] {
            assert_eq!(
                judge((&root, true), &forked, 21, true, image).unwrap(),
                took
            );
        }
        // At the place on a history leading from it.
        assert_eq!(
            judge((&ours, true), &ours, 20, true, &mut never).unwrap(),
            Took::Went
        );
        // At or before the place on another history: diverged, unless the
        // archive ends on an image of a history it goes on from.
        for (theirs, seq) in [(&other, 20), (&forked, 5), (&forked, 20)] {
            assert_eq!(
                judge((&ours, true), theirs, seq, true, &mut none).unwrap(),
                Took::Diverged
            );
        }
        assert_eq!(
            judge((&ours, true), &other, 20, true, &mut on_other).unwrap(),
            Took::Went
        );
        assert_eq!(
            judge((&ours, true), &other, 20, true, &mut on_ours).unwrap(),
            Took::Diverged
        );
    }

    /// A session's failed sync is what it says, whatever ended its stream,
    /// and it ends the follow, a stop's too, where a cut stream is said as
    /// nothing. Mutations: `took.and(synced)` in `ended` says the cut, and
    /// the follow, stopped, ends `Ok` (`--archive-to`'s log said `synced`);
    /// `is_unsynced` out of `follow_loop` ends it `Ok` at a stop and opens a
    /// second session over the file off one.
    #[test]
    fn a_failed_sync_ends_the_follow_at_a_stop_too() {
        let failed = || io::Error::other("Input/output error");
        let cut = || io::Error::from(io::ErrorKind::UnexpectedEof);
        let e = ended(Err(cut()), Err(failed())).unwrap_err();
        assert!(is_unsynced(&e), "{e}");
        assert!(e.to_string().contains("could not be synced"), "{e}");
        assert!(is_unsynced(&ended(Ok(()), Err(failed())).unwrap_err()));
        assert!(!is_unsynced(&ended(Err(cut()), Ok(())).unwrap_err()));

        let said = Mutex::new(Vec::<String>::new());
        let report = |line: &str| said.lock().unwrap().push(line.to_string());
        let stop = AtomicBool::new(false);
        for stopping in [true, false] {
            stop.store(false, Ordering::SeqCst);
            let mut sessions = 0;
            let followed = Archive::follow_loop(&stop, &report, || {
                sessions += 1;
                // The stop's cut, or a second session: the last there is.
                if stopping || sessions > 1 {
                    stop.store(true, Ordering::SeqCst);
                }
                ended(Err(cut()), Err(failed()))
            });
            assert!(followed.is_err_and(|e| is_unsynced(&e)), "{stopping}");
            assert_eq!(sessions, 1, "{stopping}");
        }
        assert!(said.lock().unwrap().is_empty());

        // A cut alone: said as nothing at a stop, connected again from off
        // one.
        for stopping in [true, false] {
            stop.store(false, Ordering::SeqCst);
            let mut sessions = 0;
            let followed = Archive::follow_loop(&stop, &report, || {
                sessions += 1;
                if stopping || sessions > 1 {
                    stop.store(true, Ordering::SeqCst);
                }
                ended(Err(cut()), Ok(()))
            });
            assert!(followed.is_ok(), "{stopping}");
            assert_eq!(sessions, if stopping { 1 } else { 2 });
        }
        assert_eq!(said.lock().unwrap().len(), 1);
    }

    /// A round's file is named by its end, never by a name a file left
    /// stays under; every round's, this one's and the one name before,
    /// is swept, and nothing else of the archive.
    #[test]
    fn a_round_never_takes_a_name_a_file_stays_under() {
        assert_eq!(scratch_name(7, &[]), "consolidating-7.fennec");
        let left = [
            "consolidating-7.fennec".to_string(),
            "consolidating-7-1.fennec".into(),
        ];
        assert_eq!(scratch_name(7, &left), "consolidating-7-2.fennec");
        assert_eq!(scratch_name(8, &left), "consolidating-8.fennec");
        for name in [
            "consolidating.fennec",
            "consolidating-7.fennec",
            "consolidating-7-2.fennec",
        ] {
            assert!(is_scratch(name), "{name}");
        }
        for name in [
            "image-00000000000000000007-0000000000001.fennec",
            "writes-00000000000000000001.log",
            "history",
            "consolidating-7.fennec.tmp",
        ] {
            assert!(!is_scratch(name), "{name}");
        }
    }

    /// A record -- an image, `history`, `began` -- is renamed into its
    /// place only from the file written through its handle: another put at
    /// the side file's name since, a link to a file or a file of its own,
    /// is renamed nowhere, and the record there stays as it was. Up to
    /// 0.2.0 the rename went by the name alone, and moved whatever was there.
    #[cfg(unix)]
    #[test]
    fn a_record_is_renamed_in_only_from_the_file_it_wrote() {
        let dir = std::env::temp_dir().join(format!("fennec-renamed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (tmp, to) = (dir.join("history.tmp"), dir.join("history"));
        let target = dir.join("elsewhere");
        fs::write(&target, b"another file").unwrap();
        fs::write(&to, b"the record").unwrap();
        for put in ["a link to a file", "a file"] {
            let mut f = fennec_core::fs::create_like(&tmp, &to).unwrap();
            f.write_all(b"the new record").unwrap();
            fs::remove_file(&tmp).unwrap();
            match put {
                "a link to a file" => std::os::unix::fs::symlink(&target, &tmp).unwrap(),
                _ => fs::write(&tmp, b"put there").unwrap(),
            }
            assert!(renamed(&f, &tmp, &to).is_err(), "{put} renamed in");
            assert_eq!(fs::read(&to).unwrap(), b"the record", "{put}");
            assert_eq!(fs::read(&target).unwrap(), b"another file", "{put}");
            fs::remove_file(&tmp).unwrap();
        }
        let mut f = fennec_core::fs::create_like(&tmp, &to).unwrap();
        f.write_all(b"the new record").unwrap();
        renamed(&f, &tmp, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"the new record");
        let _ = fs::remove_dir_all(&dir);
    }

    /// On Windows a record's side file another handle holds without
    /// `FILE_SHARE_DELETE` -- a scanner's on the image just written -- is
    /// renamed in once the handle goes: the rename is tried again for
    /// fennec-core's `REFUSED_FOR` (a second) before it is refused, the
    /// record there as it was. Mutation: std's rename alone refuses at
    /// once. That it is taken when the handle goes in the middle is
    /// fennec-core's `a_side_files_rename_refused_once_is_taken`.
    #[cfg(windows)]
    #[test]
    fn a_record_held_by_another_handle_is_tried_again() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("fennec-held-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (tmp, to) = (dir.join("image-7.tmp"), dir.join("image-7.fennec"));
        fs::write(&to, b"the record").unwrap();
        let mut f = fennec_core::fs::create_like(&tmp, &to).unwrap();
        f.write_all(b"the new record").unwrap();
        f.sync_all().unwrap();
        // FILE_SHARE_READ | FILE_SHARE_WRITE: no delete, so no rename.
        let holder = fs::OpenOptions::new()
            .read(true)
            .share_mode(0x3)
            .open(&tmp)
            .unwrap();
        let start = Instant::now();
        let e = renamed(&f, &tmp, &to).unwrap_err();
        assert!(
            start.elapsed() >= Duration::from_secs(1),
            "{e}: {:?}",
            start.elapsed()
        );
        // ERROR_SHARING_VIOLATION or ERROR_ACCESS_DENIED: a refusal.
        assert!(matches!(e.raw_os_error(), Some(32 | 5)), "{e}");
        assert_eq!(fs::read(&to).unwrap(), b"the record");
        drop(holder);
        renamed(&f, &tmp, &to).unwrap();
        assert_eq!(fs::read(&to).unwrap(), b"the new record");
        assert!(!tmp.exists());
        drop(f);
        let _ = fs::remove_dir_all(&dir);
    }

    /// Each verify restores into a directory of its own: a hundred held at
    /// once are a hundred, each made `0700`, and each removed whole, with
    /// what was written in it, once let go. A name there already is never
    /// taken: one made at it is refused rather than used.
    #[cfg(unix)]
    #[test]
    fn every_verify_restores_into_a_directory_of_its_own() {
        use std::os::unix::fs::PermissionsExt;
        let probes: Vec<Probe> = (0..100).map(|_| Probe::make().unwrap()).collect();
        let dirs: std::collections::HashSet<&PathBuf> = probes.iter().map(|p| &p.0).collect();
        assert_eq!(dirs.len(), 100);
        for p in &probes {
            let mode = fs::metadata(&p.0).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", p.0.display());
            fs::write(p.0.join("verify.fennec"), b"rows").unwrap();
        }
        let gone: Vec<PathBuf> = probes.iter().map(|p| p.0.clone()).collect();
        drop(probes);
        assert!(gone.iter().all(|d| !d.exists()), "a probe left behind");
        let taken = std::env::temp_dir().join(format!("fennec-taken-{}", std::process::id()));
        let _ = fs::remove_dir_all(&taken);
        fs::create_dir(&taken).unwrap();
        let refused = fennec_core::fs::create_dir_new(&taken).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::AlreadyExists);
        fs::remove_dir(&taken).unwrap();
    }

    /// The archives made in one parent before its sync are covered by it,
    /// and the ones after it are not: each archive's first `sync_dir` syncs
    /// the parent only where no sync since it was made has.
    #[test]
    fn one_sync_of_the_parent_covers_the_archives_made_before_it() {
        let root = std::env::temp_dir().join(format!("fennec-parent-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        let parent = Arc::default();
        let a = Archive::in_parent(root.join("a"), None, None, &parent).unwrap();
        let b = Archive::in_parent(root.join("b"), None, None, &parent).unwrap();
        a.sync_dir().unwrap();
        assert_eq!(*parent.synced.lock().unwrap(), 2, "a's sync covers b");
        assert_eq!(b.made.load(Ordering::SeqCst), 2);
        let c = Archive::in_parent(root.join("c"), None, None, &parent).unwrap();
        // b's own sync finds the parent synced since b was made, and syncs
        // only its own directory; c's syncs the parent again.
        b.sync_dir().unwrap();
        assert_eq!(*parent.synced.lock().unwrap(), 2);
        assert_eq!(b.made.load(Ordering::SeqCst), 0);
        c.sync_dir().unwrap();
        assert_eq!(*parent.synced.lock().unwrap(), 3);
        // An archive whose directory was there makes nothing to sync.
        let again = Archive::in_parent(root.join("a"), None, None, &parent).unwrap();
        assert_eq!(again.made.load(Ordering::SeqCst), 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// A seal the system's randomness refused fails the image's put and
    /// leaves no file behind: no `.tmp` a try, as `backup` leaves none.
    #[test]
    fn a_refused_seal_leaves_no_file() {
        let dir = std::env::temp_dir().join(format!("fennec-refused-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let archive = Archive::with_key(&dir, Some(key)).unwrap();
        let listed = || -> Vec<_> {
            fs::read_dir(&dir)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect()
        };
        fennec_http::crypto::without_randomness(|| {
            for seq in 1..=3 {
                assert!(archive.add_image(seq, b"an image").is_err());
            }
        });
        assert_eq!(listed(), Vec::<std::ffi::OsString>::new());
        archive.add_image(1, b"an image").unwrap();
        assert_eq!(archive.images().unwrap().len(), 1);
        assert_eq!(listed().len(), 1, "the image alone: {:?}", listed());
        let _ = fs::remove_dir_all(&dir);
    }

    /// The records a database appends, each write's: what its primary's
    /// feed would send an archiver.
    #[derive(Clone, Default)]
    struct Tap(std::sync::Arc<Mutex<Vec<Vec<u8>>>>);

    impl fennec_core::engine::Sink for Tap {
        fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }
        fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
            self.0.lock().unwrap().push(bytes.to_vec());
            Ok(())
        }
        fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
            Ok(())
        }
    }

    /// A primary in memory: each write's record, as a primary of this
    /// version sends it or, `plain`, as one from before checksums does.
    struct Source {
        db: fennec_core::engine::Database,
        tap: Tap,
    }

    impl Source {
        fn new() -> Source {
            let tap = Tap::default();
            let mut db = fennec_core::engine::Database::new();
            db.set_sink(Box::new(tap.clone()));
            Source { db, tap }
        }

        fn run(&mut self, sql: &str) -> Vec<u8> {
            self.db
                .execute(&fennec_ql::parse_one(sql).unwrap())
                .unwrap_or_else(|e| panic!("{sql}: {e}"));
            self.tap.0.lock().unwrap().pop().expect("a record")
        }

        fn image(&self, plain: bool) -> Vec<u8> {
            let image = self.db.snapshot();
            match plain {
                true => fennec_core::engine::plain_image(&image).unwrap(),
                false => image,
            }
        }
    }

    /// Takes `record` into the archive as the stream's next write, as a
    /// primary from before checksums sends it where `plain`.
    fn send(a: &Archive, w: &mut Writer, record: &[u8], plain: bool) -> io::Result<()> {
        let record = match plain {
            true => fennec_core::engine::plain_records(record).unwrap(),
            false => record.to_vec(),
        };
        a.take(w, w.at + 1, &[now_ms()], &record)
    }

    /// A restore cut in its rename -- the name gone and the restored file
    /// whole beside it, as a rename over a file halved leaves it, NTFS's
    /// over a file another handle holds or a classic one on FAT32 or a
    /// share -- is finished by the database's next open and said, every
    /// row there: the restore renames its file to `<file>.saving`, which
    /// the open knows, once it is done. A restore cut before that -- as it
    /// wrote, its file the image alone, which reads whole; or written whole,
    /// not yet renamed -- leaves `<file>.restoring`, which the open of the
    /// name gone refuses, nothing made; the restore run again writes it
    /// anew and is done. A `.saving` cut short is refused; one beside a
    /// file there, removed and said. From an archive and from a sealed
    /// backup (`unseal`) alike. Written at `.saving` from the start, a
    /// restore cut as it wrote was taken in as the database, "finished"
    /// (#782's review); at `<stem>.restoring` and `<stem>.tmp`, which no
    /// open looked at, the next open made an empty database beside it.
    #[test]
    fn a_restore_cut_in_its_rename_is_finished_by_the_next_open() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-cut-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        p.run("put notes {n: 1}");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        // A write after the image: the restore copies it after the image,
        // and a cut between the two leaves a file that reads whole.
        let mut w = a.writer().unwrap();
        let record = p.run("put notes {n: 2}");
        send(&a, &mut w, &record, false).unwrap();
        w.park().unwrap();
        let key = Key::from_hex(&"cd".repeat(32)).unwrap();
        let sealed = dir.join("backup.sealed");
        let image = p.image(false);
        fs::write(
            &sealed,
            seal::seal_whole(&key, &Binding::backup(), &image).unwrap(),
        )
        .unwrap();
        let rows = |db: &fennec_core::engine::Database| db.collection("notes").unwrap().store.len();
        // A name of its own each step: on Windows a name removed may stay
        // taken while a scanner holds it.
        for from in ["an archive", "a sealed backup"] {
            let out = |step: &str| dir.join(format!("{}-{step}.fennec", from.replace(' ', "-")));
            let restore = |out: &Path| match from {
                "an archive" => a.restore(out, Target::End).map(|_| ()),
                _ => unseal(&sealed, &key, out).map(|_| ()),
            };
            let cut = |out: &Path, point: &'static str| {
                CUT.with(|c| c.set(point));
                let e = restore(out).unwrap_err().to_string();
                assert!(e.contains(&format!("cut {point}")), "{from}, {point}: {e}");
                assert!(!out.exists(), "{from}, {point}: renamed");
            };

            cut(&out("cut"), "before the rename");
            let side = fennec_core::fs::beside(&out("cut"), "saving");
            assert!(!fennec_core::fs::beside(&out("cut"), "restoring").exists());
            let whole = fs::read(&side).unwrap_or_else(|e| panic!("{from}: {e}"));
            let db = fennec_core::fs::open(out("cut")).unwrap();
            assert_eq!(rows(&db), 2, "{from}: the rows");
            let said = db.swept_on_open();
            assert!(
                said.len() == 1 && said[0].taken && said[0].path == side,
                "{from}: {said:?}"
            );
            drop(db);

            for point in ["as it wrote", "before it was done"] {
                let at = out(&point.replace(' ', "-"));
                cut(&at, point);
                let restoring = fennec_core::fs::beside(&at, "restoring");
                let left = fs::read(&restoring).unwrap_or_else(|e| panic!("{from}, {point}: {e}"));
                assert!(!fennec_core::fs::beside(&at, "saving").exists());
                let e = fennec_core::fs::open(&at)
                    .map(|_| ())
                    .unwrap_err()
                    .to_string();
                assert!(
                    e.contains(&format!(
                        "{} ({} bytes): a restore's file, cut before it was done",
                        restoring.display(),
                        left.len()
                    )) && e.contains("run the restore again"),
                    "{from}, {point}: {e}"
                );
                assert!(!at.exists(), "{from}, {point}: a file made beside it");
                assert_eq!(fs::read(&restoring).unwrap(), left, "{from}, {point}");
                restore(&at).unwrap_or_else(|e| panic!("{from}, {point}, again: {e}"));
                assert!(!restoring.exists(), "{from}, {point}: left after");
                let db = fennec_core::fs::open(&at).unwrap();
                assert_eq!(rows(&db), 2, "{from}, {point}: the rows");
                assert!(db.swept_on_open().is_empty(), "{from}, {point}");
                drop(db);
            }

            cut(&out("part"), "before the rename");
            let side = fennec_core::fs::beside(&out("part"), "saving");
            fs::write(&side, &whole[..whole.len() / 2]).unwrap();
            let e = fennec_core::fs::open(out("part"))
                .map(|_| ())
                .unwrap_err()
                .to_string();
            assert!(e.contains(&side.display().to_string()), "{from}: {e}");
            assert!(!out("part").exists(), "{from}: a file made beside a part");

            restore(&out("there")).unwrap_or_else(|e| panic!("{from}: {e}"));
            let side = fennec_core::fs::beside(&out("there"), "saving");
            fs::write(&side, &whole).unwrap();
            let db = fennec_core::fs::open(out("there")).unwrap();
            assert_eq!(rows(&db), 2, "{from}: the file there");
            let said = db.swept_on_open();
            assert!(
                said.len() == 1 && !said[0].taken && said[0].path == side,
                "{from}: {said:?}"
            );
            assert!(!side.exists(), "{from}: left beside the file");
            drop(db);
        }

        // A restore that fails as it finds a change missing, as the review
        // built it: no cut, its file the image alone, which reads whole. The
        // change is in the segment as the plan reads it, and gone from it
        // as the copy does: missing as the plan reads, it is refused there,
        // before any file is begun
        // (`an_archiver_stopped_goes_on_and_one_behind_takes_an_image`).
        let first = a.segments().unwrap()[0];
        let plan = a.plan(Target::End).unwrap();
        fs::write(a.segment_path(first), b"").unwrap();
        let at = dir.join("a-change-missing.fennec");
        let e = a.restore_planned(&at, plan).unwrap_err().to_string();
        assert!(e.contains("lacks change"), "{e}");
        let e = fennec_core::fs::open(&at)
            .map(|_| ())
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("a restore's file, cut before it was done"),
            "{e}"
        );
        assert!(!at.exists(), "a file made beside a failed restore's");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A restore with `--force` over a move's frozen source that fails at
    /// its rename leaves the source frozen, at its node's next start too and
    /// whatever was compacted since it froze; one done takes the freeze with
    /// the file it was of. Put away with the identity, before the rename, the
    /// freeze was gone where the file stayed, and the source took writes its
    /// target lacked.
    #[test]
    fn a_restore_cut_over_a_frozen_source_leaves_it_frozen() {
        use fennec_http::tenants::Tenants;
        let dir = std::env::temp_dir().join(format!("fennec-archive-frozen-{}", fresh_id()));
        let node = dir.join("node");
        fs::create_dir_all(&node).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        let image = p.image(false);
        a.add_image(p.db.change_seq(), &image).unwrap();
        let key = Key::from_hex(&"cd".repeat(32)).unwrap();
        let sealed = dir.join("backup.sealed");
        fs::write(
            &sealed,
            seal::seal_whole(&key, &Binding::backup(), &image).unwrap(),
        )
        .unwrap();
        for from in ["archive", "backup"] {
            let reg = Tenants::new(&node).unwrap();
            let t = reg.create(from).unwrap();
            let run = |sql: &str| {
                let stmt = fennec_ql::parse_one(sql).unwrap();
                t.db.write().unwrap().execute(&stmt).unwrap();
            };
            run("create collection notes (n int)");
            run("put notes {n: 1}");
            reg.freeze_as(from, Some(0xa1)).unwrap();
            run("compact notes");
            drop(t);
            drop(reg);
            let out = node.join(format!("{from}.fennec"));
            let restore = || match from {
                "archive" => a.restore(&out, Target::End).map(|_| ()),
                _ => unseal(&sealed, &key, &out).map(|_| ()),
            };
            let frozen = || {
                let reg = Tenants::new(&node).unwrap();
                let t = reg.get(from).unwrap();
                t.is_frozen()
            };
            CUT.with(|c| c.set("before the rename"));
            restore().unwrap_err();
            assert!(frozen(), "{from}: a restore not done thawed it");
            restore().unwrap_or_else(|e| panic!("{from}: {e}"));
            assert!(!node.join(format!("{from}.frozen")).exists(), "{from}");
            assert!(!frozen(), "{from}: the restored file");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// A restore with `--force` over a database lets go of the file it
    /// replaced in steps (`fennec_core::fs::rename_over`), as a compact
    /// lets go of its: renamed over whole, its last close sent every
    /// block's discard at once. Asked through a watch on the file made
    /// while it still has its name (`fennec_core::fs::ReleaseWatch`): by
    /// its inode number, the record was erased as another test's file
    /// given the number was let go of, and this waited a minute and
    /// failed. A restore that hands nothing over fails at once.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_restore_over_a_file_lets_go_of_it_in_steps() {
        use std::os::unix::fs::MetadataExt;
        use std::time::{Duration, Instant};
        fennec_core::fs::release_in(Some(256 << 10), Some(Duration::from_millis(1)));
        let dir = std::env::temp_dir().join(format!("fennec-archive-over-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        p.run("put notes {n: 1}");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let out = dir.join("db.fennec");
        fs::write(&out, vec![7u8; 2 << 20]).unwrap();
        let ino = fs::metadata(&out).unwrap().ino();
        let watch = fennec_core::fs::ReleaseWatch::of(&fs::metadata(&out).unwrap());
        a.restore(&out, Target::End).unwrap();
        assert_ne!(fs::metadata(&out).unwrap().ino(), ino, "renamed over");
        // A build without debug assertions keeps no watch.
        let Some(w) = watch else {
            let _ = fs::remove_dir_all(&dir);
            return;
        };
        // Off the list (overlayfs, tmpfs), renamed over as it was: never
        // taken.
        let steps = fennec_core::fs::release_steps_on(&fs::File::open(&dir).unwrap());
        assert_eq!(w.handed(), steps, "handed over to be let go of in steps");
        if !steps {
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        let t = Instant::now();
        while w.released().is_none() {
            assert!(
                t.elapsed() < Duration::from_secs(60),
                "handed over, never let go of"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let (steps, _) = w.released().unwrap();
        assert!(steps > 4, "{steps} steps");
        let _ = fs::remove_dir_all(&dir);
    }

    /// The archive restored to `to`, opened: its change and its rows.
    fn restored_rows(a: &Archive, dir: &Path, to: Target) -> (u64, usize) {
        let out = dir.join(format!("restored-{}.fennec", fresh_id()));
        let r = a.restore(&out, to).unwrap();
        let db = fennec_core::fs::open(&out).unwrap();
        let n = db.collection("notes").map_or(0, |c| c.store.len());
        assert_eq!(db.change_seq(), r.seq);
        drop(db);
        fs::remove_file(&out).unwrap();
        (r.seq, n)
    }

    /// Every record the archive's segments hold carries a checksum.
    fn all_checked(a: &Archive) {
        for first in a.segments().unwrap() {
            let bytes = a.read_segment(&a.segment_path(first), first).unwrap().plain;
            let (list, end) = entries(&bytes, Damage::Judge).unwrap();
            assert_eq!(end, bytes.len());
            for (_, start, end, _) in list {
                let says = fennec_core::engine::checked_claim(&bytes[start..end], start);
                assert!(matches!(says, Some((true, _))), "{first}: {start}");
            }
        }
    }

    /// The plaintext lengths of a sealed file's frames, past a head naming
    /// no tenant.
    fn frame_lens(bytes: &[u8]) -> Vec<usize> {
        let (mut at, mut out) = (seal::START, Vec::new());
        while at + 4 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
            out.push(len);
            at += 4 + 12 + len + 16;
        }
        out
    }

    /// A batch of writes is sealed a frame at a time, [`seal::FRAME`] bytes
    /// at the most -- driven here at 256 -- each holding whole records, a
    /// record longer than a frame going in frames of its own. A crash
    /// between those leaves it cut short after whole frames: a verify
    /// counts it as the last segment's torn tail, and the archiver going on
    /// cuts it where it began and is sent it again. A batch was one frame
    /// whatever its size, its length a `u32` cast without a look.
    #[test]
    fn a_batch_goes_out_in_frames_of_whole_records() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-frames-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let a = Archive::with_key(dir.join("archive"), Some(key.clone())).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (t text)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        let small: Vec<Vec<u8>> = (0..8)
            .map(|i| p.run(&format!("put notes {{t: \"{i}\"}}")))
            .collect();
        let times = vec![now_ms(); small.len()];
        let at = w.at + 1;
        a.take_by(&mut w, at, &times, &small.concat(), 256).unwrap();
        let path = a.segment_path(a.segments().unwrap()[0]);
        let before = fs::metadata(&path).unwrap().len() as usize;
        let big = p.run(&format!("put notes {{t: \"{}\"}}", "x".repeat(700)));
        let at = w.at + 1;
        a.take_by(&mut w, at, &[now_ms()], &big, 256).unwrap();
        w.park().unwrap();
        let bytes = fs::read(&path).unwrap();
        let lens = frame_lens(&bytes);
        // The log's magic, the small batch in frames of whole records, the
        // long record alone in three.
        assert_eq!(lens[0], LOG_MAGIC.len());
        assert!(lens.iter().all(|&l| l <= 256), "{lens:?}");
        assert!(lens.len() > 4, "the small batch in more than one: {lens:?}");
        let opened = seal::open_appended(&key, &bytes).unwrap();
        let (list, end) = entries(&opened.plain, Damage::Judge).unwrap();
        assert_eq!((list.len(), end), (9, opened.plain.len()));
        let (_, start, stop, _) = list[8];
        let tail: usize = lens[lens.len() - 3..].iter().sum();
        assert_eq!(tail, 8 + stop - start, "the long record alone: {lens:?}");
        assert_eq!(restored_rows(&a, &dir, Target::End), (10, 9));

        // Cut after the long record's first frame, as a crash between its
        // frames leaves it: torn, and cut where it began.
        let cut = before + 16 + 256 + 16;
        fs::write(&path, &bytes[..cut]).unwrap();
        let v = a.verify().unwrap();
        assert_eq!((v.last, v.torn), (9, cut - before));
        let mut w = a.writer().unwrap();
        assert_eq!(w.at, 9);
        assert_eq!(fs::metadata(&path).unwrap().len() as usize, before);
        a.take_by(&mut w, 10, &[now_ms()], &big, 256).unwrap();
        w.park().unwrap();
        let v = a.verify().unwrap();
        assert_eq!((v.last, v.torn), (10, 0));
        assert_eq!(restored_rows(&a, &dir, Target::End), (10, 9));
        let _ = fs::remove_dir_all(&dir);
    }

    /// An archiver of this version following a primary from before
    /// checksums -- the first in a rolling upgrade, archivers first -- or
    /// a replica from before promoted: the plain records it is sent are
    /// framed as this version frames one, so its first consolidation's
    /// image, checked, is followed by checked records, and a restore, a
    /// verify and every consolidation after it read every write. Kept as
    /// they came, a checked image then plain records opened at the image's
    /// end, two writes short, and every restore, verify and consolidation
    /// after was refused, the primary upgraded or not.
    #[test]
    fn an_archiver_following_a_primary_from_before_checksums_restores_it_whole() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-plain-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        p.run("put notes {n: 1}");
        // The image a primary from before sends with its hello.
        a.add_image(p.db.change_seq(), &p.image(true)).unwrap();
        let mut w = a.writer().unwrap();
        for n in 2..4 {
            send(&a, &mut w, &p.run(&format!("put notes {{n: {n}}}")), true).unwrap();
        }
        assert_eq!(a.consolidate().unwrap(), Some(4));
        let image = a.images().unwrap().last().copied().unwrap();
        let bytes = fs::read(a.image_path(image.0, image.1)).unwrap();
        fennec_core::engine::check_records(&bytes).unwrap();
        assert_ne!(
            fennec_core::engine::plain_image(&bytes).unwrap(),
            bytes,
            "the consolidated image is this version's, checked"
        );
        for n in 4..6 {
            send(&a, &mut w, &p.run(&format!("put notes {{n: {n}}}")), true).unwrap();
        }
        all_checked(&a);
        assert_eq!(restored_rows(&a, &dir, Target::End), (6, 5));
        assert_eq!(restored_rows(&a, &dir, Target::Change(5)), (5, 4));
        let v = a.verify().unwrap();
        assert_eq!((v.last, v.torn), (6, 0));
        // A second consolidation reads the first's image and the writes
        // after it, and a third after the primary is upgraded and a
        // replica from before promoted after it, each followed over a
        // stream of its own.
        assert_eq!(a.consolidate().unwrap(), Some(6));
        for (n, plain) in [(6, false), (7, true)] {
            w.park().unwrap();
            w = a.writer().unwrap();
            send(&a, &mut w, &p.run(&format!("put notes {{n: {n}}}")), plain).unwrap();
        }
        assert_eq!(a.consolidate().unwrap(), Some(8));
        all_checked(&a);
        assert_eq!(restored_rows(&a, &dir, Target::End), (8, 7));
        assert_eq!(a.verify().unwrap().last, 8);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A primary of this version, then a replica from before promoted in
    /// its place, the archive going on in the same history: checked records,
    /// then plain ones -- each framed as this version frames one -- and an
    /// image of the promoted replica's, as a version before wrote one, with
    /// plain records after it. Every restore, verify and consolidation
    /// reads every write.
    #[test]
    fn an_image_from_a_promoted_replica_from_before_checksums_restores() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-promoted-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        for n in 0..3 {
            send(&a, &mut w, &p.run(&format!("put notes {{n: {n}}}")), false).unwrap();
        }
        // Promoted: the replica from before writes plain records, followed
        // over a stream of its own.
        w.park().unwrap();
        let mut w = a.writer().unwrap();
        for n in 3..5 {
            send(&a, &mut w, &p.run(&format!("put notes {{n: {n}}}")), true).unwrap();
        }
        assert_eq!(restored_rows(&a, &dir, Target::End), (6, 5));
        a.add_image(p.db.change_seq(), &p.image(true)).unwrap();
        for n in 5..7 {
            send(&a, &mut w, &p.run(&format!("put notes {{n: {n}}}")), true).unwrap();
        }
        all_checked(&a);
        assert_eq!(restored_rows(&a, &dir, Target::End), (8, 7));
        assert_eq!(restored_rows(&a, &dir, Target::Change(4)), (4, 3));
        assert_eq!(a.verify().unwrap().last, 8);
        assert_eq!(a.consolidate().unwrap(), Some(8));
        send(&a, &mut w, &p.run("put notes {n: 7}"), true).unwrap();
        assert_eq!(a.consolidate().unwrap(), Some(9));
        assert_eq!(restored_rows(&a, &dir, Target::End), (9, 8));
        assert_eq!(a.verify().unwrap().last, 9);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A record the primary sent that fails its checksum is not taken:
    /// framed anew with its claim, it would read as whole. Nor is one with
    /// none after ones with on the same stream -- a checked record whose
    /// high bit flipped, its claim and sum read as its body's end. Each is
    /// damage, a node's archiver passing over its tenant alone.
    #[test]
    fn a_record_failing_its_checksum_is_not_taken() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-failing-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        let mut record = p.run("put notes {n: 1}");
        let at = record.len() - 6;
        record[at] ^= 1;
        let e = send(&a, &mut w, &record, false).unwrap_err();
        assert!(e.to_string().contains("fails its checksum"), "{e}");
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert_eq!(w.at, 1);
        record[at] ^= 1;
        send(&a, &mut w, &record, false).unwrap();
        let mut flipped = p.run("put notes {n: 2}");
        flipped[0] &= !0x80;
        let e = send(&a, &mut w, &flipped, false).unwrap_err();
        assert!(e.to_string().contains("carries no checksum"), "{e}");
        assert_eq!(e.kind(), io::ErrorKind::InvalidData);
        assert_eq!(w.at, 2);
        let _ = fs::remove_dir_all(&dir);
    }

    /// A segment's records claim how far the segment was synced as each
    /// was appended: a power cut's hole in what the archiver had not synced
    /// yet, whole records after it, is cut by a reader -- a restore, a
    /// verify -- as the archiver going on cuts it, where a reader judging
    /// by any whole record refused it until the archiver started again.
    /// One in what a sync had covered before a record after it was
    /// appended is refused.
    #[test]
    fn a_reader_cuts_a_hole_in_what_the_archiver_had_not_synced() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-hole-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (t text)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        send(&a, &mut w, &p.run("put notes {t: 'a'}"), false).unwrap();
        // No sync until the test makes one: the one a take makes once
        // `SYNC_EVERY` passed held off, the clock set ahead.
        w.segment.as_mut().unwrap().synced = Instant::now() + Duration::from_secs(3600);
        let long = format!("put notes {{t: '{}'}}", "x".repeat(6000));
        let mut heads = Vec::new();
        for _ in 0..4 {
            heads.push(w.segment.as_ref().unwrap().len + 8);
            send(&a, &mut w, &p.run(&long), false).unwrap();
        }
        let path = w.segment.as_ref().unwrap().path.clone();
        assert!(w.segment.as_ref().unwrap().durable < heads[1]);
        let unsynced = fs::read(&path).unwrap();
        w.sync().unwrap();
        send(&a, &mut w, &p.run(&long), false).unwrap();
        let synced = fs::read(&path).unwrap();
        drop(w);
        let hole = heads[1] + 1000..heads[1] + 1000 + 4096;
        // A page of the second long record lost: the records after it claim
        // nothing synced past it, and a restore takes the writes before it.
        let mut holed = unsynced.clone();
        holed[hole.clone()].fill(0);
        fs::write(&path, &holed).unwrap();
        assert_eq!(restored_rows(&a, &dir, Target::End), (3, 2));
        let v = a.verify().unwrap();
        assert_eq!((v.last, v.torn), (3, holed.len() - (heads[1] - 8)));
        // The same page, with a record after it appended once the segment
        // was synced past it: refused.
        let mut holed = synced.clone();
        holed[hole].fill(0);
        fs::write(&path, &holed).unwrap();
        let e = a.verify().unwrap_err();
        let says = format!(
            "the record at {} is damaged, and the whole record at {} says the segment was \
             synced past it",
            heads[1],
            unsynced.len() + 8
        );
        assert!(e.to_string().contains(&says), "{e}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// A segment whose last record -- 4 MiB of vectors' `f32`s -- a crash
    /// cut short ends there: a torn tail, nothing of it looked at, where a
    /// look for a whole record after it, a byte at a time, refused a
    /// segment ending in 256 KiB of them. Damage before a whole record is
    /// refused, a lost page inside the vectors and a lost head before them
    /// alike; the same page in the last record, nothing after it, is the
    /// segment's end.
    #[test]
    fn a_large_record_cut_short_ends_a_segment() {
        let mut seed = 7u64;
        let vectors: Vec<u8> = (0..1 << 20)
            .flat_map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let x = ((seed >> 33) as f64 / (1u64 << 31) as f64) as f32 * 2.0 - 1.0;
                x.to_le_bytes()
            })
            .collect();
        let time = 1_762_000_000_000u64.to_le_bytes();
        let small = fennec_core::engine::record(3, 1, b"a write");
        let mut seg = LOG_MAGIC.to_vec();
        seg.extend_from_slice(&time);
        seg.extend_from_slice(&small);
        let big = seg.len() + 8;
        seg.extend_from_slice(&time);
        seg.extend_from_slice(&fennec_core::engine::record(3, 1, &vectors));
        let whole = seg.len();
        for damage in [Damage::Judge, Damage::Cut] {
            for cut in [big + 2, big + (1 << 20), big + (3 << 20), whole - 1] {
                let (list, end) = entries(&seg[..cut], damage).unwrap();
                assert_eq!((list.len(), end), (1, big - 8), "cut at {cut}");
            }
        }
        let mut lost = seg.clone();
        lost[big + (1 << 20)..big + (1 << 20) + 4096].fill(0);
        let (list, end) = entries(&lost, Damage::Judge).unwrap();
        assert_eq!((list.len(), end), (1, big - 8));
        // A whole record after them, appended once the segment was synced
        // to its start: it says the damage was on the disk, refused. One
        // appended with nothing synced says nothing, and the damage is a
        // power cut's hole in what the archiver had not synced: cut.
        let after = seg.len() + 8;
        let mut unsynced = seg.clone();
        seg.extend_from_slice(&time);
        seg.extend_from_slice(&fennec_core::engine::record_claiming(
            3,
            1,
            b"a write",
            after as u64,
            after as u64,
        ));
        unsynced.extend_from_slice(&time);
        unsynced.extend_from_slice(&small);
        let says = format!(
            "the record at {big} is damaged, and the whole record at {after} says the segment \
             was synced past it"
        );
        for (what, at) in [("a page inside", big + (1 << 20)), ("its head", big)] {
            let mut bad = seg.clone();
            bad[at..at + 4096].fill(0);
            let e = entries(&bad, Damage::Judge).unwrap_err();
            assert!(e.to_string().contains(&says), "{what}: {e}");
            let (list, end) = entries(&bad, Damage::Cut).unwrap();
            assert_eq!((list.len(), end), (1, big - 8), "{what}");
            let mut bad = unsynced.clone();
            bad[at..at + 4096].fill(0);
            for damage in [Damage::Judge, Damage::Cut] {
                let (list, end) = entries(&bad, damage).unwrap();
                assert_eq!((list.len(), end), (1, big - 8), "{what}, unsynced");
            }
        }
    }

    /// A segment's last record naming a collection no create gives, whole
    /// by its sum, is no crash's leaving: a reader takes it as the record
    /// it is -- a restore refuses it as it applies it, as an open refuses
    /// it -- where read through `record_at`, which refuses the id, it was
    /// judged as a record of no sum and cut as a power cut's hole (the fuzz
    /// fix's second review; a version before took it). Its sum failing, it
    /// is damage as any record's is, and nothing after it, cut.
    #[test]
    fn a_record_naming_a_collection_no_create_gives_is_taken_whole_and_cut_torn() {
        let time = 1_762_000_000_000u64.to_le_bytes();
        let mut seg = LOG_MAGIC.to_vec();
        seg.extend_from_slice(&time);
        seg.extend_from_slice(&fennec_core::engine::record(3, 1, b"a write"));
        let at = seg.len();
        seg.extend_from_slice(&time);
        seg.extend_from_slice(&fennec_core::engine::record(3, u32::MAX, b""));
        for damage in [Damage::Judge, Damage::Cut] {
            let (list, end) = entries(&seg, damage).unwrap();
            assert_eq!((list.len(), end), (2, seg.len()));
            let mut torn = seg.clone();
            *torn.last_mut().unwrap() ^= 1;
            let (list, end) = entries(&torn, damage).unwrap();
            assert_eq!((list.len(), end), (1, at));
        }
    }

    /// The times of every write the archive holds, in order.
    fn times(a: &Archive) -> Vec<u64> {
        let mut out = Vec::new();
        for first in a.segments().unwrap() {
            let bytes = a.read_segment(&a.segment_path(first), first).unwrap().plain;
            let (list, _) = entries(&bytes, Damage::Judge).unwrap();
            out.extend(list.iter().map(|e| e.0));
        }
        out
    }

    /// An archive's times run in order. A copy's writes carry its
    /// primary's times and, once it is promoted, its own clock's: a copy
    /// whose clock is behind its old primary's sent writes timed before
    /// the ones before them, as a clock set back does. Each is archived at
    /// the latest time before it -- an archiver started again reads that
    /// from its last segment -- so a restore to a moment cuts where it cut
    /// with the times as they came, at the first write appended after it,
    /// and `prune`, reading the images' times as in order, keeps what a
    /// restore within its window needs. With the times as they came, it let
    /// go of the image a restore inside its window starts from, and that
    /// restore answered another change after the prune than before it.
    #[test]
    fn an_archives_times_run_in_order_across_a_clock_behind() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-behind-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let t = now_ms() + 60_000;
        let mut w = a.writer().unwrap();
        let mut put = |w: &mut Writer, n: u64, time: u64| {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            a.take(w, w.at + 1, &[time], &record).unwrap();
        };
        // The old primary's writes, then the promoted copy's, its clock
        // 150 ms behind.
        for (n, time) in [(1, t + 100), (2, t + 200), (3, t + 300)] {
            put(&mut w, n, time);
        }
        assert_eq!(a.consolidate().unwrap(), Some(4));
        for (n, time) in [(4, t + 150), (5, t + 160), (6, t + 170)] {
            put(&mut w, n, time);
        }
        assert_eq!(a.consolidate().unwrap(), Some(7));
        // Started again, the archiver goes on from the latest time.
        w.park().unwrap();
        let mut w = a.writer().unwrap();
        put(&mut w, 7, t + 175);
        assert_eq!(
            times(&a),
            [100, 200, 300, 300, 300, 300, 300].map(|d| t + d)
        );
        let images: Vec<u64> = a.images().unwrap().iter().map(|i| i.1).collect();
        assert_eq!(images[1..], [t + 300, t + 300]);

        // Before the moment the old primary's last write was appended at:
        // the two before it.
        let to = Target::Time(t + 250);
        assert_eq!(restored_rows(&a, &dir, to), (3, 2));
        a.prune(1_000, t + 1_180).unwrap();
        assert_eq!(restored_rows(&a, &dir, to), (3, 2));
        assert_eq!(restored_rows(&a, &dir, Target::End), (8, 7));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The image a hello brings is timed no earlier than the latest write
    /// the archive holds. Timed by the archiver's clock alone, behind the
    /// writes' as an archive of a primary whose clock runs ahead is, it was
    /// dated before writes it follows: `prune` took it for the base of a
    /// window whose writes it is after, let go of the image a restore inside
    /// the window starts from, and that restore found no image to start
    /// from.
    #[test]
    fn a_hellos_image_is_not_dated_before_the_writes_the_archive_holds() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-hello-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let a = Archive::new(dir.join("archive")).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        // The primary's clock a minute ahead of the archiver's.
        let t = now_ms() + 60_000;
        let mut w = a.writer().unwrap();
        for (n, d) in [(1, 100), (2, 200), (3, 300)] {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            let next = w.at + 1;
            a.take(&mut w, next, &[t + d], &record).unwrap();
        }
        // The archiver connects again, the primary written on past what it
        // keeps: an image.
        p.run("put notes {n: 4}");
        let seq = p.db.change_seq();
        let lineage = p.db.history().lineage.clone();
        let took = a.hello(&mut w, Some(&p.image(false)), seq, lineage);
        assert_eq!(took.unwrap(), Took::Went);
        let image = a.images().unwrap().last().copied().unwrap();
        assert_eq!(image, (seq, t + 300));

        let to = Target::Time(t + 250);
        assert_eq!(restored_rows(&a, &dir, to), (3, 2));
        a.prune(1_000, t + 1_250).unwrap();
        assert_eq!(restored_rows(&a, &dir, to), (3, 2));
        assert_eq!(restored_rows(&a, &dir, Target::End), (seq, 4));
        let _ = fs::remove_dir_all(&dir);
    }

    /// `plain` sealed as an archiver before version 3 sealed a file:
    /// version 2, under the key itself, of id `id` -- whole, its last frame
    /// flagged as the last, or appended.
    fn sealed_v2(key: &Key, id: u8, plain: &[u8], whole: bool) -> Vec<u8> {
        let id = [id; 16];
        let mut out = [&seal::MAGIC_V2[..], &id].concat();
        let mut frames = Frames::v2(key, id);
        let chunks: Vec<&[u8]> = plain.chunks(seal::FRAME).collect();
        for (i, c) in chunks.iter().enumerate() {
            frames
                .seal(whole && i + 1 == chunks.len(), c, &mut out)
                .unwrap();
        }
        out
    }

    /// `dir`'s sealed files as an archiver before version 3 left them,
    /// each of an id of its own: an image and the history whole, a
    /// segment's frames appended.
    fn made_older(key: &Key, dir: &Path) {
        for (n, e) in fs::read_dir(dir).unwrap().enumerate() {
            let path = e.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            if !seal::is_sealed(&bytes) {
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let whole = segment_name(&name).is_none();
            let plain = match whole {
                true => seal::open_whole(key, &bytes).unwrap().0,
                false => seal::open_appended(key, &bytes).unwrap().plain,
            };
            fs::write(&path, sealed_v2(key, n as u8 + 1, &plain, whole)).unwrap();
        }
    }

    /// Whether any file of `dir` is sealed in this version.
    fn holds_newer(dir: &Path) -> bool {
        fs::read_dir(dir)
            .unwrap()
            .any(|e| seal::bound_in(&fs::read(e.unwrap().path()).unwrap()).is_some())
    }

    /// 1.0's second review of version 3 read an upgrade as able to leave an
    /// older segment holding writes past a line's first image of version 3
    /// -- a primary behind its archive sending an image of an earlier change
    /// at the first hello after it -- whose refusal then blamed a file put
    /// there. No hello does: an image of a change before the archive's end
    /// is on no history leading from it, whatever its lineage says
    /// (`History::continues`), so it is not taken (`Took::Diverged`) -- one
    /// database's archiver stops, a node's moves the line aside -- and the
    /// older line is left as it was, nothing of version 3 in it, reading
    /// whole. An image of its end is taken, the older segment read before
    /// it, and the writes after it go on.
    #[test]
    fn a_hello_behind_an_older_line_leaves_it_as_it_was() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-behind-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let path = dir.join("archive");
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        // A history of its own, as a primary with replicas has: under the
        // root's, no hello at a change but 0 leads from an archive's.
        p.db.fork(0xfeed).unwrap();
        let mut w = a.writer().unwrap();
        let lineage = p.db.history().lineage.clone();
        let (seq, image) = (p.db.change_seq(), p.image(false));
        assert_eq!(
            a.hello(&mut w, Some(&image), seq, lineage.clone()).unwrap(),
            Took::Went
        );
        let record = p.run("put notes {n: 0}");
        send(&a, &mut w, &record, false).unwrap();
        let (behind, early) = (p.db.change_seq(), p.image(false));
        for n in 1..4 {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            send(&a, &mut w, &record, false).unwrap();
        }
        w.park().unwrap();
        let end = p.db.change_seq();
        made_older(&key, &path);
        assert!(!holds_newer(&path));

        // The primary behind the line's end, on its own history.
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut w = a.writer().unwrap();
        assert_eq!(w.at, end);
        let took = a.hello(&mut w, Some(&early), behind, lineage.clone());
        assert_eq!(took.unwrap(), Took::Diverged);
        assert!(!holds_newer(&path), "nothing of version 3 written");
        assert_eq!(a.verify().unwrap().last, end);
        assert_eq!(restored_rows(&a, &dir, Target::End), (end, 4));

        // At its end: taken, and the older segment, ending there, read
        // before it.
        let took = a.hello(&mut w, Some(&p.image(false)), end, lineage);
        assert_eq!(took.unwrap(), Took::Went);
        let record = p.run("put notes {n: 4}");
        send(&a, &mut w, &record, false).unwrap();
        w.park().unwrap();
        assert!(holds_newer(&path));
        let a = Archive::with_key(&path, Some(key)).unwrap();
        assert_eq!(a.verify().unwrap().last, end + 1);
        assert_eq!(
            restored_rows(&a, &dir, Target::Change(end - 1)),
            (end - 1, 3)
        );
        assert_eq!(restored_rows(&a, &dir, Target::End), (end + 1, 5));
        let _ = fs::remove_dir_all(&dir);
    }

    /// The line's first file of version 3 an upgraded archiver writes is an
    /// image of its end, sealed before its first segment of version 3
    /// (`Archive::seal_before_version`): a first segment left an older
    /// image of the change before it, put in under a later time, before it
    /// in the archive's order, the base of every restore past the upgrade.
    /// An older image at that change under a later time is refused, by
    /// name and with the way out; one of an earlier change is read before
    /// the upgrade's image alone, never the base of a restore past it. A
    /// crash that left the first segment of version 3, holding no write,
    /// and not that image, has the image sealed when the archiver goes on.
    #[test]
    fn an_upgraded_line_goes_on_from_an_image_of_its_end() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-upgraded-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let path = dir.join("archive");
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        for n in 0..3 {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            send(&a, &mut w, &record, false).unwrap();
        }
        w.park().unwrap();
        let upgraded = p.db.change_seq();
        made_older(&key, &path);

        // A crash after the upgraded archiver began its first segment and
        // before its image's name was durable: the segment, holding no
        // write, is removed as the archiver goes on, and the image sealed.
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let first = upgraded + 1;
        let mut head = Vec::new();
        let binding = a.binding(Role::Segment, first, 0).unwrap();
        let mut frames = seal::begin(&key, &binding, &mut head).unwrap();
        frames.seal(false, LOG_MAGIC, &mut head).unwrap();
        fs::write(a.segment_path(first), &head).unwrap();
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut w = a.writer().unwrap();
        assert!(a.segments().unwrap().iter().all(|&s| s < first));
        for n in 3..5 {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            send(&a, &mut w, &record, false).unwrap();
        }
        w.park().unwrap();
        let images: Vec<_> = a.images().unwrap();
        let newer: Vec<_> = images
            .iter()
            .filter(|&&(c, t)| seal::bound_in(&fs::read(a.image_path(c, t)).unwrap()).is_some())
            .collect();
        assert_eq!(newer.len(), 1, "{images:?}");
        let (at, taken) = *newer[0];
        assert_eq!(at, upgraded);
        assert!(images.iter().all(|&i| i <= (at, taken)));

        // Another database's images, sealed before version 3: of the
        // upgrade's change under a later time, and of the change before it.
        let mut q = Source::new();
        q.run("create collection notes (n int)");
        while q.db.change_seq() < upgraded - 1 {
            q.run("put notes {n: 100}");
        }
        let earlier = q.image(false);
        q.run("put notes {n: 100}");
        let forged = |change: u64, image: &[u8]| {
            let p = a.image_path(change, 9_999_999_999_999);
            fs::write(&p, sealed_v2(&key, 0x77, image, true)).unwrap();
            p
        };
        let put = forged(upgraded, &q.image(false));
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let out = dir.join("late.fennec");
        let e = a.restore(&out, Target::End).unwrap_err().to_string();
        assert!(
            e.contains(&put.display().to_string())
                && e.contains("sealed before version 3, at or past its image of change")
                && e.contains("Move it out of the archive's directory"),
            "{e}"
        );
        fs::remove_file(&put).unwrap();
        let put = forged(upgraded - 1, &earlier);
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        assert_eq!(restored_rows(&a, &dir, Target::End), (upgraded + 2, 5));
        assert_eq!(
            restored_rows(&a, &dir, Target::Change(upgraded)),
            (upgraded, 3)
        );
        assert_eq!(a.verify().unwrap().last, upgraded + 2);
        fs::remove_file(&put).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    /// An upgraded line whose end does not restore is refused as damaged
    /// (`InvalidData`) before anything of version 3 is written, naming what
    /// to do: one database's archiver stops on it, a node's passes over
    /// that tenant alone, where `take` refusing it as any other error had
    /// the stream made again, and the end assembled again, every few
    /// seconds.
    #[test]
    fn an_upgraded_line_whose_end_does_not_restore_is_refused_as_damaged() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-damaged-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let path = dir.join("archive");
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        for n in 0..3 {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            send(&a, &mut w, &record, false).unwrap();
        }
        w.park().unwrap();
        made_older(&key, &path);
        // Its segment's writes named three changes later: changes 2 to 4
        // are in no file.
        fs::rename(a.segment_path(2), a.segment_path(5)).unwrap();
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let w = a.writer().unwrap();
        let e = a.seal_before_version(w.at, w.latest, w.images).unwrap_err();
        let said = e.to_string();
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{said}");
        assert!(
            said.contains("its end, change 7, does not restore")
                && said.contains("lacks change 2")
                && said.ends_with(
                    "Put right what `fennec verify` refuses in it, or begin a new line, keeping \
                     this one for restores to earlier moments: archive into a new directory"
                ),
            "{said}"
        );
        // A node's tenant's line: the way out is a line moved aside, which
        // the node's archiver begins anew from the node's image.
        let a = Archive::of_tenant(&path, Some(key), "acme").unwrap();
        let said = a.seal_end().unwrap_err().to_string();
        assert!(
            said.ends_with(
                "keeping this one for restores to earlier moments: with the archiver stopped, \
                 move this directory aside as `acme.<any name>` beside it, and the archiver \
                 begins the new line with the node's image"
            ),
            "{said}"
        );
        assert!(!holds_newer(&path));
        let _ = fs::remove_dir_all(&dir);
    }

    /// What the image an upgrade goes on from costs: a line sealed before
    /// version 3 holding `FENNEC_UPGRADE_MB` of notes (256 by default, a
    /// KiB each), a sixteenth of them written after its last image, its
    /// image of the end assembled, opened, imaged and sealed as
    /// `seal_before_version` does, three times, the image taken out between.
    /// Run by hand, in a release build: `cargo test --release -p fennec-http
    /// --lib upgrade_image_cost -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn upgrade_image_cost() {
        let mb: u64 = std::env::var("FENNEC_UPGRADE_MB")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(256);
        let dir = std::env::temp_dir().join(format!("fennec-archive-cost-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let path = dir.join("archive");
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (title text, n int @hash)");
        let notes = mb << 10;
        let note = |i: u64| {
            let words: String = (0..100).map(|k| format!("{:09x} ", i * 101 + k)).collect();
            format!("put notes {{title: \"{words}\", n: {i}}}")
        };
        let after = notes / 16;
        for i in 0..notes - after {
            p.run(&note(i));
        }
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        for i in notes - after..notes {
            let record = p.run(&note(i));
            send(&a, &mut w, &record, false).unwrap();
        }
        w.park().unwrap();
        let end = p.db.change_seq();
        drop(p);
        made_older(&key, &path);
        for round in 0..3 {
            let a = Archive::with_key(&path, Some(key.clone())).unwrap();
            let w = a.writer().unwrap();
            let t = Instant::now();
            a.seal_before_version(w.at, w.latest, w.images).unwrap();
            let took = t.elapsed().as_secs_f64();
            let (c, time) = *a.images().unwrap().last().unwrap();
            assert_eq!(c, end);
            let image = a.image_path(c, time);
            let bytes = fs::metadata(&image).unwrap().len() as f64;
            eprintln!(
                "round {round}: an image of {:.1} MB ({} notes, {after} of them in a segment) \
                 sealed in {took:.2} s, {:.2} s a GB",
                bytes / 1e6,
                notes,
                took / (bytes / 1e9)
            );
            fs::remove_file(&image).unwrap();
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// The upgrade's image stands as the line's first file of version 3
    /// only once it is in its place (`Archive::landed`). Noted as it was
    /// bound, a write of it that failed -- a full disk, on Windows a side
    /// file a scanner held -- left the archiver, going on on the same
    /// archive as `follow` does, sealing no image and beginning the line
    /// with a segment, and after a restart every older image was refused:
    /// no restore past the upgrade had a base (1.0's third review of
    /// version 3). The failure is a directory in the side file's place,
    /// the image's name known by its time: its last write's, a clock's
    /// ahead.
    #[test]
    fn an_upgrades_image_that_failed_to_write_is_sealed_as_the_archiver_goes_on() {
        let dir = std::env::temp_dir().join(format!("fennec-archive-unwritten-{}", fresh_id()));
        fs::create_dir_all(&dir).unwrap();
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        let path = dir.join("archive");
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let mut p = Source::new();
        p.run("create collection notes (n int)");
        a.add_image(p.db.change_seq(), &p.image(false)).unwrap();
        let mut w = a.writer().unwrap();
        const AHEAD: u64 = 9_999_999_999_000;
        for n in 0..3 {
            let record = p.run(&format!("put notes {{n: {n}}}"));
            let (next, time) = (w.at + 1, if n == 2 { AHEAD } else { now_ms() });
            a.take(&mut w, next, &[time], &record).unwrap();
        }
        w.park().unwrap();
        let upgraded = p.db.change_seq();
        made_older(&key, &path);

        // The upgraded archiver, the image's side file not to be made.
        let a = Archive::with_key(&path, Some(key.clone())).unwrap();
        let w = a.writer().unwrap();
        assert_eq!((w.at, w.latest), (upgraded, AHEAD));
        let side = a.image_path(upgraded, AHEAD).with_extension("tmp");
        fs::create_dir(&side).unwrap();
        let e = a.seal_before_version(w.at, w.latest, w.images).unwrap_err();
        assert_ne!(e.kind(), io::ErrorKind::InvalidData, "{e}");
        fs::remove_dir(&side).unwrap();
        assert!(!holds_newer(&path));

        // Its stream made again on the same archive: the image sealed, and
        // the write after it in a segment of version 3.
        let mut w = a.writer().unwrap();
        a.seal_before_version(w.at, w.latest, w.images).unwrap();
        let record = p.run("put notes {n: 3}");
        send(&a, &mut w, &record, false).unwrap();
        w.park().unwrap();

        // Started again: a restore to the end starts from that image.
        let a = Archive::with_key(&path, Some(key)).unwrap();
        let out = dir.join("end.fennec");
        let restored = a.restore(&out, Target::End).map(|r| (r.seq, r.image));
        assert_eq!(
            restored.map_err(|e| e.to_string()),
            Ok((upgraded + 1, upgraded))
        );
        assert_eq!(restored_rows(&a, &dir, Target::End), (upgraded + 1, 4));
        assert_eq!(a.verify().unwrap().last, upgraded + 1);
        let mut bound: Vec<(Role, u64)> = fs::read_dir(&path)
            .unwrap()
            .filter_map(|e| seal::bound_in(&fs::read(e.unwrap().path()).unwrap()))
            .filter(|b| matches!(b.role, Role::Image | Role::Segment))
            .map(|b| (b.role, b.change))
            .collect();
        bound.sort_by_key(|b| b.1);
        assert_eq!(
            bound,
            vec![(Role::Image, upgraded), (Role::Segment, upgraded + 1)]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
