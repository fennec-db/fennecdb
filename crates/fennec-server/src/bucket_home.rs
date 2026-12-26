//! `fennec-server --archive-to s3://…` and `--restore-from s3://…`: a
//! server whose home is a bucket
//! (docs/design/durability.md#a-server-whose-home-is-a-bucket).
//!
//! On a platform whose disk resets the file is gone at every start, and two
//! containers started from one bucket share no `<file>.lock`. So the line
//! in the bucket (`fennec_archive::bucket_line`) is the database's home: the
//! server claims a generation of it before it opens its file -- restoring
//! the line as it stands first, as a reader, while a live holder goes on
//! writing, then asking that holder to hand over and applying only what was
//! put since ([`start`]) -- ships its own stream into it as segments put
//! whole ([`Shipping`]), and answers only under its generation's lease: the
//! engine refuses a write past the fence's end as a block lands
//! (`Database::set_fence`), and the HTTP layer asks again as a request is
//! let in and as its answer goes out ([`fennec_http::Home`]). Past the lease
//! an unmarked read is refused too, since another generation may be taking
//! writes; a read marked `Fennec-Read: replica` is answered from the file.
//!
//! A want from a newer server, and the one shutdown, hand the line over:
//! writes closed, the last segment put, the generation's `.end` written
//! ([`watch`], [`stop_home`]). After a handover the old holder watches for
//! the next claim and takes the line back where none comes.

use crate::archive_self::{own_stream, Cuts};
use crate::exit::Code;
use fennec_archive::archive::{Archive, Restoring, Target};
use fennec_archive::bucket_line::fence::{Fence, How, Options, Status};
use fennec_archive::bucket_line::names::{self, Name};
use fennec_archive::bucket_line::read::{self, Selected, View};
use fennec_archive::bucket_line::records::{End, Kind, Start};
use fennec_archive::bucket_line::root::SETTLED;
use fennec_archive::bucket_line::writer::{self, LineWriter, Resweep};
use fennec_archive::bucket_line::{Line, Timings, PLAIN_MOST};
use fennec_archive::seal::Key;
use fennec_core::engine::Database;
use fennec_core::history::History;
use fennec_http::objects::Objects;
use fennec_http::replication::{Asking, Feed, Message};
use fennec_http::{Home, HomeFigures};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// `--archive-every`'s default: Litestream's own for its sync interval, a
/// PUT a second at most while writes come.
pub const ARCHIVE_EVERY: Duration = Duration::from_secs(1);

/// How often the segments put are put again as one rollup.
const ROLL_EVERY: Duration = Duration::from_secs(600);

/// The least an image's writes since must weigh before they outweigh it.
const IMAGE_FLOOR: u64 = 1 << 20;

/// How often an image's due is looked at, and how long after one failed
/// the next is tried.
const IMAGE_LOOK: Duration = Duration::from_secs(1);
const IMAGE_RETRY: Duration = Duration::from_secs(60);

/// How often what `--archive-keep` no longer needs is let go of.
const PRUNE_EVERY: Duration = Duration::from_secs(600);

/// How long the shutdown waits, from its start, for the bucket to hold the
/// writes the database synced as it began: within Cloud Run's 10 s between
/// SIGTERM and SIGKILL, with the end record's put after it.
const CATCH_UP: Duration = Duration::from_secs(4);

/// How long the shutdown waits for the segments' thread to end once
/// stopped, and for the end record to be put.
const STOP_WAIT: Duration = Duration::from_secs(2);
const END_WAIT: Duration = Duration::from_secs(3);

/// How often a wait is said in the log.
const SAY_EVERY: Duration = Duration::from_secs(10);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// What the bucket flags were given.
pub struct BucketTo {
    /// `--archive-to s3://…`: the line this server holds and writes.
    pub to: Option<String>,
    /// `--restore-from s3://…`: the line the file is restored from when it
    /// is missing.
    pub from: Option<String>,
    /// `--s3-endpoint`.
    pub endpoint: Option<String>,
    pub key: Option<Key>,
    /// `--archive-every`.
    pub every: Duration,
    pub image_every: Duration,
    pub keep: Option<Duration>,
}

impl BucketTo {
    /// Refuses with the line, before a file is made, what [`start`] would
    /// refuse under `<file>.lock` of the buckets it opens for `file`: an
    /// endpoint, a region, the environment's keys. Nothing is asked of a
    /// store, and `--restore-from` is read, as there, where the file is
    /// missing.
    pub fn check(&self, file: &Path) -> Result<(), Refused> {
        let from = self.from.as_ref().filter(|_| !file.exists());
        for url in self.to.iter().chain(from) {
            bucket(url, self.endpoint.as_deref(), None)?;
        }
        Ok(())
    }
}

/// A start refused: its words, and the code the process exits with.
pub struct Refused(pub String, pub Code);

fn failed(e: impl std::fmt::Display) -> Refused {
    Refused(e.to_string(), Code::Failed)
}

/// The bucket `url` names, with the environment's credentials: the
/// fence's own client bounded to a renewal, so a slot that cannot be had
/// is tried again at the next and the fence's thread never waits out a
/// data object's patience -- its reads, a kilobyte each, never move a try
/// on far enough to start that bound again (fennec-bucket's `RENEWS`).
fn bucket(
    url: &str,
    endpoint: Option<&str>,
    fence: Option<&Timings>,
) -> Result<fennec_bucket::Bucket, Refused> {
    let b = fennec_abi::given::reading(|var| fennec_bucket::Bucket::open(url, endpoint, var))
        .flatten()
        .map_err(|e| Refused(e, Code::Refused))?;
    Ok(match fence {
        Some(t) => b.patience(t.renew).timeout(t.renew),
        None => b,
    })
}

/// This machine's name for a claim, as the label a record holds.
fn host() -> String {
    let named = std::env::var("HOSTNAME").unwrap_or_default();
    let label: String = named
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_'))
        .take(64)
        .collect();
    match label.is_empty() {
        true => "fennec-server".into(),
        false => label,
    }
}

/// `<file>.restore~`, the scratch directory a restore fetches into: beside
/// the file, so the rename into its place never crosses a disk.
fn scratch_of(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".restore~");
    PathBuf::from(s)
}

