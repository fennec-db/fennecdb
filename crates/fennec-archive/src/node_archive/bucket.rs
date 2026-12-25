//! A node's tenants archived into a bucket under one fence for the node:
//! `fennec archive --tenants <node> s3://bucket/P`
//! (docs/design/replication.md#a-nodes-tenants-in-a-bucket).
//!
//! The archiver holds the root's fence (`.node/`, [`Fence`] as it stands)
//! as a standby generation that never asks a holder to hand over, and puts
//! nothing in any line but while it sees that one lease held -- every put
//! into a line asks it ([`Gated`]). Holding
//! generation `g` it reads every followed line's place -- from the
//! manifest its predecessor put at a clean stop, one GET, or each line's
//! end after a crash, 32 at a time -- aborts the root's earlier uploads in
//! one listing, puts the root's `.start` and asks the node for every tenant
//! from there over one stream, as the directory's session does
//! ([`super::NodeArchive`]). A tenant's line is begun lazily: its `.start`
//! at the end `g` read for it, `after` the head that read found, just
//! before `g`'s first data object in it; a tenant `g` never writes to gets
//! nothing. Each tenant's writes go out as a segment every
//! `put_every`, through [`WORKERS`] put workers, a tenant at most one put
//! out at a time; an image that comes on the stream waits in a scratch
//! file for its put, the scratch held to [`SCRATCH_MOST`]; images beside
//! the stream are taken a tenant at a time from its own stream on the node.
//! At [`root::SETTLED`] after its claim -- when no record or note of an
//! earlier generation can still land -- the holder settles every line
//! once: a late `.start` in a line it has not begun is answered by
//! beginning it, a late note that disagrees with the stream by a note.
//! Stopped, it puts every tenant's writes waiting, waits for every put,
//! puts an `.end` in every line it began, then the manifest, then the
//! root's `.end`.
//!
//! Threads do not grow with tenants: the fence's two, the stream (the
//! caller's), the images beside, a ticker, and the workers.

use super::{open, NodeMessage, Receiver};
use crate::archive::{self, Took};
use crate::bucket_line::fence::{Fence, Options, Status};
use crate::bucket_line::follow::{line_history, Archiving, ROLL_EVERY};
use crate::bucket_line::names::{self, Name};
use crate::bucket_line::read::{line_end, View};
use crate::bucket_line::records::{End, Ended, Ends, Kind, Note, Start, TenantLine, Word};
use crate::bucket_line::root::{self, LineAt, Root, RootKey};
use crate::bucket_line::writer::{self, put_record, Images, LineWriter};
use crate::bucket_line::{Line, Timings, PLAIN_MOST};
use crate::seal::Key;
use fennec_core::history::History;
use fennec_http::objects::{Created, Objects};
use fennec_http::replication::{Message, Upstream};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How many puts are out at once: puts are latency-bound -- a small PUT
/// takes 100-200 ms on S3 in its region and about 300 ms on R2 from far
/// away -- so the restore's fetches' count (`read::FETCHING`), fixed.
pub const WORKERS: usize = 32;
/// The most bytes of images in scratch and not yet put: past it the stream
/// is not read until puts catch up.
pub const SCRATCH_MOST: u64 = 4 << 30;
/// The most plain bytes of the segments the tenants' writers keep since
/// their last rollups: past it the largest roll up early.
pub const SPILL_MOST: usize = 64 << 20;
/// The most bytes of writes received and not yet put, across tenants.
pub const WAITING_MOST: usize = 256 << 20;
/// The most a generation's `.end` is given to be put.
const ENDING: Duration = Duration::from_secs(10);
/// How often the writes taken and the lag -- the age of the oldest write
/// taken and not yet in the bucket -- are said.
pub const SAY_EVERY: Duration = Duration::from_secs(10);
/// What a session's scratch directory's name begins with, the root's id
/// after it: [`NodeArchiving::scratch`].
pub const SCRATCH_NAME: &str = "fennec-node-scratch-";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// How a node's archiver over a bucket runs: a line's archiving, and the
/// node's own bounds, each its constant but in a test.
#[derive(Clone, Debug)]
pub struct NodeArchiving {
    pub archiving: Archiving,
    /// How long after its claim the holder settles every line:
    /// [`root::SETTLED`].
    pub settle: Duration,
    /// Where images that came on the stream wait for their puts: in a
    /// directory a generation makes there for itself, named for the root
    /// ([`scratch_name`]) and locked while it lives. A generation's start
    /// removes every other of the root's there that no archiver holds --
    /// what one killed left -- before the first read.
    pub scratch: PathBuf,
    /// [`SCRATCH_MOST`].
    pub scratch_most: u64,
    /// [`SPILL_MOST`].
    pub spill_most: usize,
    /// [`WAITING_MOST`].
    pub waiting_most: usize,
    /// [`SAY_EVERY`].
    pub say_every: Duration,
    /// The session's own threads alive -- the workers, the images beside,
    /// the ticker -- which a test holds to not growing with tenants.
    #[doc(hidden)]
    pub threads: Arc<AtomicUsize>,
    /// Told the node now answers at another address (`--node-moved`): a
    /// holder whose predecessor's claim names another node goes on, where
    /// it refuses otherwise ([`NodeMoved`]).
    pub node_moved: bool,
}

impl NodeArchiving {
    /// `a` with the node's bounds, the scratch in the system's temporary
    /// directory (`$TMPDIR`).
    pub fn new(a: Archiving) -> NodeArchiving {
        NodeArchiving {
            archiving: a,
            settle: root::SETTLED,
            scratch: std::env::temp_dir(),
            scratch_most: SCRATCH_MOST,
            spill_most: SPILL_MOST,
            waiting_most: WAITING_MOST,
            say_every: SAY_EVERY,
            threads: Arc::default(),
            node_moved: false,
        }
    }
}

/// What the scratch directories of the root `root` are named with: each
/// generation's is this and a number of its own.
pub fn scratch_name(root: &Root) -> String {
    let id: String = root.id().iter().map(|b| format!("{b:02x}")).collect();
    format!("{SCRATCH_NAME}{id}-")
}

/// The node's address as a claim's host label takes it -- its host and
/// port, the scheme, any user and path left out, letters, digits and
/// `.-:` alone -- after the archiver's own and a `+`, 64 bytes at the most,
/// the archiver's cut first: what a later holder reads its predecessor's
/// node from.
pub fn host_with_node(host: &str, url: &str) -> String {
    let node = node_of(url);
    let room = crate::bucket_line::records::LABEL_MOST.saturating_sub(node.len() + 1);
    let mine: String = host.chars().take(room).collect();
    let label = format!("{mine}+{node}");
    label
        .chars()
        .take(crate::bucket_line::records::LABEL_MOST)
        .collect()
}

/// The node's part of a claim's host label: `url`'s host and port.
pub(crate) fn node_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or(rest);
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let node: String = authority
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || ".-:".contains(*c))
        .collect();
    match node.is_empty() {
        true => "node".into(),
        false => node,
    }
}

/// An archiver's refusal to follow a node other than the one its root
/// followed: `by` -- the generation of a bucket's root that put its last
/// `.start`, or a directory's record of its node -- followed the node at
/// `was`, and this archiver was given the node at `now`. Another node's
/// tenants would take the place of the ones the root holds: each of a name
/// it holds a line of its own, that one's ended (`Took::judge`), the rest
/// noted gone. Told the node moved (`NodeArchiving::node_moved`,
/// `NodeArchive::bind_node`), the archiver goes on.
#[derive(Debug)]
pub struct NodeMoved {
    pub by: String,
    pub was: String,
    pub now: String,
    /// The generation of the root the refusing holder claimed, and ended.
    pub ended: Option<u64>,
}

impl std::fmt::Display for NodeMoved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let was = match self.was.as_str() {
            "" => "a node it does not name".to_string(),
            was => format!("the node at {was}"),
        };
        let (this, ended) = match self.ended {
            Some(g) => (format!("generation {g}"), "; the generation is ended"),
            None => ("this archiver".to_string(), ""),
        };
        write!(
            f,
            "{} followed {was}, and {this} was given the node at {}: a root follows one node, \
             and another node's tenants would take the place of those it holds, their lines \
             ended or noted gone. Nothing was archived{ended}. Give the address the root's \
             archivers have named, or, where that node now answers at {} (moved, or named anew), \
             stop every archiver of the node and start one with --node-moved until it holds the \
             root",
            self.by, self.now, self.now
        )
    }
}

impl std::error::Error for NodeMoved {}

/// Whether `e` is a holder's [`NodeMoved`] refusal.
pub fn is_node_moved(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<NodeMoved>())
}