/// The line as it stands fetched into `scratch` and written into `file`'s
/// `.restoring`, held open to go on: `None` on a line that holds no image,
/// which restores nothing.
fn restore_begun(
    line: &Line,
    file: &Path,
    scratch: &Path,
) -> io::Result<Option<(Archive, Restoring)>> {
    let view = View::read(line)?;
    let sel = read::select(line, &view, Target::End)?;
    if sel.image.is_none() {
        return Ok(None);
    }
    let _ = std::fs::remove_dir_all(scratch);
    read::fetch(line, &sel, scratch)?;
    let a = read::scratch_archive(line, scratch)?;
    let plan = a.plan(Target::End)?;
    let r = a.restore_begun(file, plan, true)?;
    Ok(Some((a, r)))
}

/// The segments put since a restore begun, fetched and applied up to `end`
/// -- the line's end as the claim read it -- then the file put in its
/// place: `restore_planned`'s apply loop gone on with on a restored file,
/// so a handover stops writes for the segments put during the restore, not
/// for the restore.
fn catch_up(
    line: &Line,
    a: &Archive,
    mut r: Restoring,
    scratch: &Path,
    end: u64,
) -> io::Result<u64> {
    if r.at() > end {
        return Err(io::Error::other(format!(
            "the restore reached change {}, past the line's end {end} as its claim read it",
            r.at()
        )));
    }
    if r.at() < end {
        let want = r.at().saturating_add(1);
        let view = View::read(line)?;
        let sel = read::select(line, &view, Target::End)?;
        let writes = sel
            .writes
            .into_iter()
            .filter(|p| p.last.is_none_or(|l| l >= want))
            .collect();
        let since = Selected {
            image: None,
            writes,
            history: None,
            began: None,
        };
        read::fetch(line, &since, scratch)?;
        a.restore_on(&mut r, Some(end), true)?;
    }
    let done = r.finish().map(|r| r.seq);
    let _ = std::fs::remove_dir_all(scratch);
    done
}

/// A reader's restore of `url`'s line into `file`, which is missing: no
/// claim, a snapshot of the line as it stands, its history forked
/// (`--restore-from` alone, or naming another line than `--archive-to`). No
/// line there, or one that holds no image, is refused: nothing begins that
/// line here, as `--archive-to` begins its own, and started empty over an
/// address mistyped, the server took writes for a database it had not.
fn restore_as_reader(b: &BucketTo, url: &str, file: &Path) -> Result<(), Refused> {
    let refused = |e: &dyn std::fmt::Display| {
        Refused(format!("could not restore from {url}: {e}"), Code::Failed)
    };
    let objects = Arc::new(bucket(url, b.endpoint.as_deref(), None)?);
    let Some(line) = Line::open(objects, b.key.clone()).map_err(failed)? else {
        return Err(refused(&"no line there (no fennec-line)"));
    };
    let began = Instant::now();
    let scratch = scratch_of(file);
    let restored = restore_begun(&line, file, &scratch).and_then(|r| match r {
        Some((_, r)) => r.finish().map(|r| r.seq),
        None => Err(io::Error::other("the line holds no image to start from")),
    });
    let _ = std::fs::remove_dir_all(&scratch);
    say_restored(
        url,
        file,
        restored.map_err(|e| refused(&e))?,
        began.elapsed(),
    );
    Ok(())
}

/// Whether `a` and `b` name one line: a `/` at the end of either names no
/// other (`fennec_bucket::Address::parse`).
fn one_line(a: &str, b: &str) -> bool {
    use fennec_bucket::Address;
    a == b || Address::parse(a).is_ok_and(|a| Address::parse(b).is_ok_and(|b| a == b))
}

/// The restore's own time, `took`: a wait for the holder between its
/// halves is not in it.
fn say_restored(url: &str, file: &Path, seq: u64, took: Duration) {
    let bytes = std::fs::metadata(file).map_or(0, |m| m.len());
    let secs = took.as_secs_f64();
    fennec_http::log!(
        "restored {} from {url} at change {seq}: {:.1} MB in {secs:.1} s ({:.1} MB/s)",
        file.display(),
        bytes as f64 / 1e6,
        bytes as f64 / 1e6 / secs.max(1e-3)
    );
}

/// What the start left: the line held, where its writes begin, and the
/// gate the engine and the HTTP layer ask.
pub struct Held {
    line: Arc<Line>,
    pub gate: Arc<Gate>,
    end: u64,
    time: u64,
    /// The head of the line's chain the claim's read found: the `.start`
    /// names it, so one that lands late cuts no range.
    after: u64,
    /// The newest started generation's history: a file there before the
    /// start is checked against it ([`Held::check`]). None for a file the
    /// start restored: it is the line's, on the lineage of the image it
    /// began from, which a generation begun since on a restored file's
    /// fork is not on (a restore takes no history object, as a directory
    /// archive's takes no `history` file).
    history: Option<u64>,
    /// The line holds no image: the file goes as its first.
    first_image: bool,
    /// The newest image's change, time and bytes, where the line has one.
    last_image: Option<(u64, u64, u64)>,
    every: Duration,
    image_every: Duration,
    keep: Option<Duration>,
}

/// What a wait of the start's says it waits on: the store's last error to
/// the fence since the line before, nothing where there was none. Without
/// it a start whose `gen/` the client refused said only that it read the
/// line's generations, every 10 s for minutes (R2, 14 December 2026).
fn failing(fence: &Fence) -> String {
    match fence.failing(SAY_EVERY) {
        Some(e) => format!("; the last try failed: {e}"),
        None => String::new(),
    }
}