/// The node generation `after` of the root followed, where its claim's
/// host label names another than `mine`'s: `None` where it names the same
/// node, or no generation began before. A claim that cannot be read is an
/// error, never a pass: the check refuses what it cannot see.
fn predecessors_node(root: &Root, after: u64, mine: &str) -> io::Result<Option<String>> {
    if after == 0 {
        return Ok(None);
    }
    let key = Name::Claim(after).key();
    let mut bytes = Vec::new();
    root.line
        .objects
        .get(
            &key,
            crate::bucket_line::records::RECORD_MOST as u64,
            &mut bytes,
        )
        .map_err(|e| io::Error::new(e.kind(), format!(".node/{key}: {e}")))?;
    let claim = crate::bucket_line::records::Claim::parse(&bytes)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!(".node/{key}: {e}")))?;
    let theirs = claim.host.rsplit_once('+').map_or("", |(_, n)| n);
    let mine = mine.rsplit_once('+').map_or(mine, |(_, n)| n);
    Ok((theirs != mine).then(|| theirs.to_string()))
}

/// How a generation of the root held by the archiver ended.
enum Held {
    Stopped,
    Lost(u64),
}

/// Follows the node behind `upstream` into the root at `objects` until
/// `stop` is set, as a standby generation of the root: waiting while
/// another holds it, holding it once that one is over or silent, and
/// waiting again once lost. The root is made where there is none, and
/// refused -- nothing created -- where the prefix holds one database's
/// line. The root's claims name the node's address beside the archiver's
/// host ([`host_with_node`]), and a holder whose predecessor followed
/// another node puts nothing and ends its generation ([`NodeMoved`]),
/// unless told the node moved. `report` hears each thing worth telling an
/// operator.
pub fn follow(
    objects: Arc<dyn Objects>,
    key: Option<Key>,
    upstream: &Upstream,
    a: &NodeArchiving,
    stop: &AtomicBool,
    report: &(dyn Fn(&str) + Sync),
) -> io::Result<()> {
    let root = Root::open_or_make(objects, key, now_ms())?;
    let t = a.archiving.timings;
    let options = Options {
        kind: Kind::Archiver,
        host: host_with_node(&a.archiving.host, upstream.url()),
        version: a.archiving.version.clone(),
    };
    report(&format!(
        "following the node at {} into its root, claiming as {}",
        upstream.url(),
        options.host
    ));
    // Shared with the session's gate, which every put into a line asks;
    // dropped, it stops as `Fence::stop` does.
    let start = || Fence::start(Arc::clone(&root.line), t, options.clone()).map(Arc::new);
    let mut fence = start()?;
    let mut said = None;
    let mut failed_said: Option<Instant> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            drop(fence);
            return Ok(());
        }
        match fence.wait(t.poll(), |s| {
            matches!(s, Status::Holding { .. } | Status::Lost { .. })
        }) {
            Status::Holding { gen, after, .. } => {
                said = None;
                // Before anything is put: a refusal leaves no `.start` of
                // the root, so the next holder's predecessor is still the
                // generation that followed the node, and it refuses too.
                let held = match predecessors_node(&root, after, &options.host) {
                    Ok(None) => Ok(()),
                    Ok(Some(was)) if a.node_moved => {
                        report(&format!(
                            "generation {after} of the root followed the node at {was}; \
                             generation {gen} follows the node at {}, told it moved",
                            node_of(upstream.url())
                        ));
                        Ok(())
                    }
                    Ok(Some(was)) => Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        NodeMoved {
                            by: format!("generation {after} of the root"),
                            was,
                            now: node_of(upstream.url()),
                            ended: Some(gen),
                        },
                    )),
                    Err(e) => Err(e),
                };
                let held =
                    held.and_then(|()| hold(&root, &fence, gen, after, upstream, a, stop, report));
                match held {
                    // Before any tenant's put, or after every one returned:
                    // ended where it stands, so a next start takes the
                    // root at once.
                    Err(e) => {
                        let end = End {
                            change: 0,
                            time: now_ms(),
                        };
                        let _ = fence.end(end, ENDING);
                        return Err(e);
                    }
                    Ok(Held::Stopped) => return Ok(()),
                    Ok(Held::Lost(by)) => {
                        report(&format!(
                            "generation {by} holds the root: waiting as a standby"
                        ));
                        fence = start()?;
                    }
                }
            }
            Status::Lost { by } => {
                report(&format!(
                    "generation {by} holds the root: waiting as a standby"
                ));
                fence = start()?;
            }
            Status::Waiting { gen, .. } if said != Some(gen) => {
                said = Some(gen);
                report(&format!(
                    "generation {gen} holds the root: waiting as a standby, asking nothing, not \
                     connecting to the node"
                ));
            }
            _ => {
                if failed_said.is_none_or(|s| s.elapsed() >= SAY_EVERY) {
                    if let Some(e) = fence.failing(SAY_EVERY) {
                        report(&format!("waiting on the root; the last try failed: {e}"));
                        failed_said = Some(Instant::now());
                    }
                }
            }
        }
    }
}

/// Where a tenant's followed line stands: its end and time, its history,
/// whether it holds an image, the head of its chain, its last note's
/// number and word.
#[derive(Clone, Debug)]
struct Place {
    end: u64,
    time: u64,
    history: History,
    image: bool,
    head: u64,
    note: u64,
    word: Word,
}

impl Place {
    fn fresh(history: History) -> Place {
        Place {
            end: 0,
            time: 0,
            history,
            image: false,
            head: 0,
            note: 0,
            word: Word::None,
        }
    }
}

/// The writes received for a tenant and not yet put: from `first`.
struct Waiting {
    first: u64,
    times: Vec<u64>,
    records: Vec<u8>,
    since: Instant,
}

impl Waiting {
    fn new() -> Waiting {
        Waiting {
            first: 0,
            times: Vec::new(),
            records: Vec::new(),
            since: Instant::now(),
        }
    }
}

/// What a worker puts for a tenant, in the order the stream said it.
enum Op {
    Writes(Waiting),
    /// An image in scratch, of `history`.
    Image {
        path: PathBuf,
        seq: u64,
        len: u64,
        history: History,
    },
    History(History),
    Note {
        gone: bool,
        at: u64,
    },
    /// The tenant's next line, begun on `history`: the old one's writes
    /// put before it, its `.end` where this generation began it, and a
    /// `gone` note on it at `said` unless it says gone.
    NewLine {
        history: History,
        said: u64,
    },
    Settle,
    /// The settle pass's notes alone, owed until the stream said what it
    /// holds of the tenant.
    Notes,
    Roll,
    End,
}

/// What the stream and the ticker hand a tenant's worker.
struct Queue {
    ops: VecDeque<Op>,
    waiting: Waiting,
    /// In the workers' queue, or being worked.
    queued: bool,
}

/// What the tenant's worker keeps: the line followed -- opened when first
/// written to, so an idle tenant's costs no request -- and its writer.
struct Work {
    at: Option<LineAt>,
    line: Option<Arc<Line>>,
    place: Place,
    w: Option<LineWriter>,
}

impl Work {
    /// The line followed, opened where it was not: `None` where the tenant
    /// has none yet.
    fn line(&mut self, root: &Root) -> io::Result<Option<Arc<Line>>> {
        if self.line.is_none() {
            if let Some(at) = &self.at {
                let line = root.open_line(at)?.ok_or_else(|| {
                    io::Error::other(format!("{}/: its line is not there", at.label))
                })?;
                self.line = Some(Arc::new(line));
            }
        }
        Ok(self.line.clone())
    }
}

/// A tenant of the node.
struct Tenant {
    name: String,
    q: Mutex<Queue>,
    work: Mutex<Work>,
    /// Its writer's images and line, for the images beside, once begun.
    images: Mutex<Option<(Images, Arc<Line>)>>,
    /// The history and change the stream received last.
    followed: Mutex<(u64, u64)>,
    /// Written since its last image beside.
    written: AtomicBool,
    /// What the stream said of it since its hello: present, gone; when.
    said: Mutex<Option<(bool, u64)>>,
    /// The settle pass's notes owed, the stream having said nothing of it
    /// by `SETTLED`: answered once it does.
    unsettled: AtomicBool,
    /// The node's time of the oldest write of the segment being put, 0
    /// where none is: the lag.
    out: AtomicU64,
    spill: AtomicUsize,
    /// Passed over until the stream is made again: a record of it that
    /// did not take, or a line that is not this root's.
    broken: AtomicBool,
}

impl Tenant {
    fn new(name: &str, at: Option<LineAt>, line: Option<Arc<Line>>, place: Place) -> Tenant {
        Tenant {
            name: name.to_string(),
            q: Mutex::new(Queue {
                ops: VecDeque::new(),
                waiting: Waiting::new(),
                queued: false,
            }),
            followed: Mutex::new((place.history.current(), place.end)),
            work: Mutex::new(Work {
                at,
                line,
                place,
                w: None,
            }),
            images: Mutex::new(None),
            written: AtomicBool::new(false),
            said: Mutex::new(None),
            unsettled: AtomicBool::new(false),
            out: AtomicU64::new(0),
            spill: AtomicUsize::new(0),
            broken: AtomicBool::new(false),
        }
    }