/// The start of a server whose home is a bucket, under `<file>.lock` and
/// before the file opens: `--restore-from`'s restore where the file is
/// missing, and with `--archive-to s3://` the line claimed -- the store
/// probed, a holder waited for (its line restored first, as a reader, and
/// then asked to hand over) or passed over once silent 1.1 leases, the
/// restore caught up to the line's end as the claim read it. `None`
/// without `--archive-to s3://`.
pub fn start(b: &BucketTo, file: &Path, t: Timings) -> Result<Option<Held>, Refused> {
    let missing = !file.exists();
    // The line this server is to hold, which it begins where none is there:
    // the one to begin a new service with, both flags naming it.
    let own = matches!((&b.from, &b.to), (Some(from), Some(to)) if one_line(from, to));
    if let Some(from) = b.from.as_ref().filter(|_| missing && !own) {
        restore_as_reader(b, from, file)?;
    }
    // A reader's restore of another line made a file that is there.
    let missing = !file.exists();
    let Some(url) = b.to.clone() else {
        return Ok(None);
    };
    // A store that does not honour If-None-Match keeps no two writers apart:
    // refused before anything of the line is read or made.
    let objects = bucket(&url, b.endpoint.as_deref(), None)?;
    objects
        .probe()
        .map_err(|e| Refused(e.to_string(), Code::Refused))?;
    let line = Line::open_or_make(Arc::new(objects), b.key.clone(), now_ms())
        .map_err(|e| Refused(format!("{url}: {e}"), Code::Refused))?;
    let line = Arc::new(line);
    let fence_objects = Arc::new(bucket(&url, b.endpoint.as_deref(), Some(&t))?);
    let fence_line = Line::open(fence_objects, b.key.clone())
        .map_err(failed)?
        .ok_or_else(|| failed(format!("{url}: fennec-line was there, then was not")))?;
    let options = Options {
        kind: Kind::Server,
        host: host(),
        version: fennec_core::VERSION.to_string(),
    };
    let fence = Fence::start(Arc::new(fence_line), t, options).map_err(failed)?;
    let mut status = fence.wait(SAY_EVERY, |s| *s != Status::Starting);
    while status == Status::Starting {
        fennec_http::log!("{url}: reading the line's generations{}", failing(&fence));
        status = fence.wait(SAY_EVERY, |s| *s != Status::Starting);
    }
    // The line restored as it stands, before any want: a live holder goes
    // on taking writes through it, and only what it puts since is applied
    // once it handed over.
    let restore_here = missing && own;
    let began = Instant::now();
    let scratch = scratch_of(file);
    let restoring = match restore_here {
        true => restore_begun(&line, file, &scratch)
            .map_err(|e| failed(format!("could not restore from {url}: {e}")))?,
        false => None,
    };
    let mut took = began.elapsed();
    if let Status::Waiting { gen, .. } = fence.status() {
        fence.ask();
        fennec_http::log!("{url}: asked generation {gen}'s holder to hand the line over");
    }
    let asked = Instant::now();
    let (gen, end, time, head, how) = loop {
        match fence.wait(SAY_EVERY, |s| matches!(s, Status::Holding { .. })) {
            Status::Holding {
                gen,
                end,
                time,
                after,
                how,
            } => break (gen, end, time, after, how),
            Status::Waiting { gen, .. } => fennec_http::log!(
                "{url}: waiting for generation {gen}'s holder to hand over; asked {} s ago{}",
                asked.elapsed().as_secs(),
                failing(&fence)
            ),
            Status::Claimed { gen } => fennec_http::log!(
                "{url}: claimed generation {gen}; reading the line's end{}",
                failing(&fence)
            ),
            _ => {}
        }
    };
    let why = match how {
        How::First => "the line's first",
        How::Over => "the one before was over",
        How::HandedOver => "handed over",
        How::Silent => "its holder silent 1.1 leases",
        How::TookBack => "taken back",
    };
    fennec_http::log!("{url}: took generation {gen} at change {end} ({why})");
    // A refusal from here ends the generation at the line's end, so the
    // next start claims at once rather than waiting out a lease.
    let refuse = |r: Refused| -> Refused {
        let _ = fence.end(End { change: end, time }, END_WAIT);
        r
    };
    let view = View::read(&line).map_err(|e| refuse(failed(e)))?;
    let history = view
        .newest_start()
        .map_err(|e| refuse(failed(e)))?
        .map(|s| s.history);
    let last_image = newest_image(&*line.objects).map_err(|e| refuse(failed(e)))?;
    let first_image = last_image.is_none();
    if first_image && end > 0 {
        return Err(refuse(failed(format!(
            "{url}: the line holds writes through change {end} and no image to start from"
        ))));
    }
    // A line its holder was still giving its first image when the restore
    // looked holds one now: restored after the claim.
    let after = Instant::now();
    let restoring = match restoring {
        None if restore_here && !first_image => restore_begun(&line, file, &scratch)
            .map_err(|e| refuse(failed(format!("could not restore from {url}: {e}"))))?,
        r => r,
    };
    match restoring {
        Some((a, r)) => {
            let seq = catch_up(&line, &a, r, &scratch, end)
                .map_err(|e| refuse(failed(format!("could not restore from {url}: {e}"))))?;
            took += after.elapsed();
            say_restored(&url, file, seq, took);
        }
        None if missing && !first_image => {
            return Err(refuse(Refused(
                format!(
                    "{}: the file is missing and {url} holds the database through change {end}: \
                     start with --restore-from {url} to restore it there, or archive to another prefix",
                    file.display()
                ),
                Code::Refused,
            )))
        }
        None => {}
    }
    let gate = Arc::new(Gate {
        fence,
        url,
        timings: t,
        begun: AtomicBool::new(false),
        gen: AtomicU64::new(gen),
        shipping: Shipping::new(end),
    });
    Ok(Some(Held {
        line,
        gate,
        end,
        time,
        after: head,
        history: history.filter(|_| end > 0 && !missing),
        first_image,
        last_image,
        every: b.every,
        image_every: b.image_every,
        keep: b.keep,
    }))
}

/// The newest image the line holds: its change, time and bytes.
fn newest_image(o: &dyn Objects) -> io::Result<Option<(u64, u64, u64)>> {
    let mut last = None;
    o.list(names::IMAGES, "", &mut |k, size| {
        if let Some(Name::Image { seq, time, .. }) = Name::parse(k) {
            if last.is_none_or(|(s, _, _)| seq >= s) {
                last = Some((seq, time, size));
            }
        }
        true
    })?;
    Ok(last)
}

impl Held {
    /// The opened file held to the line's end as the claim read it: at it
    /// or past it on the line's history goes on, its writes past it shipped
    /// first under the new generation; behind it, or on another history,
    /// is refused, the generation ended where the line ends. The engine's
    /// fence installed, which takes no write until the generation's start
    /// is put ([`Held::run`]).
    pub fn check(&self, db: &mut Database, file: &Path) -> Result<(), Refused> {
        if let Some(h) = self.history {
            let at = db.change_seq();
            if !db.history().continues(h, self.end, at) {
                let _ = self.gate.fence.end(
                    End {
                        change: self.end,
                        time: self.time,
                    },
                    END_WAIT,
                );
                return Err(Refused(
                    format!(
                        "{}: the file is at change {at} on history {:016x}, and {} holds the database \
                         through change {} on history {h:016x}: move the file aside to restore it from the bucket",
                        file.display(),
                        db.history().current(),
                        self.gate.url,
                        self.end
                    ),
                    Code::Refused,
                ));
            }
        }
        let gate = Arc::clone(&self.gate);
        db.set_fence(Some(Arc::new(move || gate.writes())));
        Ok(())
    }

    /// The generation claimed ended where the line ends, the server not
    /// starting after all (a port it cannot have): the next start claims at
    /// once.
    pub fn give_up(&self) {
        let _ = self.gate.fence.end(
            End {
                change: self.end,
                time: self.time,
            },
            END_WAIT,
        );
    }

    /// The generation begun on the opened file -- its `.start` at the
    /// line's end with its time and the file's history, the file put as the
    /// line's first image where it has none -- and its threads: the stream
    /// into segments, images beside it, the watch for a want, the shutdown's
    /// handover. Writes are let in from here.
    pub fn run(self, db: Arc<RwLock<Database>>, feed: Arc<Feed>) -> io::Result<Arc<dyn Home>> {
        let gate = Arc::clone(&self.gate);
        let sh = &gate.shipping;
        let history = held_history(&db);
        let start = Start {
            change: self.end,
            time: self.time,
            history: history.current(),
            after: self.after,
        };
        let gen = gate.gen.load(Ordering::SeqCst);
        let mut w = LineWriter::begin(Arc::clone(&self.line), gen, start, &history)?;
        // An upload an earlier generation left, its abort failed: said, and
        // swept again at `SETTLED` (`images_beside`).
        say_unswept(&mut w, &gate.url);
        gate.fence.note_put(self.end);
        w.on_put(gate.putting());
        let cuts = Arc::new(Cuts::new());
        let mut last_image = self.last_image;
        if self.first_image {
            let images = w.images();
            let (seq, len) = image(&db, &feed, &cuts, |seq, len, rx| {
                images.image(seq, len, &mut |out: &mut dyn io::Write| {
                    rx.take_image(len, out)
                })
            })?;
            w.imaged(seq)?;
            sh.images.fetch_add(1, Ordering::SeqCst);
            fennec_http::log!(
                "{}: the file went as the line's first image, at change {seq}",
                gate.url
            );
            last_image = Some((seq, now_ms(), len));
        }
        sh.at.store(w.at(), Ordering::SeqCst);
        sh.latest.store(w.latest(), Ordering::SeqCst);
        *lock(&sh.writer) = Some(w);
        *lock(&sh.image) = last_image;
        let threads = Threads {
            gate: Arc::clone(&gate),
            db,
            feed,
            cuts,
            line: self.line,
            history: history.current(),
            every: self.every,
            image_every: self.image_every,
            keep: self.keep,
        };
        let threads = Arc::new(threads);
        for (name, f) in [
            ("fennec-archive", receive as fn(&Threads)),
            ("fennec-archive-put", put),
            ("fennec-archive-image", images_beside),
            ("fennec-home", watch),
        ] {
            let th = Arc::clone(&threads);
            let handle = std::thread::Builder::new()
                .name(name.into())
                .spawn(move || f(&th))?;
            if name == "fennec-archive-put" {
                *lock(&threads.gate.shipping.putter) = Some(handle);
            }
        }
        crate::durability::before_shutdown(move |began| stop_home(&threads, began));
        gate.begun.store(true, Ordering::SeqCst);
        fennec_http::log!(
            "archiving: into {}, generation {gen} from change {}",
            gate.url,
            self.end
        );
        Ok(gate as Arc<dyn Home>)
    }
}

/// Why a begin's sweep of the uploads earlier generations left failed,
/// said in the log: an upload left is storage, never the server's failure.
fn say_unswept(w: &mut LineWriter, url: &str) {
    if let Some(e) = w.unswept() {
        writer::say_swept(Err(e), &|l| fennec_http::log!("{url}: {l}"));
    }
}

fn held_history(db: &RwLock<Database>) -> History {
    db.read()
        .unwrap_or_else(|e| e.into_inner())
        .history()
        .clone()
}

/// An image of the live database on a stream of its own, handed to `put`
/// as it comes: its change and bytes.
fn image(
    db: &Arc<RwLock<Database>>,
    feed: &Arc<Feed>,
    cuts: &Cuts,
    put: impl FnOnce(u64, u64, &mut fennec_http::replication::Receiver) -> io::Result<String>,
) -> io::Result<(u64, u64)> {
    let asking = Asking {
        since: 0,
        history: 0,
        image: true,
        alone: true,
    };
    let mut rx = own_stream(db, feed, cuts, asking)?;
    let Message::Hello {
        image: true, seq, ..
    } = rx.receive()?
    else {
        return Err(io::Error::other("the server sent no image"));
    };
    let Message::Image(len) = rx.receive()? else {
        return Err(io::Error::other("the server promised an image"));
    };
    put(seq, len, &mut rx)?;
    Ok((seq, len))
}

/// The writes taken off the stream, waiting for their put.
#[derive(Default)]
struct Batch {
    /// Which stream they came on: a put that failed asks the stream again
    /// from what the bucket holds, and what came before is dropped.
    session: u64,
    first: u64,
    times: Vec<u64>,
    records: Vec<u8>,
    since: Option<Instant>,
}

/// What the archive's threads share, and the figures `/_metrics` reads.
struct Shipping {
    writer: Mutex<Option<LineWriter>>,
    batch: Mutex<Batch>,
    moved: Condvar,
    /// The last change the bucket holds, and the latest time put.
    at: AtomicU64,
    latest: AtomicU64,
    /// Put what is waiting at once: a handover or a shutdown waits on it.
    urgent: AtomicBool,
    stop: AtomicBool,
    /// The newest image: change, time, bytes; and the bytes put since.
    image: Mutex<Option<(u64, u64, u64)>>,
    since_image: AtomicU64,
    puts: AtomicU64,
    put_bytes: AtomicU64,
    put_errors: AtomicU64,
    images: AtomicU64,
    putter: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// The times a push waited for room: what a test waits for before it
    /// makes room, the wait itself being nothing else can see.
    #[cfg(test)]
    waits: AtomicU64,
}