    /// The node's time of its oldest write taken and not yet in the
    /// bucket: being put, waiting in an op, or waiting to be due.
    fn oldest(&self) -> Option<u64> {
        let out = self.out.load(Ordering::SeqCst);
        let q = lock(&self.q);
        let queued = q.ops.iter().filter_map(|op| match op {
            Op::Writes(w) => w.times.first().copied(),
            _ => None,
        });
        (out > 0)
            .then_some(out)
            .into_iter()
            .chain(queued)
            .chain(q.waiting.times.first().copied())
            .min()
    }
}

/// Where the stream stands for a tenant, the session's alone: what a
/// reconnect asks the node from.
struct Recv {
    at: u64,
    next: u64,
    history: History,
    image: bool,
    line: bool,
    word: Word,
}

/// Images that came on the stream, waiting in files for their puts: a
/// directory of the generation's own, removed as the session ends.
struct Scratch {
    dir: PathBuf,
    /// `lock` in `dir`, held while the session lives: a start finding it
    /// held leaves the directory to its archiver.
    lock: Option<File>,
    held: Mutex<u64>,
    freed: Condvar,
    most: u64,
    n: AtomicU64,
}

impl Scratch {
    /// A directory made new under `base`, named `name` and a number, its
    /// lock held -- every other of `name`'s there whose lock no archiver
    /// holds, an archiver's killed with its images waiting, removed first.
    /// A name made new and never another's: the temporary directory is
    /// every user's on a Unix, and a name there could be put first.
    fn new(base: &Path, name: &str, most: u64) -> io::Result<Scratch> {
        fennec_core::fs::create_dir_private(base)?;
        if let Ok(entries) = fs::read_dir(base) {
            for e in entries.flatten() {
                let path = e.path();
                let ours = e.file_name().to_str().is_some_and(|n| n.starts_with(name));
                // A link is no scratch of an archiver's: left as it is.
                if !ours || !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
                    continue;
                }
                match File::open(path.join("lock")) {
                    Ok(f) if f.try_lock().is_ok() => {
                        drop(f);
                        let _ = fs::remove_dir_all(&path);
                    }
                    Ok(_) => {}
                    // Made, and its archiver gone before it locked it: it
                    // holds nothing, and goes where it is empty.
                    Err(_) => {
                        let _ = fs::remove_dir(&path);
                    }
                }
            }
        }
        let dir = base.join(format!("{name}{:016x}", fennec_http::crypto::id_u64()));
        fennec_core::fs::create_dir_new(&dir)?;
        let lock = fennec_core::fs::create_private(&dir.join("lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        Ok(Scratch {
            dir,
            lock: Some(lock),
            held: Mutex::new(0),
            freed: Condvar::new(),
            most,
            n: AtomicU64::new(0),
        })
    }

    /// `len` bytes `fill` writes, into a file of their own once the images
    /// held leave room -- or none are held, for one larger than the budget.
    fn take(
        &self,
        len: u64,
        halt: &dyn Fn() -> bool,
        fill: &mut dyn FnMut(&mut File) -> io::Result<()>,
    ) -> io::Result<PathBuf> {
        let mut held = lock(&self.held);
        while *held > 0 && held.saturating_add(len) > self.most {
            if halt() {
                return Err(io::Error::other(
                    "stopped while images waited for their puts",
                ));
            }
            held = self
                .freed
                .wait_timeout(held, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        *held = held.saturating_add(len);
        drop(held);
        let path = self
            .dir
            .join(format!("{}.image", self.n.fetch_add(1, Ordering::SeqCst)));
        let made = (|| {
            let mut f = fennec_core::fs::create_private(&path)?;
            fill(&mut f)?;
            io::Write::flush(&mut f)
        })();
        match made {
            Ok(()) => Ok(path),
            Err(e) => {
                self.release(&path, len);
                Err(e)
            }
        }
    }

    fn release(&self, path: &PathBuf, len: u64) {
        let _ = fs::remove_file(path);
        let mut held = lock(&self.held);
        *held = held.saturating_sub(len);
        self.freed.notify_all();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Let go before the removal: Windows removes no file held open.
        drop(self.lock.take());
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Whether the root's lease is seen held: asked before each put into a
/// line ([`Gated`]), so that no put of the generation is first sent past
/// it -- not one op's first alone, whose later puts (a `.start`, its
/// history, a segment) could follow a slow one past the lease.
struct Gate {
    fence: Arc<Fence>,
    timings: Timings,
    /// Shut for good: the generation lost.
    lost: AtomicBool,
}

impl Gate {
    /// Open while the lease holds; waited for while a renewal is late, a
    /// lease and a tenth at most: past that, or the root lost, shut for
    /// good.
    fn open(&self) -> bool {
        let began = Instant::now();
        loop {
            if self.lost.load(Ordering::SeqCst) {
                return false;
            }
            match self.fence.status() {
                Status::Lost { .. } => break,
                _ if self.fence.reads_open() => return true,
                _ if began.elapsed() > self.timings.wait() => break,
                _ => std::thread::sleep(self.timings.poll().min(Duration::from_millis(100))),
            }
        }
        self.lost.store(true, Ordering::SeqCst);
        false
    }

    fn shut(key: &str) -> io::Error {
        io::Error::other(format!("{key}: not put, the root's lease not seen held"))
    }
}

/// The bucket under a root as a generation's session puts into its lines:
/// each create and delete -- and each part of one in parts -- once the
/// gate is open. Reads go as they are.
struct Gated {
    inner: Arc<dyn Objects>,
    gate: Arc<Gate>,
}

/// A body's bytes, each write once the gate is open: an upload in parts
/// stops at the first part past the lease, never completed.
struct GatedWrite<'a> {
    out: &'a mut dyn Write,
    gate: &'a Gate,
}

impl Write for GatedWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.gate.open() {
            true => self.out.write(buf),
            false => Err(Gate::shut("a part")),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl Objects for Gated {
    fn create(&self, key: &str, body: &[u8]) -> io::Result<Created> {
        match self.gate.open() {
            true => self.inner.create(key, body),
            false => Err(Gate::shut(key)),
        }
    }

    fn create_with(
        &self,
        key: &str,
        len: u64,
        fill: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Created> {
        if !self.gate.open() {
            return Err(Gate::shut(key));
        }
        let gate = &*self.gate;
        self.inner
            .create_with(key, len, &mut |out| fill(&mut GatedWrite { out, gate }))
    }

    fn get(&self, key: &str, most: u64, out: &mut dyn Write) -> io::Result<u64> {
        self.inner.get(key, most, out)
    }

    fn exists(&self, key: &str) -> io::Result<bool> {
        self.inner.exists(key)
    }

    fn list(
        &self,
        prefix: &str,
        after: &str,
        each: &mut dyn FnMut(&str, u64) -> bool,
    ) -> io::Result<()> {
        self.inner.list(prefix, after, each)
    }

    fn first(&self, prefix: &str) -> io::Result<Option<String>> {
        self.inner.first(prefix)
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        match self.gate.open() {
            true => self.inner.delete(key),
            false => Err(Gate::shut(key)),
        }
    }

    fn abort_uploads(&self, prefix: &str, stale: &dyn Fn(&str) -> bool) -> io::Result<usize> {
        self.inner.abort_uploads(prefix, stale)
    }
}

/// A generation's session over the root: what its threads share.
struct Session<'a> {
    /// The root, every put into a line through the gate.
    root: Root,
    gate: Arc<Gate>,
    fence: &'a Fence,
    gen: u64,
    a: &'a NodeArchiving,
    stop: &'a AtomicBool,
    report: &'a (dyn Fn(&str) + Sync),
    upstream: &'a Upstream,
    tenants: Mutex<BTreeMap<String, Arc<Tenant>>>,
    queue: Mutex<VecDeque<Arc<Tenant>>>,
    woke: Condvar,
    /// Workers on a tenant.
    busy: AtomicUsize,
    /// Stopping: every op is taken whatever its age, and a failed one is
    /// let go.
    finishing: AtomicBool,
    /// The workers may leave once the queue is empty.
    done: AtomicBool,
    /// Bytes of writes received and not yet put, across tenants.
    waiting: AtomicUsize,
    spilled: AtomicUsize,
    rolling: AtomicBool,
    due: Mutex<BinaryHeap<Reverse<(Instant, String)>>>,
    scratch: Scratch,
    taken: AtomicU64,
    claimed: Instant,
    /// Settle passes queued and not yet run.
    settling: AtomicUsize,
}

/// One of the session's threads, counted while it lives.
struct Alive<'a>(&'a AtomicUsize);

impl<'a> Alive<'a> {
    fn new(n: &'a AtomicUsize) -> Alive<'a> {
        n.fetch_add(1, Ordering::SeqCst);
        Alive(n)
    }
}

impl Drop for Alive<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Session<'_> {
    fn halted(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.lost()
    }

    /// The gate shut for good: the generation lost.
    fn lost(&self) -> bool {
        self.gate.lost.load(Ordering::SeqCst)
    }

    /// Whether the root's lease is seen held ([`Gate::open`]): past it,
    /// nothing more is put by this generation.
    fn gate(&self) -> bool {
        let open = self.gate.open();
        if !open {
            self.woke.notify_all();
        }
        open
    }

    fn tenant(&self, name: &str) -> Option<Arc<Tenant>> {
        lock(&self.tenants).get(name).cloned()
    }

    /// `op` after the writes waiting, in `t`'s order, and `t` queued.
    fn push(&self, t: &Arc<Tenant>, op: Op) {
        let mut q = lock(&t.q);
        if !q.waiting.times.is_empty() {
            let w = std::mem::replace(&mut q.waiting, Waiting::new());
            q.ops.push_back(Op::Writes(w));
        }
        q.ops.push_back(op);
        self.queued(t, q);
    }

    fn queued(&self, t: &Arc<Tenant>, mut q: MutexGuard<'_, Queue>) {
        if !q.queued {
            q.queued = true;
            drop(q);
            lock(&self.queue).push_back(Arc::clone(t));
            self.woke.notify_one();
        }
    }

    /// Queues `t` where its writes waiting are due.
    fn wake(&self, t: &Arc<Tenant>) {
        let q = lock(&t.q);
        if !q.waiting.times.is_empty() || !q.ops.is_empty() {
            self.queued(t, q);
        }
    }
}

/// Generation `gen` of the root held, its `.start` after `after`: the node
/// followed into the tenants' lines until stopped or lost.
#[allow(clippy::too_many_arguments)]
fn hold(
    root: &Root,
    fence: &Arc<Fence>,
    gen: u64,
    after: u64,
    upstream: &Upstream,
    a: &NodeArchiving,
    stop: &AtomicBool,
    report: &(dyn Fn(&str) + Sync),
) -> io::Result<Held> {
    let claimed = Instant::now();
    let gate = Arc::new(Gate {
        fence: Arc::clone(fence),
        timings: a.archiving.timings,
        lost: AtomicBool::new(false),
    });
    // Every line read, made and written through the gate: the lines the
    // takeover opens are the ones the session puts into.
    let lines = Root {
        objects: Arc::new(Gated {
            inner: Arc::clone(&root.objects),
            gate: Arc::clone(&gate),
        }),
        line: Arc::clone(&root.line),
    };
    let (places, broken) = takeover(&lines, gen, after, report)?;
    // Every earlier generation's uploads left in progress, in one listing
    // of the root rather than one a line, and again at `SETTLED`
    // (`images_beside`).
    writer::say_swept(sweep_root(&*root.objects, gen), report);
    let s = Session {
        root: lines,
        gate,
        fence,
        gen,
        a,
        stop,
        report,
        upstream,
        tenants: Mutex::new(BTreeMap::new()),
        queue: Mutex::new(VecDeque::new()),
        woke: Condvar::new(),
        busy: AtomicUsize::new(0),
        finishing: AtomicBool::new(false),
        done: AtomicBool::new(false),
        waiting: AtomicUsize::new(0),
        spilled: AtomicUsize::new(0),
        rolling: AtomicBool::new(false),
        due: Mutex::new(BinaryHeap::new()),
        scratch: Scratch::new(&a.scratch, &scratch_name(root), a.scratch_most)?,
        taken: AtomicU64::new(0),
        claimed,
        settling: AtomicUsize::new(0),
    };
    if !s.gate() {
        return Ok(Held::Lost(0));
    }
    let start = Start {
        change: 0,
        time: now_ms(),
        history: 0,
        after,
    };
    put_record(&root.line, Name::Start(gen), gen, &start.encode())?;
    let mut recv: BTreeMap<String, Recv> = BTreeMap::new();
    for (name, (at, line, place)) in places {
        recv.insert(
            name.clone(),
            Recv {
                at: place.end,
                next: place.end.saturating_add(1),
                history: place.history.clone(),
                image: place.image,
                line: true,
                word: place.word,
            },
        );
        let t = Tenant::new(&name, Some(at), line, place);
        lock(&s.tenants).insert(name, Arc::new(t));
    }
    report(&format!(
        "holding generation {gen} of the root: following the {} archived tenants of the node at \
         {} and every one it holds",
        recv.len(),
        upstream.url()
    ));
    let held = std::thread::scope(|sc| {
        let live = &*a.threads;
        for k in 0..WORKERS {
            let s = &s;
            let _ = std::thread::Builder::new()
                .name(format!("fennec-put-{k}"))
                .spawn_scoped(sc, move || {
                    let _alive = Alive::new(live);
                    worker(s)
                });
        }
        let _ = std::thread::Builder::new()
            .name("fennec-images".into())
            .spawn_scoped(sc, || {
                let _alive = Alive::new(live);
                images_beside(&s)
            });
        let _ = std::thread::Builder::new()
            .name("fennec-ticker".into())
            .spawn_scoped(sc, || {
                let _alive = Alive::new(live);
                ticker(&s)
            });
        let held = stream(&s, &mut recv, &broken);
        if !s.lost() {
            s.finishing.store(true, Ordering::SeqCst);
            let all: Vec<Arc<Tenant>> = lock(&s.tenants).values().cloned().collect();
            for t in &all {
                s.push(t, Op::End);
            }
        }
        // Every put returned -- landed, or given up after the client's
        // patience -- before the manifest and the root's `.end`.
        drained(&s);
        s.done.store(true, Ordering::SeqCst);
        s.woke.notify_all();
        held
    });
    match held {
        Held::Stopped if !s.lost() => {
            let ends = manifest(&s);
            if s.gate() {
                root.put_ends(gen, &ends)?;
                fence.end(
                    End {
                        change: 0,
                        time: now_ms(),
                    },
                    ENDING,
                )?;
                report(&format!(
                    "generation {gen} of the root ended: {} lines' places in its manifest",
                    ends.lines.len()
                ));
            }
            Ok(Held::Stopped)
        }
        Held::Stopped => Ok(Held::Stopped),
        Held::Lost(by) => Ok(Held::Lost(by)),
    }
}

/// Waits until no tenant has an op waiting or a put out.
fn drained(s: &Session<'_>) {
    loop {
        let idle = lock(&s.queue).is_empty() && s.busy.load(Ordering::SeqCst) == 0;
        if idle {
            let all: Vec<Arc<Tenant>> = lock(&s.tenants).values().cloned().collect();
            if all.iter().all(|t| !lock(&t.q).queued) {
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

type Places = BTreeMap<String, (LineAt, Option<Arc<Line>>, Place)>;

/// Every followed line's place, read after the claim: from the manifest
/// of the generation before, where it ended cleanly, for each line the
/// manifest holds; every other line's read whole, [`WORKERS`] at a time --
/// its `fennec-line` held to the root, its end, history, image and notes.
/// A line that does not read is passed over, said, the others going on.
fn takeover(
    root: &Root,
    gen: u64,
    after: u64,
    report: &(dyn Fn(&str) + Sync),
) -> io::Result<(Places, BTreeSet<String>)> {
    let lines = root.lines()?;
    let ends: BTreeMap<String, Ended> = match after {
        0 => BTreeMap::new(),
        h if View::read(&root.line)?.below(gen).ended(h) => match root.ends(h) {
            Ok(Some(e)) => e.lines.into_iter().map(|l| (l.tenant.clone(), l)).collect(),
            Ok(None) => BTreeMap::new(),
            Err(e) => {
                report(&format!(
                    "the manifest of generation {h} does not read: {e}"
                ));
                BTreeMap::new()
            }
        },
        _ => BTreeMap::new(),
    };
    let mut places = BTreeMap::new();
    let mut read: Vec<(String, Vec<LineAt>)> = Vec::new();
    for (tenant, ats) in lines {
        let highest = ats.last().map_or(0, |a| a.n);
        match ends.get(&tenant) {
            // Exact for what its generation put; a line numbered past it
            // landed after, and is read.
            Some(e) if e.n == highest => {
                let at = ats.last().cloned().expect("the highest");
                let history = History::decode(&e.history)
                    .map_err(|_| io::Error::other("a manifest's history read, then did not"))?;
                // Its line opened when first written to: an idle tenant's
                // place is the manifest's line alone.
                let place = Place {
                    end: e.end,
                    time: e.time,
                    history,
                    image: e.image,
                    head: e.head,
                    note: e.note,
                    word: e.word,
                };
                places.insert(tenant, (at, None, place));
            }
            _ => read.push((tenant, ats)),
        }
    }
    let next = AtomicUsize::new(0);
    let out: Mutex<Places> = Mutex::new(BTreeMap::new());
    let broken: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    let failed: Mutex<Option<io::Error>> = Mutex::new(None);
    std::thread::scope(|sc| {
        for _ in 0..WORKERS.min(read.len()) {
            sc.spawn(|| loop {
                let Some((tenant, ats)) = read.get(next.fetch_add(1, Ordering::SeqCst)) else {
                    return;
                };
                match place_of(root, ats) {
                    Ok(Some((at, line, place))) => {
                        lock(&out).insert(tenant.clone(), (at, Some(Arc::new(line)), place));
                    }
                    Ok(None) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::InvalidData | io::ErrorKind::AlreadyExists
                        ) =>
                    {
                        report(&format!("tenant `{tenant}`: {e}; not archived"));
                        lock(&broken).insert(tenant.clone());
                    }
                    Err(e) => {
                        lock(&failed).get_or_insert(e);
                    }
                }
            });
        }
    });
    if let Some(e) = failed.into_inner().unwrap_or_else(|e| e.into_inner()) {
        return Err(e);
    }
    places.extend(out.into_inner().unwrap_or_else(|e| e.into_inner()));
    Ok((
        places,
        broken.into_inner().unwrap_or_else(|e| e.into_inner()),
    ))
}

/// A tenant's followed line and its place: the highest-numbered of `ats`
/// that began, read after a crash.
fn place_of(root: &Root, ats: &[LineAt]) -> io::Result<Option<(LineAt, Line, Place)>> {
    for at in ats.iter().rev() {
        if root.began(at)?.is_none() {
            continue;
        }
        let Some(line) = root.open_line(at)? else {
            continue;
        };
        let view = View::read(&line)?;
        let (end, time) = line_end(&line, &view)?;
        let history = line_history(&line, &view)?;
        let (word, note) = root::last_word(&line)?;
        let image = line.objects.first(names::IMAGES)?.is_some();
        let place = Place {
            end,
            time,
            history,
            image,
            head: view.head().unwrap_or(0),
            note,
            word,
        };
        return Ok(Some((at.clone(), line, place)));
    }
    Ok(None)
}

/// [`place_of`]'s end and time: the requests a takeover reads a line
/// with after a crash, which the tests count.
#[doc(hidden)]
pub fn line_place(root: &Root, ats: &[LineAt]) -> io::Result<Option<(u64, u64)>> {
    Ok(place_of(root, ats)?.map(|(_, _, p)| (p.end, p.time)))
}

/// The node's streams, one after another until stopped or lost; a stream
/// that ends is opened again from where the stream stood.
fn stream(s: &Session<'_>, recv: &mut BTreeMap<String, Recv>, broken: &BTreeSet<String>) -> Held {
    let mut broken = broken.clone();
    let mut pause = Duration::from_millis(100);
    loop {
        if s.stop.load(Ordering::SeqCst) {
            return Held::Stopped;
        }
        if s.lost() {
            return Held::Lost(s.gen.saturating_add(1));
        }
        match session(s, recv, &mut broken) {
            Ok(()) => pause = Duration::from_millis(100),
            Err(e) => {
                if !s.halted() {
                    (s.report)(&format!("{e}; connecting again"));
                }
                pause = (pause * 2).min(Duration::from_secs(5));
            }
        }
        let until = Instant::now() + pause;
        while Instant::now() < until && !s.halted() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// One stream of the node's, asked from where the stream stands for every
/// tenant, read until stopped or lost. A tenant passed over in the last
/// stream is taken again from what its line holds, as the directory's
/// session reads every archive again at each stream.
fn session(
    s: &Session<'_>,
    recv: &mut BTreeMap<String, Recv>,
    broken: &mut BTreeSet<String>,
) -> io::Result<()> {
    let all: Vec<Arc<Tenant>> = lock(&s.tenants).values().cloned().collect();
    for t in all.iter().filter(|t| t.broken.load(Ordering::SeqCst)) {
        again(s, t, recv);
    }
    let mut body = String::new();
    for (name, r) in recv.iter() {
        if broken.contains(name)
            || s.tenant(name)
                .is_some_and(|t| t.broken.load(Ordering::SeqCst))
        {
            continue;
        }
        body.push_str(&format!(
            "{name} {} {:016x} {}\n",
            r.at,
            r.history.current(),
            u8::from(!r.image)
        ));
    }
    let mut rx = open(s.upstream, &body)?;
    if !matches!(rx.receive()?, NodeMessage::Node) {
        return Err(io::Error::other("the node did not say hello"));
    }
    loop {
        if s.halted() {
            return Ok(());
        }
        // Writes waiting past their bound: the socket is not read until
        // puts catch up, which the node's stream answers by holding writes
        // for no tenant.
        while s.waiting.load(Ordering::SeqCst) >= s.a.waiting_most && !s.halted() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let message = rx.receive()?;
        message_in(s, &mut rx, recv, broken, message)?;
    }
}

/// A tenant passed over taken again: what it had waiting let go, and the
/// stream's place for it its line's -- the end put, its history and image
/// -- or none where it has no line yet, so the node is asked from what the
/// bucket holds.
fn again(s: &Session<'_>, t: &Arc<Tenant>, recv: &mut BTreeMap<String, Recv>) {
    let work = lock(&t.work);
    {
        let mut q = lock(&t.q);
        let ops = std::mem::take(&mut q.ops);
        let waiting = std::mem::replace(&mut q.waiting, Waiting::new());
        drop(q);
        for op in ops {
            let_go(s, op);
        }
        let_go(s, Op::Writes(waiting));
    }
    let p = &work.place;
    match work.at {
        None => {
            recv.remove(&t.name);
        }
        Some(_) => {
            recv.insert(
                t.name.clone(),
                Recv {
                    at: p.end,
                    next: p.end.saturating_add(1),
                    history: p.history.clone(),
                    image: p.image,
                    line: true,
                    word: p.word,
                },
            );
        }
    }
    *lock(&t.followed) = (p.history.current(), p.end);
    t.broken.store(false, Ordering::SeqCst);
    (s.report)(&format!(
        "tenant `{}`: taken again from change {}",
        t.name, p.end
    ));
}

/// The settle pass's notes, owed to `t` since `SETTLED` came before the
/// stream said anything of it, queued now that it did.
fn heard(s: &Session<'_>, t: &Arc<Tenant>) {
    if t.unsettled.swap(false, Ordering::SeqCst) {
        s.push(t, Op::Notes);
    }
}

/// One message of the node's into the tenants' queues.
fn message_in(
    s: &Session<'_>,
    rx: &mut Receiver,
    recv: &mut BTreeMap<String, Recv>,
    broken: &mut BTreeSet<String>,
    message: NodeMessage,
) -> io::Result<()> {
    let passed = |name: &str, broken: &BTreeSet<String>| {
        broken.contains(name)
            || s.tenant(name)
                .is_some_and(|t| t.broken.load(Ordering::SeqCst))
    };
    match message {
        NodeMessage::Hello { name, .. } if fennec_http::tenants::a_device(&name) => {
            if broken.insert(name.clone()) {
                (s.report)(&format!(
                    "tenant `{name}`: a device's name on Windows, no tenant's on any system \
                     since: not archived"
                ));
            }
        }
        NodeMessage::Hello { name, .. } if passed(&name, broken) => {}
        NodeMessage::Hello {
            name,
            seq,
            at: said,
            lineage,
            image,
        } => {
            let theirs = History {
                lineage,
                following: false,
            };
            let t = match s.tenant(&name) {
                Some(t) => t,
                None => {
                    let t = Arc::new(Tenant::new(&name, None, None, Place::fresh(theirs.clone())));
                    lock(&s.tenants).insert(name.clone(), Arc::clone(&t));
                    t
                }
            };
            let r = recv.entry(name.clone()).or_insert(Recv {
                at: 0,
                next: 1,
                history: History::default(),
                image: false,
                line: false,
                word: Word::None,
            });
            match image {
                None => {
                    if !r.line {
                        return Err(io::Error::other(format!(
                            "the node said hello to tenant `{name}` with no image, which no line \
                             holds"
                        )));
                    }
                    let place = (r.at, &r.history, r.image);
                    Took::judge(place, &theirs, seq, false, &mut || Ok(None))?;
                    if theirs.lineage != r.history.lineage {
                        s.push(&t, Op::History(theirs.clone()));
                        r.history = theirs;
                    }
                }
                Some(len) => {
                    // A bucket's line keeps no image's history apart to
                    // read: a crash between an image and the history after
                    // it is judged diverged, and begins the next line --
                    // nothing lost, a line more.
                    let took = match r.line {
                        true => {
                            let place = (r.at, &r.history, r.image);
                            Took::judge(place, &theirs, seq, true, &mut || Ok(None))?
                        }
                        false => Took::Diverged,
                    };
                    let halt = || s.halted();
                    let path = s.scratch.take(len, &halt, &mut |f| rx.take_image(f))?;
                    if took == Took::Diverged {
                        s.push(
                            &t,
                            Op::NewLine {
                                history: theirs.clone(),
                                said,
                            },
                        );
                        r.word = Word::None;
                        r.line = true;
                    }
                    s.push(
                        &t,
                        Op::Image {
                            path,
                            seq,
                            len,
                            history: theirs.clone(),
                        },
                    );
                    r.at = seq;
                    r.history = theirs;
                    r.image = true;
                }
            }
            r.next = r.at.saturating_add(1);
            if r.word == Word::Gone {
                s.push(
                    &t,
                    Op::Note {
                        gone: false,
                        at: said,
                    },
                );
                r.word = Word::Back;
            }
            *lock(&t.said) = Some((true, said));
            heard(s, &t);
            *lock(&t.followed) = (r.history.current(), r.at);
        }
        NodeMessage::Writes { name, .. } if passed(&name, broken) => {}
        NodeMessage::Writes {
            name,
            first,
            times,
            records,
        } => {
            let (Some(t), Some(r)) = (s.tenant(&name), recv.get_mut(&name)) else {
                return Err(io::Error::other(format!(
                    "the node sent tenant `{name}`'s writes before its hello"
                )));
            };
            if first != r.next {
                return Err(io::Error::other(format!(
                    "the node sent tenant `{name}`'s change {first} where {} was next",
                    r.next
                )));
            }
            let mut n = 0u64;
            for (_, record) in archive::batch_writes(&times, &records)? {
                n = n.saturating_add(fennec_core::engine::writes_in(record).unwrap_or(1).max(1));
            }
            r.next = first.saturating_add(n);
            r.at = r.next.saturating_sub(1);
            let bytes = records.len().saturating_add(times.len().saturating_mul(8));
            s.waiting.fetch_add(bytes, Ordering::SeqCst);
            s.taken.fetch_add(n, Ordering::SeqCst);
            let mut q = lock(&t.q);
            let fresh = q.waiting.times.is_empty();
            if fresh {
                q.waiting.first = first;
                q.waiting.since = Instant::now();
            }
            q.waiting.times.extend_from_slice(&times);
            q.waiting.records.extend_from_slice(&records);
            let full = q.waiting.records.len() >= PLAIN_MOST;
            drop(q);
            if fresh {
                let due = Instant::now() + s.a.archiving.put_every;
                lock(&s.due).push(Reverse((due, name.clone())));
            }
            if full {
                s.wake(&t);
            }
            *lock(&t.followed) = (r.history.current(), r.at);
        }
        NodeMessage::Lineage { name, .. } if passed(&name, broken) => {}
        NodeMessage::Lineage { name, lineage } => {
            if let (Some(t), Some(r)) = (s.tenant(&name), recv.get_mut(&name)) {
                let theirs = History {
                    lineage,
                    following: false,
                };
                s.push(&t, Op::History(theirs.clone()));
                r.history = theirs;
                *lock(&t.followed) = (r.history.current(), r.at);
            }
        }
        NodeMessage::Gone(name, _) if passed(&name, broken) => {}
        NodeMessage::Gone(name, at) => {
            let at = at.unwrap_or_else(now_ms);
            if let (Some(t), Some(r)) = (s.tenant(&name), recv.get_mut(&name)) {
                if r.line && r.word != Word::Gone {
                    s.push(&t, Op::Note { gone: true, at });
                    r.word = Word::Gone;
                    (s.report)(&format!(
                        "tenant `{name}` is no longer on the node: its line is kept, and no \
                         longer followed"
                    ));
                }
                *lock(&t.said) = Some((false, at));
                heard(s, &t);
            }
        }
        NodeMessage::Alive => {}
        NodeMessage::End(why) => return Err(io::Error::other(why)),
        NodeMessage::Node => return Err(io::Error::other("the node said hello twice")),
    }
    Ok(())
}

/// A put worker: takes a queued tenant, and puts what it has in order
/// until it has nothing due.
fn worker(s: &Session<'_>) {
    loop {
        let t = {
            let mut q = lock(&s.queue);
            loop {
                if let Some(t) = q.pop_front() {
                    s.busy.fetch_add(1, Ordering::SeqCst);
                    break t;
                }
                if s.done.load(Ordering::SeqCst) {
                    return;
                }
                q = s
                    .woke
                    .wait_timeout(q, Duration::from_millis(50))
                    .unwrap_or_else(|e| e.into_inner())
                    .0;
            }
        };
        work_on(s, &t);
        s.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

/// `t`'s ops put in order, and its writes waiting where they are due.
fn work_on(s: &Session<'_>, t: &Arc<Tenant>) {
    let mut work = lock(&t.work);
    loop {
        let op = {
            let mut q = lock(&t.q);
            if let Some(op) = q.ops.pop_front() {
                op
            } else if !q.waiting.times.is_empty()
                && (q.waiting.since.elapsed() >= s.a.archiving.put_every
                    || q.waiting.records.len() >= PLAIN_MOST
                    || s.finishing.load(Ordering::SeqCst))
            {
                Op::Writes(std::mem::replace(&mut q.waiting, Waiting::new()))
            } else {
                q.queued = false;
                return;
            }
        };
        if let Op::Writes(w) = &op {
            t.out
                .store(w.times.first().copied().unwrap_or(0), Ordering::SeqCst);
        }
        let mut pause = Duration::from_millis(100);
        loop {
            if t.broken.load(Ordering::SeqCst) || s.lost() {
                let_go(s, op);
                break;
            }
            if !s.gate() {
                let_go(s, op);
                break;
            }
            match put(s, t, &mut work, &op) {
                Ok(()) => {
                    let_go(s, op);
                    break;
                }
                // The gate shut under a put: nothing more of this
                // generation goes.
                Err(_) if s.lost() => {
                    s.woke.notify_all();
                    let_go(s, op);
                    break;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::InvalidData | io::ErrorKind::AlreadyExists
                    ) =>
                {
                    (s.report)(&format!(
                        "tenant `{}`: {e}; not archived until the node is followed again",
                        t.name
                    ));
                    t.broken.store(true, Ordering::SeqCst);
                    let_go(s, op);
                    break;
                }
                Err(e) if s.finishing.load(Ordering::SeqCst) => {
                    (s.report)(&format!(
                        "tenant `{}`: {e}; let go as the archiver stops",
                        t.name
                    ));
                    let_go(s, op);
                    break;
                }
                Err(e) => {
                    (s.report)(&format!("tenant `{}`: {e}; trying again", t.name));
                    let until = Instant::now() + pause;
                    while Instant::now() < until && !s.halted() {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    pause = (pause * 2).min(Duration::from_secs(5));
                }
            }
        }
        t.out.store(0, Ordering::SeqCst);
    }
}

/// What an op held, let go: its writes' bytes, its image's scratch.
fn let_go(s: &Session<'_>, op: Op) {
    match op {
        Op::Settle => {
            if s.settling.fetch_sub(1, Ordering::SeqCst) == 1 {
                (s.report)("settled every line");
            }
        }
        Op::Writes(w) => {
            let bytes = w
                .records
                .len()
                .saturating_add(w.times.len().saturating_mul(8));
            s.waiting.fetch_sub(bytes, Ordering::SeqCst);
        }
        Op::Image { path, len, .. } => s.scratch.release(&path, len),
        _ => {}
    }
}

/// `t`'s line begun in this generation where it is not: its `.start` at
/// the end this generation read for it, `after` the head that read found,
/// and its first history -- just before the first data object.
fn begun<'w>(s: &Session<'_>, t: &Tenant, work: &'w mut Work) -> io::Result<&'w mut LineWriter> {
    if work.w.is_none() {
        let line = work
            .line(&s.root)?
            .ok_or_else(|| io::Error::other("a tenant's write before its line was made"))?;
        let p = &work.place;
        let start = Start {
            change: p.end,
            time: p.time,
            history: p.history.current(),
            after: p.head,
        };
        let w = LineWriter::begin_in_root(Arc::clone(&line), s.gen, start, &p.history)?;
        *lock(&t.images) = Some((w.images(), line));
        work.place.head = s.gen;
        work.w = Some(w);
    }
    Ok(work.w.as_mut().expect("begun above"))
}

/// One op of `t`'s put.
fn put(s: &Session<'_>, t: &Tenant, work: &mut Work, op: &Op) -> io::Result<()> {
    match op {
        Op::Writes(waiting) => {
            let w = begun(s, t, work)?;
            w.flush()?;
            let (first, times, records) = after(waiting, w.at())?;
            if !times.is_empty() {
                w.segment(first, &times, &records)?;
                t.written.store(true, Ordering::SeqCst);
            }
            if w.roll_due(ROLL_EVERY) {
                w.roll()?;
            }
            spilled(s, t, work);
            placed(work);
        }
        Op::Image {
            path,
            seq,
            len,
            history,
        } => {
            let w = begun(s, t, work)?;
            w.flush()?;
            let mut f = File::open(path)?;
            w.images()
                .image(*seq, *len, &mut |out| io::copy(&mut f, out).map(|_| ()))?;
            w.imaged(*seq)?;
            if history.lineage != work.place.history.lineage {
                if let Some(w) = work.w.as_mut() {
                    w.history(history)?;
                }
                work.place.history = history.clone();
            }
            work.place.image = true;
            spilled(s, t, work);
            placed(work);
        }
        Op::History(h) => {
            if h.lineage != work.place.history.lineage {
                begun(s, t, work)?.history(h)?;
                work.place.history = h.clone();
            }
        }
        Op::Note { gone, at } => note(s, work, *gone, *at)?,
        Op::NewLine { history, said } => new_line(s, t, work, history, *said)?,
        Op::Settle => settle(s, t, work)?,
        Op::Notes => settle_notes(s, t, work)?,
        Op::Roll => {
            if let Some(w) = work.w.as_mut() {
                w.roll()?;
            }
            spilled(s, t, work);
        }
        Op::End => {
            if let (Some(w), Some(line)) = (work.w.as_mut(), work.line.as_ref()) {
                w.flush()?;
                let end = End {
                    change: w.at(),
                    time: w.latest(),
                };
                put_record(line, Name::End(s.gen), s.gen, &end.encode())?;
                work.place.end = end.change;
                work.place.time = end.time;
            }
        }
    }
    Ok(())
}

/// The place moved to where the writer stands.
fn placed(work: &mut Work) {
    if let Some(w) = &work.w {
        work.place.end = w.at();
        work.place.time = w.latest();
    }
}

/// The writes of `w` after `at`: a segment an earlier put of this op could
/// not answer landed since, and the writer goes on after it.
fn after(w: &Waiting, at: u64) -> io::Result<(u64, Vec<u64>, Vec<u8>)> {
    let (mut seq, mut times, mut bytes) = (w.first, 0usize, 0usize);
    for (_, record) in archive::batch_writes(&w.times, &w.records)? {
        if seq > at {
            break;
        }
        seq = seq.saturating_add(fennec_core::engine::writes_in(record).unwrap_or(1).max(1));
        times += 1;
        bytes += record.len();
    }
    Ok((seq, w.times[times..].to_vec(), w.records[bytes..].to_vec()))
}

/// The writer's spill noted, and the largest spills across tenants rolled
/// up early once their sum is past its budget, until under half of it.
fn spilled(s: &Session<'_>, t: &Tenant, work: &Work) {
    let now = work.w.as_ref().map_or(0, |w| w.spilled());
    let was = t.spill.swap(now, Ordering::SeqCst);
    let sum = match now >= was {
        true => s.spilled.fetch_add(now - was, Ordering::SeqCst) + (now - was),
        false => s.spilled.fetch_sub(was - now, Ordering::SeqCst) - (was - now),
    };
    if sum <= s.a.spill_most || s.rolling.swap(true, Ordering::SeqCst) {
        return;
    }
    let mut all: Vec<(usize, Arc<Tenant>)> = lock(&s.tenants)
        .values()
        .map(|t| (t.spill.load(Ordering::SeqCst), Arc::clone(t)))
        .filter(|(n, _)| *n > 0)
        .collect();
    all.sort_by_key(|(n, _)| Reverse(*n));
    let mut left = sum;
    for (n, other) in all {
        if left <= s.a.spill_most / 2 {
            break;
        }
        s.push(&other, Op::Roll);
        left = left.saturating_sub(n);
    }
    s.rolling.store(false, Ordering::SeqCst);
}

/// A note put after the line's last, numbered on: a create that meets
/// another's note of the number lists again.
fn note(s: &Session<'_>, work: &mut Work, gone: bool, at: u64) -> io::Result<()> {
    let Some(line) = work.line(&s.root)? else {
        return Ok(());
    };
    loop {
        let n = work.place.note.saturating_add(1);
        match root::put_note(&line, n, s.gen, Note { gone, at })? {
            Created::Created | Created::Ours => {
                work.place.note = n;
                work.place.word = if gone { Word::Gone } else { Word::Back };
                return Ok(());
            }
            Created::Theirs => {
                let highest = root::notes(&line)?.iter().map(|n| n.0).max().unwrap_or(n);
                work.place.note = highest.max(n);
            }
        }
    }
}

/// The tenant's next line, begun on `history`: the line followed so far
/// ended where this generation began it and noted gone, then the next
/// number's record -- adopted where one there names the history, the next
/// number taken otherwise -- and its `fennec-line`, the other kind's record
/// looked for first.
fn new_line(
    s: &Session<'_>,
    t: &Tenant,
    work: &mut Work,
    history: &History,
    said: u64,
) -> io::Result<()> {
    let mut n = 1;
    if let Some(at) = work.at.clone() {
        if let (Some(w), Some(line)) = (work.w.as_mut(), work.line.as_ref()) {
            w.flush()?;
            let end = End {
                change: w.at(),
                time: w.latest(),
            };
            put_record(line, Name::End(s.gen), s.gen, &end.encode())?;
        }
        if work.place.word != Word::Gone {
            note(s, work, true, said)?;
        }
        (s.report)(&format!(
            "tenant `{}`: the node's copy is on a history that does not lead from its line {} \
             -- restored to an earlier moment, or another tenant of the name; the line is kept, \
             and its next begins",
            t.name, at.label
        ));
        n = at.n.saturating_add(1);
    }
    let rec = TenantLine {
        tenant: t.name.clone(),
        made: now_ms(),
        gen: s.gen,
        history: history.current(),
    };
    loop {
        if n > crate::bucket_line::records::LINE_MOST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the tenant's lines are past their count",
            ));
        }
        match s.root.put_record(n, &rec)? {
            Created::Created | Created::Ours => break,
            Created::Theirs => match s.root.record(&t.name, n)? {
                // A record of the number this generation wanted, of an
                // earlier one that never began the line: adopted.
                Some(r) if r.history == rec.history => break,
                _ => n = n.saturating_add(1),
            },
        }
    }
    let at = LineAt {
        tenant: t.name.clone(),
        n,
        label: root::label(&t.name, n),
    };
    let line = s.root.make_line(&at, now_ms())?;
    *lock(&t.images) = None;
    work.at = Some(at);
    work.line = Some(Arc::new(line));
    work.place = Place::fresh(history.clone());
    work.w = None;
    Ok(())
}

/// The settle pass for `t`, once a generation at [`root::SETTLED`] after
/// its claim: a `.start` that landed since the read in a line this
/// generation has not begun is answered by beginning it -- its `.start`
/// after the head the read found takes the late one off the chain -- and a
/// last note standing that says other than the stream since its hello by a
/// note saying what the stream said -- once it said anything of the
/// tenant: a stream not yet made by `SETTLED`, or one that has not come to
/// the tenant, owes the notes until it does ([`heard`]). Two listings a
/// line; a GET only where a note landed that this generation did not read
/// or write.
fn settle(s: &Session<'_>, t: &Tenant, work: &mut Work) -> io::Result<()> {
    let Some(at) = work.at.clone() else {
        return Ok(());
    };
    if work.w.is_none() {
        let mut head = 0;
        s.root
            .objects_of(&at.label)
            .list(names::GENS, "", &mut |k, _| {
                if let Some(Name::Start(g)) = Name::parse(k) {
                    head = head.max(g);
                }
                true
            })?;
        if head > work.place.head {
            begun(s, t, work)?;
        }
    }
    // Owed first, then looked at: a hello landing between is answered
    // here or by its own [`heard`], never by neither.
    t.unsettled.store(true, Ordering::SeqCst);
    if lock(&t.said).is_some() && t.unsettled.swap(false, Ordering::SeqCst) {
        settle_notes(s, t, work)?;
    }
    Ok(())
}

/// The settle pass's notes for `t`: its last note standing, where it says
/// other than the stream said since its hello, answered by a note saying
/// what the stream said.
fn settle_notes(s: &Session<'_>, t: &Tenant, work: &mut Work) -> io::Result<()> {
    let Some(at) = work.at.clone() else {
        return Ok(());
    };
    let objects = s.root.objects_of(&at.label);
    let mut listed = Vec::new();
    objects.list(names::NOTES, "", &mut |k, _| {
        if let Some(Name::Presence { n, gen }) = Name::parse(k) {
            listed.push((n, gen));
        }
        true
    })?;
    let highest = listed.iter().map(|n| n.0).max().unwrap_or(0);
    let word = match root::standing(&listed).last() {
        None => Word::None,
        // The last this generation read or wrote, and none after it.
        Some(&(n, _)) if n == work.place.note && highest == n => work.place.word,
        Some(&(n, gen)) => {
            let line = work.line(&s.root)?.expect("a line at a label");
            match root::read_note(&line, n, gen)? {
                Some(note) if note.gone => Word::Gone,
                Some(_) => Word::Back,
                None => work.place.word,
            }
        }
    };
    work.place.note = work.place.note.max(highest);
    work.place.word = word;
    let said = *lock(&t.said);
    match said {
        Some((true, at)) if word == Word::Gone => note(s, work, false, at)?,
        Some((false, at)) if word != Word::Gone => note(s, work, true, at)?,
        _ => {}
    }
    Ok(())
}

/// Every earlier generation's uploads in parts under the root, in one
/// listing: a tenant line's at a generation below `gen`; none of `.node/`'s
/// or a probe's, which no generation names.
fn sweep_root(objects: &dyn Objects, gen: u64) -> io::Result<usize> {
    objects.abort_uploads("", &|k| match RootKey::parse(k) {
        Some(RootKey::Tenant { name, .. }) => name.gen().is_some_and(|g| g < gen),
        _ => false,
    })
}

/// The ticker: tenants whose writes are due queued, the settle pass begun
/// at its time, the gate shut once the fence sees the root lost, and the
/// writes taken and the lag said every `say_every`.
fn ticker(s: &Session<'_>) {
    let mut settled = false;
    let mut told = Instant::now();
    while !s.done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5).max(s.a.archiving.put_every / 20));
        let now = Instant::now();
        loop {
            let name = {
                let mut due = lock(&s.due);
                match due.peek() {
                    Some(Reverse((at, _))) if *at <= now => due.pop().map(|Reverse((_, n))| n),
                    _ => None,
                }
            };
            let Some(name) = name else { break };
            if let Some(t) = s.tenant(&name) {
                s.wake(&t);
            }
        }
        if !settled && now >= s.claimed + s.a.settle && !s.halted() {
            settled = true;
            // The records landed late answer nothing: a line that never
            // began is no line. Listed, as the next holder lists them.
            let _ = s.root.lines();
            // Every tenant's, a worker's turn each: one with no line yet
            // has nothing to settle.
            let all: Vec<Arc<Tenant>> = lock(&s.tenants).values().cloned().collect();
            s.settling.store(all.len(), Ordering::SeqCst);
            if all.is_empty() {
                (s.report)("settled every line: none");
            }
            for t in &all {
                s.push(t, Op::Settle);
            }
        }
        // Lost with nothing to put: the stream let go of rather than kept
        // open on the node until a write comes.
        if !s.lost() && matches!(s.fence.status(), Status::Lost { .. }) {
            s.gate();
        }
        if told.elapsed() >= s.a.say_every {
            told = Instant::now();
            let taken = s.taken.swap(0, Ordering::SeqCst);
            let all: Vec<Arc<Tenant>> = lock(&s.tenants).values().cloned().collect();
            let oldest = all.iter().filter_map(|t| t.oldest()).min();
            // No fence holds the node's writes back, so the log is what
            // tells an operator how far behind the bucket is.
            let lag = match oldest {
                Some(at) => format!(
                    "the oldest not yet in the bucket {:.1} s old",
                    now_ms().saturating_sub(at) as f64 / 1000.0
                ),
                None => "every one taken in the bucket".into(),
            };
            if taken > 0 || oldest.is_some() {
                (s.report)(&format!(
                    "{taken} writes taken across the node's tenants; {lag}"
                ));
            }
        }
    }
}

/// Every `image_every`, each tenant written since its last image imaged
/// in turn from its own stream on the node -- held to the history the
/// main stream received last for it -- and its line let go of under
/// `keep` after: an idle tenant is neither imaged nor pruned, a load of
/// its mark a pass. A written tenant is owed its image until one is put:
/// its mark is taken only as the image is asked for, while reads are
/// open, and put back where the image fails, the next pass taking it
/// (`a_failed_image_is_taken_at_the_next_pass`); a pass that finds reads
/// closed waits for them, one they closed under goes on from that tenant
/// once they open, saying so (`a_pass_a_lapse_cuts_goes_on_once_reads_open`).
/// Taken before reads were asked, as it was, the mark went with a lease's
/// moment of lapse, and a tenant written once was never imaged until it
/// was written again. A tenant the stream says is gone is asked nothing,
/// its mark kept for its return: the node answers 404 for it, and a mark
/// put back at each failure would ask at every pass for as long as the
/// generation runs (`a_tenant_gone_from_the_node_is_asked_no_image`).
fn images_beside(s: &Session<'_>) {
    let a = &s.a.archiving;
    let mut last = Instant::now();
    let mut cut = false;
    let mut swept = false;
    while !s.done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(50));
        // The uploads earlier generations left swept again at `SETTLED`,
        // when none of their requests can land: a begin that passed its
        // gate before the claim and landed after the takeover's listing
        // left one no sweep saw before the next takeover's (an outside
        // review, 20 December 2026). Here, not the ticker's: a listing
        // waits on the store, and the ticker wakes the tenants' writes.
        if !swept && Instant::now() >= s.claimed + s.a.settle {
            swept = true;
            if !s.halted() {
                writer::say_swept(sweep_root(&*s.root.objects, s.gen), s.report);
            }
        }
        if (!cut && last.elapsed() < a.image_every)
            || s.halted()
            || s.finishing.load(Ordering::SeqCst)
            || !s.fence.reads_open()
        {
            continue;
        }
        last = Instant::now();
        cut = false;
        let all: Vec<Arc<Tenant>> = lock(&s.tenants).values().cloned().collect();
        for t in all {
            if s.halted() || s.finishing.load(Ordering::SeqCst) {
                break;
            }
            if !t.written.load(Ordering::SeqCst) || matches!(*lock(&t.said), Some((false, _))) {
                continue;
            }
            if !s.fence.reads_open() {
                (s.report)(&format!(
                    "images: the root's lease not seen held; the pass goes on from tenant `{}` \
                     once it is",
                    t.name
                ));
                cut = true;
                break;
            }
            let Some((images, line)) = lock(&t.images).clone() else {
                continue;
            };
            if !t.written.swap(false, Ordering::SeqCst) {
                continue;
            }
            let took = image_of(s, &t, &images);
            if took.is_err() {
                t.written.store(true, Ordering::SeqCst);
            }
            match took {
                Ok(seq) => {
                    (s.report)(&format!("tenant `{}`: image at change {seq}", t.name));
                    if let Some(keep) = a.keep {
                        let keep = u64::try_from(keep.as_millis()).unwrap_or(u64::MAX);
                        if let Err(e) = crate::bucket_line::prune::prune(&line, keep, now_ms()) {
                            (s.report)(&format!("tenant `{}`: prune: {e}", t.name));
                        }
                    }
                }
                Err(e) => (s.report)(&format!(
                    "tenant `{}`: image: {e}; trying again at the next pass",
                    t.name
                )),
            }
        }
    }
}

/// An image of `t` from its own stream on the node, put where its history
/// leads from what the main stream received last.
fn image_of(s: &Session<'_>, t: &Tenant, images: &Images) -> io::Result<u64> {
    let (id, at) = *lock(&t.followed);
    let url = format!("{}/t/{}", s.upstream.url(), t.name);
    let up = Upstream::new(&url, s.upstream.token.as_str().to_string())
        .map_err(io::Error::other)?
        .archiving();
    let mut rx = up.open(0, 0, true)?;
    let Message::Hello {
        image: true,
        seq,
        lineage,
        ..
    } = rx.receive()?
    else {
        return Err(io::Error::other("the node sent no image"));
    };
    let theirs = History {
        lineage,
        following: false,
    };
    if !theirs.continues(id, at, seq) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "the node's copy is at change {seq} on a history that does not lead from the \
                 line's change {at}, which the stream follows: its image is not put"
            ),
        ));
    }
    let Message::Image(len) = rx.receive()? else {
        return Err(io::Error::other("the node promised an image"));
    };
    images.image(seq, len, &mut |out| rx.take_image(len, out))?;
    Ok(seq)
}