impl Shipping {
    fn new(at: u64) -> Shipping {
        Shipping {
            writer: Mutex::new(None),
            batch: Mutex::new(Batch::default()),
            moved: Condvar::new(),
            at: AtomicU64::new(at),
            latest: AtomicU64::new(0),
            urgent: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            image: Mutex::new(None),
            since_image: AtomicU64::new(0),
            puts: AtomicU64::new(0),
            put_bytes: AtomicU64::new(0),
            put_errors: AtomicU64::new(0),
            images: AtomicU64::new(0),
            putter: Mutex::new(None),
            #[cfg(test)]
            waits: AtomicU64::new(0),
        }
    }

    /// A stream's batch kept for the next put: `false` where the stream it
    /// came on is no longer the one asked, or the archive stops. Held while
    /// a put's worth waits: the stream backs up, and the file keeps what
    /// it has not sent.
    fn push(&self, session: u64, first: u64, times: Vec<u64>, records: Vec<u8>) -> bool {
        let mut b = lock(&self.batch);
        loop {
            if b.session != session || self.stop.load(Ordering::SeqCst) {
                return false;
            }
            if b.records.len() < PLAIN_MOST {
                break;
            }
            #[cfg(test)]
            self.waits.fetch_add(1, Ordering::SeqCst);
            b = self
                .moved
                .wait_timeout(b, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        if b.times.is_empty() {
            b.first = first;
            b.since = Some(Instant::now());
        }
        b.times.extend_from_slice(&times);
        b.records.extend_from_slice(&records);
        self.moved.notify_all();
        true
    }

    /// The writes waiting, once due: `every` since the first came, a put's
    /// worth, or a handover's or a shutdown's ask. `None` after a second
    /// with nothing due.
    fn take(&self, every: Duration) -> Option<Batch> {
        let mut b = lock(&self.batch);
        let until = Instant::now() + Duration::from_secs(1);
        loop {
            if self.stop.load(Ordering::SeqCst) {
                return None;
            }
            if let Some(since) = b.since {
                if since.elapsed() >= every
                    || b.records.len() >= PLAIN_MOST
                    || self.urgent.load(Ordering::SeqCst)
                {
                    let session = b.session;
                    let out = std::mem::take(&mut *b);
                    b.session = session;
                    self.moved.notify_all();
                    return Some(out);
                }
            }
            let now = Instant::now();
            if now >= until {
                return None;
            }
            let wake = b.since.map_or(until, |s| (s + every).min(until)).max(now);
            b = self
                .moved
                .wait_timeout(
                    b,
                    wake.saturating_duration_since(now)
                        .max(Duration::from_millis(1)),
                )
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// A new stream asked for: what waits dropped.
    fn restart(&self) -> u64 {
        let mut b = lock(&self.batch);
        let session = b.session.wrapping_add(1);
        *b = Batch {
            session,
            ..Batch::default()
        };
        self.moved.notify_all();
        session
    }

    fn session(&self) -> u64 {
        lock(&self.batch).session
    }

    /// Asks for what waits to be put now, and waits until the bucket holds
    /// `target` or `until` passed: whether it does.
    fn put_through(&self, target: u64, until: Option<Instant>, url: &str) -> bool {
        self.urgent.store(true, Ordering::SeqCst);
        self.moved.notify_all();
        let mut said = Instant::now();
        while self.at.load(Ordering::SeqCst) < target {
            if until.is_some_and(|u| Instant::now() >= u) || self.stop.load(Ordering::SeqCst) {
                break;
            }
            if said.elapsed() >= SAY_EVERY {
                fennec_http::log!(
                    "{url}: handing over: the bucket holds change {} of {target}",
                    self.at.load(Ordering::SeqCst)
                );
                said = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(5));
            self.moved.notify_all();
        }
        self.urgent.store(false, Ordering::SeqCst);
        self.at.load(Ordering::SeqCst) >= target
    }
}

/// The gate a server whose home is a bucket answers through: the fence's
/// moments, and whether this generation's start is put.
pub struct Gate {
    fence: Fence,
    url: String,
    timings: Timings,
    /// The generation's `.start` put and its threads running: closed again
    /// as a handover or the shutdown begins.
    begun: AtomicBool,
    gen: AtomicU64,
    shipping: Shipping,
}

impl Gate {
    /// Why a request is refused now, by where the fence stands.
    fn why(&self) -> String {
        let url = &self.url;
        match self.fence.status() {
            Status::Holding { .. } if !self.begun.load(Ordering::SeqCst) => {
                format!("this server is stopping, or starting its generation of {url}")
            }
            Status::Holding { .. } | Status::Claimed { .. } if self.fence.lease_left().is_zero() => format!(
                "this server's lease on {url} lapsed: another generation may be taking writes"
            ),
            Status::Holding { .. } => format!(
                "the bucket {url} is {} s behind the writes this server answered: writes wait for it",
                self.behind().as_secs()
            ),
            Status::Wanted { gen } => format!("generation {gen} is handing {url} over"),
            Status::HandedOver { gen } => format!(
                "this server handed {url} over to generation {}",
                gen.saturating_add(1)
            ),
            Status::Lost { by } => format!("generation {by} holds {url}: this server takes no writes"),
            Status::Ended => format!("this server is stopping: it handed {url} over"),
            _ => format!("this server is taking the line in {url}"),
        }
    }

    fn behind(&self) -> Duration {
        self.timings.lag.saturating_sub(self.fence.lag_left())
    }

    /// What a writer's put tells: the fence's lag, and where the bucket is.
    fn putting(self: &Arc<Gate>) -> impl Fn(u64) + Send + 'static {
        let fence = self.fence.putting();
        let gate = Arc::downgrade(self);
        move |c| {
            fence(c);
            if let Some(g) = gate.upgrade() {
                g.shipping.at.fetch_max(c, Ordering::SeqCst);
            }
        }
    }
}

impl Home for Gate {
    fn writes(&self) -> std::result::Result<(), String> {
        match self.begun.load(Ordering::SeqCst) && self.fence.writes_open() {
            true => Ok(()),
            false => Err(self.why()),
        }
    }

    fn reads(&self) -> std::result::Result<(), String> {
        match self.begun.load(Ordering::SeqCst) && self.fence.reads_open() {
            true => Ok(()),
            false => Err(self.why()),
        }
    }

    fn answers(&self) -> std::result::Result<(), String> {
        match self.fence.answers_open() {
            true => Ok(()),
            false => Err(self.why()),
        }
    }

    fn figures(&self) -> HomeFigures {
        let sh = &self.shipping;
        let state = match self.fence.status() {
            Status::Holding { .. } if self.begun.load(Ordering::SeqCst) => "holding",
            Status::Wanted { .. } => "wanted",
            Status::HandedOver { .. } => "handed-over",
            Status::Lost { .. } => "lost",
            Status::Ended => "ended",
            _ => "waiting",
        };
        HomeFigures {
            state,
            generation: self.gen.load(Ordering::SeqCst),
            lease_ms: u64::try_from(self.fence.lease_left().as_millis()).unwrap_or(u64::MAX),
            behind_ms: u64::try_from(self.behind().as_millis()).unwrap_or(u64::MAX),
            change: sh.at.load(Ordering::SeqCst),
            puts: sh.puts.load(Ordering::SeqCst),
            put_bytes: sh.put_bytes.load(Ordering::SeqCst),
            put_errors: sh.put_errors.load(Ordering::SeqCst),
            images: sh.images.load(Ordering::SeqCst),
        }
    }
}

/// What the archive's threads are handed.
struct Threads {
    gate: Arc<Gate>,
    db: Arc<RwLock<Database>>,
    feed: Arc<Feed>,
    cuts: Arc<Cuts>,
    line: Arc<Line>,
    /// The file's history, which every stream is asked on.
    history: u64,
    every: Duration,
    image_every: Duration,
    keep: Option<Duration>,
}

/// A failure the archive cannot go on past -- its own stream starting
/// anywhere but where the bucket ends or at an image past it -- stops the
/// server through the one shutdown, exit code 1.
/// The image a stream behind the ring was sent, put, and the writer's
/// place moved to it ([`LineWriter::imaged`]): the bucket ends there.
fn caught_up_by_image(
    th: &Threads,
    rx: &mut fennec_http::replication::Receiver,
    seq: u64,
    len: u64,
) -> io::Result<()> {
    let sh = &th.gate.shipping;
    let url = &th.gate.url;
    let images = lock(&sh.writer)
        .as_ref()
        .map(|w| w.images())
        .ok_or_else(|| io::Error::other("the archive stopped"))?;
    let behind = seq.saturating_sub(sh.at.load(Ordering::SeqCst));
    images.image(seq, len, &mut |out: &mut dyn io::Write| {
        rx.take_image(len, out)
    })?;
    let mut held = lock(&sh.writer);
    let w = held
        .as_mut()
        .ok_or_else(|| io::Error::other("the archive stopped"))?;
    w.imaged(seq)?;
    sh.at.fetch_max(w.at(), Ordering::SeqCst);
    drop(held);
    sh.images.fetch_add(1, Ordering::SeqCst);
    sh.since_image.store(0, Ordering::SeqCst);
    *lock(&sh.image) = Some((seq, now_ms(), len));
    fennec_http::log!(
        "{url}: the writes outran the bucket by {behind} changes: image at change {seq} ({:.1} MB) in their place",
        len as f64 / 1e6
    );
    Ok(())
}

fn fatal(url: &str, e: &io::Error) {
    fennec_http::log!("{url}: the archive stopped: {e}");
    crate::durability::exit_with(Code::Failed);
    crate::durability::request_shutdown();
}

/// `fennec-archive`: the server's own stream, from where the bucket ends,
/// its batches kept for the put. Each stream is asked from the writer's
/// place with what the one before left waiting dropped, under the writer's
/// lock: never from the bucket's end while a batch past it waits, which
/// the new stream would send again behind it. A stream that fell behind
/// the file's ring -- writes faster than the bucket takes them -- is sent
/// the database as it stands: put as an image past the bucket's end, the
/// writes between left to it, as a directory archive's gap.
fn receive(th: &Threads) {
    let sh = &th.gate.shipping;
    let url = &th.gate.url;
    let mut said = None::<Instant>;
    while !sh.stop.load(Ordering::SeqCst) {
        let (session, since) = {
            let w = lock(&sh.writer);
            let session = sh.restart();
            let at = w.as_ref().map(|w| w.at());
            (session, at.unwrap_or_else(|| sh.at.load(Ordering::SeqCst)))
        };
        let asking = Asking {
            since,
            history: th.history,
            image: false,
            alone: false,
        };
        let went = (|| -> io::Result<()> {
            let mut rx = own_stream(&th.db, &th.feed, &th.cuts, asking)?;
            match rx.receive()? {
                Message::Hello { image: false, seq, .. } if seq == since => {}
                Message::Hello { image: true, seq, .. } if seq > since => {
                    let Message::Image(len) = rx.receive()? else {
                        return Err(io::Error::other("the stream promised an image"));
                    };
                    caught_up_by_image(th, &mut rx, seq, len)?;
                }
                Message::Hello { seq, .. } => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("the file's stream began at change {seq}, the bucket holds it through {since}"),
                    ))
                }
                _ => return Err(io::Error::other("the stream did not say hello")),
            }
            loop {
                match rx.receive()? {
                    Message::Writes {
                        first,
                        times,
                        records,
                    } => {
                        if !sh.push(session, first, times, records) {
                            return Ok(());
                        }
                    }
                    Message::Alive { .. } => {}
                    Message::End(why) => return Err(io::Error::other(why)),
                    _ => return Err(io::Error::other("the stream sent a message it should not")),
                }
            }
        })();
        match went {
            Err(e) if e.kind() == io::ErrorKind::InvalidData => return fatal(url, &e),
            Err(e)
                if !sh.stop.load(Ordering::SeqCst)
                    && said.is_none_or(|s| s.elapsed() >= SAY_EVERY) =>
            {
                fennec_http::log!("{url}: the archive's stream: {e}; asking again");
                said = Some(Instant::now());
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// `fennec-archive-put`: what came on the stream put as segments every
/// `--archive-every`, rolled up every ten minutes. A put that fails is
/// put again, its bytes as they were, before the stream is asked again
/// from where the bucket ends.
fn put(th: &Threads) {
    let sh = &th.gate.shipping;
    let url = &th.gate.url;
    let mut said = None::<Instant>;
    while !sh.stop.load(Ordering::SeqCst) {
        let batch = sh.take(th.every);
        let mut held = lock(&sh.writer);
        let Some(w) = held.as_mut() else {
            continue;
        };
        // A batch of a stream given up while this waited for the writer:
        // the next stream asks from the writer's place and sends it again.
        let batch = batch.filter(|b| b.session == sh.session());
        if let Some(b) = batch.filter(|b| !b.times.is_empty()) {
            let bytes = b.records.len() as u64;
            match w.segment(b.first, &b.times, &b.records) {
                Ok(()) => {
                    sh.puts.fetch_add(1, Ordering::SeqCst);
                    sh.put_bytes.fetch_add(bytes, Ordering::SeqCst);
                    sh.since_image.fetch_add(bytes, Ordering::SeqCst);
                }
                Err(e) => {
                    sh.put_errors.fetch_add(1, Ordering::SeqCst);
                    if said.is_none_or(|s: Instant| s.elapsed() >= SAY_EVERY) {
                        fennec_http::log!("{url}: a segment's put failed: {e}; putting it again");
                        said = Some(Instant::now());
                    }
                    sh.restart();
                    th.cuts.cut_open();
                    let mut pause = Duration::from_millis(100);
                    while !sh.stop.load(Ordering::SeqCst) {
                        std::thread::sleep(pause);
                        match w.flush() {
                            Ok(()) => break,
                            Err(_) => {
                                sh.put_errors.fetch_add(1, Ordering::SeqCst);
                                pause = (pause * 2).min(Duration::from_secs(5));
                            }
                        }
                    }
                    sh.at.store(w.at(), Ordering::SeqCst);
                    sh.restart();
                }
            }
        }
        if w.roll_due(ROLL_EVERY) {
            let _ = w.roll();
        }
        sh.latest.store(w.latest(), Ordering::SeqCst);
    }
}

/// `fennec-archive-image`: an image of the live database beside the
/// segments, once the writes put since the last outweigh it or
/// `--archive-image-every` passed since it with writes after; what
/// `--archive-keep` no longer needs let go of after each and every ten
/// minutes.
fn images_beside(th: &Threads) {
    let sh = &th.gate.shipping;
    let url = &th.gate.url;
    let mut next = Instant::now();
    let mut pruned = Instant::now();
    // Each generation begun sweeps the uploads earlier ones left again at
    // `SETTLED`, as an archiver's line does: begun after the claim, a
    // create of an earlier generation's that passed its fence before it
    // and landed after the begin's sweep was left until the next
    // generation's begin -- billed, on AWS without a lifecycle rule, for
    // as long as this server holds the line (an outside review's second
    // round, 21 December 2026). Here, beside the writes: a sweep waits on
    // the store.
    let mut resweep = (th.gate.gen.load(Ordering::SeqCst), Resweep::after(SETTLED));
    while !sh.stop.load(Ordering::SeqCst) {
        std::thread::sleep(IMAGE_LOOK);
        let gen = th.gate.gen.load(Ordering::SeqCst);
        if gen != resweep.0 {
            resweep = (gen, Resweep::after(SETTLED));
        }
        if th.gate.begun.load(Ordering::SeqCst) {
            let said = |l: &str| fennec_http::log!("{url}: {l}");
            resweep.1.when_due(&*th.line.objects, gen, &said);
        }
        let mut prune = pruned.elapsed() >= PRUNE_EVERY;
        let due = lock(&sh.image).is_some_and(|(seq, time, len)| {
            sh.at.load(Ordering::SeqCst) > seq
                && (sh.since_image.load(Ordering::SeqCst) >= len.max(IMAGE_FLOOR)
                    || now_ms().saturating_sub(time) >= th.image_every.as_millis() as u64)
        });
        if due && Instant::now() >= next && th.gate.begun.load(Ordering::SeqCst) {
            let images = lock(&sh.writer).as_ref().map(|w| w.images());
            let Some(images) = images else {
                continue;
            };
            let taken = image(&th.db, &th.feed, &th.cuts, |seq, len, rx| {
                images.image(seq, len, &mut |out: &mut dyn io::Write| {
                    rx.take_image(len, out)
                })
            });
            match taken {
                Ok((seq, len)) => {
                    sh.images.fetch_add(1, Ordering::SeqCst);
                    sh.since_image.store(0, Ordering::SeqCst);
                    *lock(&sh.image) = Some((seq, now_ms(), len));
                    fennec_http::log!("{url}: image at change {seq} ({:.1} MB)", len as f64 / 1e6);
                    prune = true;
                }
                Err(_) if sh.stop.load(Ordering::SeqCst) => return,
                Err(e) => {
                    fennec_http::log!(
                        "{url}: no image taken: {e}; trying again in {} s",
                        IMAGE_RETRY.as_secs()
                    );
                    next = Instant::now() + IMAGE_RETRY;
                }
            }
        }
        let Some(keep) = th.keep.filter(|_| prune) else {
            continue;
        };
        pruned = Instant::now();
        let keep_ms = u64::try_from(keep.as_millis()).unwrap_or(u64::MAX);
        match fennec_archive::bucket_line::prune::prune(&th.line, keep_ms, now_ms()) {
            Ok(p) if p.images + p.writes > 0 => fennec_http::log!(
                "{url}: let go of {} images and {} segments",
                p.images,
                p.writes
            ),
            Ok(_) => {}
            Err(e) => fennec_http::log!("{url}: nothing let go: {e}"),
        }
    }
}

/// The writes the database landed onto its disk, so its stream sends them:
/// the change they end at.
fn flushed(db: &RwLock<Database>) -> u64 {
    let (target, flushed) = {
        let mut g = db.write().unwrap_or_else(|e| e.into_inner());
        (g.change_seq(), g.flush())
    };
    match flushed {
        Ok(Some(durability)) => {
            if let Err(e) = durability() {
                fennec_http::log!("sync error: {e}");
                db.write().unwrap_or_else(|e| e.into_inner()).fail(&e);
            }
        }
        Ok(None) => {}
        Err(e) => fennec_http::log!("sync error: {e}"),
    }
    target
}

/// `fennec-home`: the lag noted each tick, a want answered by handing the
/// line over, the line taken back where no claim came after the handover,
/// and a line lost said once.
fn watch(th: &Threads) {
    let gate = &th.gate;
    let sh = &gate.shipping;
    let url = &gate.url;
    let t = gate.timings;
    let mut seen = gate.fence.status();
    let mut handed = None::<u64>;
    while !sh.stop.load(Ordering::SeqCst) {
        gate.fence.note_landed(th.feed.seq());
        let now = gate.fence.wait(t.poll(), |s| *s != seen);
        if now == seen {
            continue;
        }
        seen = now.clone();
        match now {
            Status::Wanted { gen } if handed != Some(gen) => {
                gate.begun.store(false, Ordering::SeqCst);
                let target = flushed(&th.db);
                if !sh.put_through(target, None, url) {
                    continue;
                }
                let end = End {
                    change: target,
                    time: sh.latest.load(Ordering::SeqCst),
                };
                match gate.fence.hand_over(end, END_WAIT) {
                    Ok(()) => {
                        handed = Some(gen);
                        fennec_http::log!("{url}: handed generation {gen} over at change {target}");
                    }
                    Err(e) => {
                        fennec_http::log!("{url}: the handover's end record: {e}; trying again");
                        // Looked at again at the next tick.
                        seen = Status::Starting;
                    }
                }
            }
            Status::Holding {
                gen,
                end,
                time,
                after,
                how: How::TookBack,
            } if gen != gate.gen.load(Ordering::SeqCst) => {
                let at = sh.at.load(Ordering::SeqCst);
                if end != at {
                    fennec_http::log!(
                        "{url}: took generation {gen} back at change {end}, but the bucket held this \
                         server's writes through {at}: it takes no writes"
                    );
                    continue;
                }
                let history = held_history(&th.db);
                let start = Start {
                    change: end,
                    time,
                    history: history.current(),
                    after,
                };
                match LineWriter::begin(Arc::clone(&th.line), gen, start, &history) {
                    Ok(mut w) => {
                        say_unswept(&mut w, url);
                        gate.fence.note_put(end);
                        w.on_put(gate.putting());
                        *lock(&sh.writer) = Some(w);
                        gate.gen.store(gen, Ordering::SeqCst);
                        gate.begun.store(true, Ordering::SeqCst);
                        fennec_http::log!(
                            "{url}: took the line back as generation {gen} at change {end}: no server \
                             claimed it after the handover"
                        );
                    }
                    Err(e) => fennec_http::log!("{url}: could not begin generation {gen}: {e}"),
                }
            }
            Status::Lost { by } => {
                gate.begun.store(false, Ordering::SeqCst);
                let at = sh.at.load(Ordering::SeqCst);
                let landed = th.feed.seq();
                fennec_http::log!(
                    "{url}: generation {by} took the line at change {at}; this server takes no writes; \
                     {} writes after {at} were not archived and are lost",
                    landed.saturating_sub(at)
                );
            }
            _ => {}
        }
    }
}

/// The shutdown's part, before the last sync: writes and reads closed, the
/// database's writes onto its disk so its stream sends them, the bucket
/// waited for until it holds them ([`CATCH_UP`] from the shutdown's
/// start), the segments' thread stopped, then the generation's `.end` put
/// at what the bucket holds -- the next start claims at once. One whose
/// segments' thread is still putting leaves the lease to lapse.
fn stop_home(th: &Threads, began: Instant) {
    let gate = &th.gate;
    let sh = &gate.shipping;
    let url = &gate.url;
    let holding = gate.begun.swap(false, Ordering::SeqCst);
    let target = flushed(&th.db);
    if holding {
        sh.put_through(target, Some(began + CATCH_UP), url);
    }
    sh.stop.store(true, Ordering::SeqCst);
    sh.moved.notify_all();
    th.cuts.stop();
    let putter = lock(&sh.putter).take();
    let until = Instant::now() + STOP_WAIT;
    let ended = match putter {
        Some(p) => {
            while !p.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            p.is_finished()
        }
        None => true,
    };
    if !holding || !matches!(gate.fence.status(), Status::Holding { .. }) {
        return;
    }
    let at = sh.at.load(Ordering::SeqCst);
    if !ended {
        fennec_http::log!(
            "{url}: still putting change {at} as the server stops: its lease lapses, and the next \
             start waits it out"
        );
        return;
    }
    if at < target {
        fennec_http::log!(
            "{url}: the bucket holds change {at} of the database's {target} as the server stops"
        );
    }
    let end = End {
        change: at,
        time: sh.latest.load(Ordering::SeqCst),
    };
    match gate.fence.end(end, END_WAIT) {
        Ok(()) => fennec_http::log!(
            "{url}: generation {} ended at change {at}",
            gate.gen.load(Ordering::SeqCst)
        ),
        Err(e) => fennec_http::log!(
            "{url}: the generation's end record: {e}; the next start waits out its lease"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stream behind a slow bucket backs up behind one put's worth: a
    /// push past it waits until a take makes room, so what waits in memory
    /// is a put's worth and the one message that crossed it, never every
    /// write behind a held put (docs/design/durability.md, *Writes faster
    /// than the bucket takes them*). The servers' tests refuse the put
    /// rather than hold it, and fill no batch. Mutation: `push` never waits
    /// (`if true || b.records.len() < PLAIN_MOST`): no push waits, and the
    /// take is of all three messages.
    #[test]
    fn a_push_waits_while_a_puts_worth_does() {
        let s = Arc::new(Shipping::new(0));
        let session = s.session();
        // One short of a put's worth, and the message crossing it: both in.
        assert!(s.push(session, 1, vec![1], vec![0; PLAIN_MOST - 1]));
        assert!(s.push(session, 2, vec![2], vec![1; 2]));
        let pusher = {
            let s = Arc::clone(&s);
            std::thread::spawn(move || s.push(session, 3, vec![3], vec![2; 3]))
        };
        // Nothing takes, so the push ends only by going in: it waits, or
        // it went in past a put's worth. Bounds only a wait that must end.
        let until = Instant::now() + Duration::from_secs(60);
        while s.waits.load(Ordering::SeqCst) == 0 {
            assert!(!pusher.is_finished(), "a push past a put's worth went in");
            assert!(
                Instant::now() < until,
                "the push neither waited nor went in"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // Not due by its time: taken as a put's worth.
        let taken = s
            .take(Duration::from_secs(3600))
            .expect("a put's worth was not due");
        assert_eq!(
            (taken.first, taken.times, taken.records.len()),
            (1, vec![1, 2], PLAIN_MOST + 1)
        );
        assert!(pusher.join().unwrap(), "the push was dropped");
        let next = s.take(Duration::ZERO).expect("the push did not go in");
        assert_eq!(
            (next.first, next.times, next.records),
            (3, vec![3], vec![2; 3])
        );
    }
}