/// Every followed line's place as the generation stopped.
fn manifest(s: &Session<'_>) -> Ends {
    let mut lines = Vec::new();
    for t in lock(&s.tenants).values() {
        if t.broken.load(Ordering::SeqCst) {
            continue;
        }
        let work = lock(&t.work);
        let Some(at) = &work.at else { continue };
        let p = &work.place;
        lines.push(Ended {
            tenant: t.name.clone(),
            n: at.n,
            end: p.end,
            time: p.time,
            image: p.image,
            head: p.head,
            note: p.note,
            word: p.word,
            history: p.history.encode(),
        });
    }
    Ends { lines }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bucket_line::records::Claim;

    /// A claim's host label carries the node's host and port after the
    /// archiver's, a label a claim takes at any length -- the archiver's cut
    /// first, the node's kept -- with no scheme, user or path.
    #[test]
    fn a_claims_host_names_the_node() {
        assert_eq!(
            host_with_node("web-1", "http://10.0.0.5:8080"),
            "web-1+10.0.0.5:8080"
        );
        assert_eq!(
            host_with_node("web-1", "https://u:p@[::1]:9/t/x"),
            "web-1+::1:9"
        );
        let long = "h".repeat(70);
        let label = host_with_node(&long, "http://node.example:8080");
        assert_eq!(label.len(), crate::bucket_line::records::LABEL_MOST);
        assert!(label.ends_with("+node.example:8080"), "{label}");
        for (host, url) in [
            ("a", "http://x"),
            (long.as_str(), &format!("http://{long}")),
        ] {
            let claim = Claim {
                holder: [1; 16],
                kind: Kind::Archiver,
                host: host_with_node(host, url),
                lease_ms: 1,
                version: "1".into(),
            };
            assert_eq!(Claim::parse(&claim.encode()), Ok(claim));
        }
    }
}
