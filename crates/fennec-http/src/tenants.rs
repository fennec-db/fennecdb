//! Many databases behind one listener: one `.fennec` file per tenant.
//!
//! **Why a file per tenant and not a tenant field.** A tenant is picked by
//! the request (`/t/<name>/...`), never by the query text, so nothing
//! rewrites a query to add `tenant = ...` -- and two tenants sharing a
//! collection would then read each other's rows. A file each keeps them
//! apart by construction, and settles four things a shared file would have
//! to solve: ids are counted per file, the `/changes` sequence is one number
//! per file, BM25 statistics are the tenant's own, and a `lookup` never
//! crosses a file.
//!
//! **Opened on first use, not at start.** Open cost is proportional to the
//! file (the whole image is read and replayed), so a node with thousands of
//! tenants would spend its start-up on tenants nobody asks for. A tenant is
//! opened by the first request that names it and closed again by
//! [`Tenants::close_idle`] once nothing holds it.
//!
//! **One instance per file, always.** Two `Database` values over one file
//! corrupt it, exactly as two processes would. A tenant is opened and
//! closed under its own slot lock, and closed only when the slot holds the
//! last reference -- so a stream or a request still using it keeps it open,
//! and a request arriving mid-close waits for the close to finish before it
//! opens the file again.

use crate::instance;
use crate::lease::Lease;
use crate::node_stream::NodeStreams;
use crate::quota::{self, Held as QuotaHeld, Kind, Quota, Set};
use crate::replication::{fresh_id, Follower, Replication, Said};
use crate::sse::Hub;
use fennec_core::engine::{PinnedImage, Sink};
use fennec_core::history::History;
use fennec_core::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf, MAIN_SEPARATOR};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

mod frozen;
mod syncs;

pub(crate) use frozen::{rebind_beside as rebind_freeze, unlink as unlink_freeze};

/// A test's hold by name ([`syncs::held`]) for a seam outside this module:
/// the compacter's compact at each of its looks (`link::compact`).
#[cfg(test)]
pub(crate) fn held_at(name: &str) {
    syncs::held::pass(name);
}

/// Ceiling on a tenant name. It becomes a file name, so it is also kept to
/// a character set no file system treats specially.
pub const MAX_NAME: usize = 64;

/// How long `delete` waits for the requests and streams on a tenant to let
/// go before it gives up with 409.
const RELEASE_WAIT: Duration = Duration::from_secs(5);

type Setup = Box<dyn Fn(&mut Database) -> Result<()> + Send + Sync>;

/// How a node replicates its tenants: every tenant file is opened through a
/// feed and serves `/t/<tenant>/_replication`, the way a single file serves
/// `/_replication`. With `upstream` this node is a standby: each tenant it
/// opens follows the tenant of the same name on that node.
///
/// A tenant can also follow a node of its own, whichever holds its primary
/// ([`Tenants::follow`] with `from`), kept in `<tenant>.follows` beside its
/// file: the router spreading one node's tenants over the others' replicas
/// rather than onto a standby that waits idle, and takes them all when the
/// node goes. The token is this one, the cluster's.
pub struct Replicated {
    pub token: String,
    /// Bytes of writes kept per tenant for a replica that falls behind.
    pub buffer: usize,
    pub upstream: Option<String>,
    /// Whether a write is fsynced before it is answered: a replica is sent
    /// only what an fsync covered.
    pub sync_on_write: bool,
}

/// A registry failure, already shaped as an HTTP status and message.
#[derive(Debug)]
pub struct Refused(pub u16, pub String);

impl Refused {
    /// The answer it is. A 503 -- the node going down, a tenant's file
    /// another process has open -- is told to come back in a second, as a
    /// frozen tenant's write is: through the router the tenant may be served
    /// by another node by then.
    pub fn response(self) -> crate::http::Response {
        match self.0 {
            503 => crate::http::Response::retry_after(503, &self.1, 1),
            status => crate::http::Response::error(status, &self.1),
        }
    }
}

/// Why a reclaim kept a file ([`Tenants::reclaim`]).
#[derive(Debug)]
pub enum Kept {
    /// It carries another identity than those named -- a later file at the
    /// place, or the file made something else since -- or none (`None`):
    /// one this node cannot vouch for.
    Other(Option<u64>),
    /// Refused as anything else is: the node going down or an install of
    /// the name under way (503), the file still in use (409).
    Refused(Refused),
}

impl From<Refused> for Kept {
    fn from(r: Refused) -> Kept {
        Kept::Refused(r)
    }
}

/// What holds a tenant still for a move: a gate held shared by whatever
/// writes its rows -- a request for the length of its handling, a
/// scheduled run, a sweep's batch -- and exclusively by `freeze`, and the flag each
/// looks at under it. A write that passed the frozen check but has not
/// taken the database lock yet would otherwise land *after* the export
/// that was meant to be final. Shared with the sweeper
/// ([`crate::sweep::watch_tenant`]), which holds the database and this,
/// never the tenant. A freeze naming its move is kept beside the tenant's
/// file too, and stands as the file is opened again ([`frozen`]).
#[derive(Default)]
pub(crate) struct Fence {
    gate: RwLock<()>,
    frozen: AtomicBool,
    /// The move whose freeze stands, 0 for one naming none
    /// ([`Tenants::freeze_as`]).
    by: AtomicU64,
    /// The move whose freeze has waited out the requests in flight as it was
    /// made, 0 for none: asked for again, it waits for none. Waiting takes
    /// the gate alone, each request after it, a read too, behind the longest
    /// one running.
    still: AtomicU64,
    /// Held as a freeze is made, as its note is written and as a thaw ends
    /// both ([`Self::noting`]). A thaw landing while its freeze's note was
    /// on its way to the disk left the note of a move undone, and the next
    /// start froze the tenant by it with nobody to thaw it.
    noting: Mutex<()>,
}

/// How many moves ended a node remembers by name ([`Tenants::thaw_as`]):
/// a freeze comes late by as long as its connection's bytes are sent again
/// for, minutes, and a router makes one move of a tenant at a time.
const UNDONE_KEPT: usize = 1024;

impl Fence {
    /// Holds the tenant against `freeze` while a write is under way.
    pub(crate) fn enter(&self) -> RwLockReadGuard<'_, ()> {
        self.gate.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn is_frozen(&self) -> bool {
        self.frozen.load(Ordering::SeqCst)
    }

    /// Frozen by the move `by`, 0 for none.
    fn freeze(&self, by: u64) {
        self.by.store(by, Ordering::SeqCst);
        self.frozen.store(true, Ordering::SeqCst);
    }

    /// Takes writes again.
    fn thaw(&self) {
        self.still.store(0, Ordering::SeqCst);
        self.frozen.store(false, Ordering::SeqCst);
    }

    /// Whether the freeze of the move `of` stands, nothing in flight from
    /// before it ([`Fence::still`]): asked under [`Self::noting`].
    fn is_still(&self, of: Option<u64>) -> bool {
        let still = self.still.load(Ordering::SeqCst);
        still != 0 && of == Some(still) && self.frozen_by() == of
    }

    /// The move whose freeze stands, `None` where none does.
    fn frozen_by(&self) -> Option<u64> {
        self.is_frozen().then(|| self.by.load(Ordering::SeqCst))
    }

    /// A freeze's or a thaw's turn (the field of its name).
    fn noting(&self) -> MutexGuard<'_, ()> {
        self.noting.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct Tenant {
    name: String,
    pub db: Arc<RwLock<Database>>,
    pub hub: Arc<Hub>,
    /// The feed replicas of this tenant read, and the follower it runs on a
    /// replica node. `None` unless the node replicates (`Replicated`).
    pub repl: Option<Arc<Replication>>,
    /// Its gate and frozen flag ([`Fence`]).
    fence: Arc<Fence>,
    /// Milliseconds since the registry's epoch.
    last_used: AtomicU64,
    /// The node's lease, on a node that takes one.
    lease: Option<Arc<Lease>>,
    /// Its quota and what its requests hold of it now ([`crate::quota`]).
    pub quota: Arc<QuotaHeld>,
    /// Whether its file is known to hold a prefix of its tenant's history:
    /// a primary's always, a promoted copy's from its promotion; a
    /// follower's once, since this open, the primary it follows has said
    /// hello -- its image adopted, or its place in that history found. Not
    /// kept past an open: a read replica made a moment ago is an empty file
    /// of a history of its own, and answering a marked read from it told a
    /// client the tenant had no collections; a file reopened, or pointed at
    /// another node, may be one whose history the primary's does not
    /// continue -- a copy left on a node gone for good while its tenant was
    /// deleted and made again -- until the primary has said so.
    ready: Arc<AtomicBool>,
    /// Which open of its file this is, and of the follower started with
    /// it: a refusal deletes the copy only while that open still holds the
    /// slot ([`Tenants::delete_refused`]).
    opened: u64,
    /// The file as this open took it, or as a stamp or a swap since bound
    /// its identity to it ([`crate::instance`]): the file its identity
    /// names while this process holds it, held through every read and write
    /// of `<name>.instance` meanwhile. Shared with the file's sink, which
    /// notes each image it renames in under the database's lock: nothing
    /// asks for that lock, or the slot's, with this one held.
    bound: Arc<Mutex<instance::Bound>>,
    /// Whether its sync is queued or running on the node's sync threads
    /// ([`Tenants::sync_each`]): a tick finding it so passes it over.
    syncing: AtomicBool,
    /// Whether the shutdown synced it and keeps its write lock to the
    /// process's exit ([`Tenants::shutdown`]): its drop then syncs nothing.
    kept_to_exit: AtomicBool,
    /// Held by a promotion from its judgement of the copy to its
    /// `.follows` removed, and by a follow of the node the copy follows
    /// already from its look at what the copy follows to its follower
    /// started again ([`Self::steer`]). A promotion runs outside the slot,
    /// which the follow holds: a fork landing between that look and that
    /// start left a primary with its follower running and its `.follows`
    /// recorded. One after the other, the last is whole.
    steering: Mutex<()>,
}

impl Tenant {
    fn bound(&self) -> MutexGuard<'_, instance::Bound> {
        self.bound.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Its follower, to promote or to start again ([`Self::steering`]).
    fn steer(&self) -> MutexGuard<'_, ()> {
        // A test's look at one waiting for another's steer.
        #[cfg(test)]
        if self.steering.try_lock().is_err() {
            syncs::held::pass(&format!("{}#steer", self.name));
        }
        self.steering.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The streams it holds open now, as its quota report says them:
    /// counted where its quota of streams is set -- subscriptions, waits
    /// for changes -- and without one, the subscriptions its hub counts in
    /// any case.
    fn streams(&self) -> u64 {
        match self.quota.get(Kind::Streams) {
            0 => self.hub.live() as u64,
            _ => self.quota.holding().0,
        }
    }
}

/// The opens of tenants' files in this process, numbered.
static OPENS: AtomicU64 = AtomicU64::new(1);

/// What a router knows of a tenant it promotes a copy of (`POST
/// /_admin/tenants/<t>/promote`'s body), which the copy is held to
/// ([`Tenants::promote_as`]).
#[derive(Clone, Debug, Default)]
pub struct Expected {
    /// The lineage the tenant is of: a copy that took its primary's image
    /// is of it, one that never did is of its own -- a new file's, or none
    /// on a standby -- and so is a file put in its place by hand.
    pub lineage: Option<u32>,
    /// The history the tenant's primary forked at its last failover, which
    /// a copy that has heard from that primary holds among its own: an old
    /// primary's copy made to follow it and never reached holds the history
    /// it had, which the lineage alone does not tell from the tenant's. A
    /// copy that heard from the node it follows since it was told to
    /// follow it passes without it: a primary's file restored in place to a
    /// moment before that failover holds the history it had then, and so
    /// does every copy that took it, though each holds every write its
    /// primary has.
    pub history: Option<u64>,
    /// Promoted whatever it holds: an operator's word.
    pub force: bool,
}

/// The line `.follows` takes once the copy heard from the node it was
/// told to follow ([`mark_heard`]).
const HEARD: &str = "heard";

/// The line `.follows` takes for a read replica's copy
/// ([`Tenants::followed`]).
const READER: &str = "reader";

/// Writes a tenant's `.follows` whole or not at all: beside, synced, then
/// renamed, and the rename made durable -- until its directory is synced a
/// power loss can bring back the file before, the node it followed then, or
/// a copy marked heard that has heard nothing since its follow. `turn` runs
/// between its fsync and its rename: what goes with the record, which the
/// one sync of the directory covers ([`instance::turn`]).
fn write_follows(
    dir: &Path,
    name: &str,
    text: &str,
    turn: &mut dyn FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let tmp = dir.join(format!("{name}.follows.writing"));
    let path = dir.join(format!("{name}.follows"));
    fennec_core::fs::create_like(&tmp, &path)
        .and_then(|mut f| {
            use std::io::Write;
            f.write_all(text.as_bytes())?;
            f.sync_all()
        })
        .and_then(|_| step("follows written"))
        .and_then(|_| turn())
        .and_then(|_| step("identity turned"))
        .and_then(|_| std::fs::rename(&tmp, &path))
        .and_then(|_| step("follows renamed"))
        .and_then(|_| dir_synced(&path))
}

/// A tenant's `<file>.lock` (`fennec_abi::lock`), taken before its file is
/// opened or put in its place, as `fennec-server --file`, the shell and an
/// app take a file's: refused while another process -- a shell, an app,
/// another node over the directory -- has the file open, naming it. Held
/// in this process, it is a database of the tenant not let go of yet,
/// which a second over the file would corrupt as surely: waited for up to
/// [`RELEASE_WAIT`], as a close, a delete or a follow lets the tenant go
/// with what ran beside it still ending -- a follower's thread, a linking
/// slice, the graph keeper's append -- then refused.
///
/// A 503, as a node's every refusal that ran nothing and ends without its
/// caller: the holder lets go, most often a node going down that this one was
/// started after, which gives up its port and then syncs what it holds. A
/// 500, a server's fault, it was sent again by no client and failed a
/// router's move that waits a 503 out.
fn hold_tenant(
    name: &str,
    path: &Path,
) -> std::result::Result<fennec_abi::lock::FileLock, Refused> {
    fennec_abi::lock::hold_within(path, RELEASE_WAIT).map_err(|e| match e {
        fennec_abi::lock::Refused::Held => {
            let holder = fennec_abi::lock::holder(path);
            let held = match &holder {
                Some(h) if h.pid == Some(std::process::id()) => {
                    "open in this process already, a database of it not let go of yet".into()
                }
                Some(h) if h.is_known() => format!("open in another process ({h})"),
                _ => "open in another process".into(),
            };
            Refused(
                503,
                format!(
                    "tenant `{name}`'s file is {held}: two writers over one file corrupt it, \
                     so it is served here once that one lets it go"
                ),
            )
        }
        fennec_abi::lock::Refused::Io(e) => Refused(
            500,
            format!("could not take tenant `{name}`'s lock file: {e}"),
        ),
    })
}

/// A claim of a tenant's name in this process -- an install's, through the
/// whole take of its image, or a create's, from its look for a file to the
/// file made ([`Tenants::claim`]) -- given up as it drops.
struct Claim<'a>(&'a Tenants, String);

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        let mut claims = self.0.claims.lock().unwrap_or_else(|e| e.into_inner());
        claims.retain(|(n, _)| *n != self.1);
    }
}

/// The refusal of a request for a name another request's install or create
/// holds (`by`: "installed", "made"): 503, come back in a second, as every
/// 503 says -- nothing of this request ran, and what holds the name ends.
/// Never a 409, which says a file is there: a router read the install's as
/// one, had a reclaim judge the place -- no file yet, so "gone" -- forgot
/// its note of the install that then put a file there, and failed the move,
/// the file no router's to take back.
fn claimed(name: &str, by: &str) -> Refused {
    Refused(
        503,
        format!("tenant `{name}` is being {by} by another request: come back once it is done"),
    )
}

/// The side files [`sweep_left`] looks for beside a tenant's file.
const SWEPT: [&str; 6] = {
    let [taking, compacting, beside, saving, sorting] = fennec_core::fs::LEFT_BESIDE;
    ["importing", taking, compacting, beside, saving, sorting]
};

/// What an install, a copy's image or a rewrite left beside a tenant's
/// file as the node's last process ended in the middle of it --
/// `<t>.fennec.importing` ([`Tenants::import_from`]), and what the
/// tenant's open removes too ([`fennec_core::fs::LEFT_BESIDE`]): a
/// follower's `.taking`, a checkpoint's or a compact's `.compacting`, a
/// compact's or an index's `.beside`, a shell's `.saving`, a compact's
/// `.sorting` on Windows, or empty after a kill between a Unix's open of
/// it and its unlink -- each as large as the tenant or its live records,
/// or none, and never read: removed as the node starts, each under
/// the tenant's lock taken without waiting, so one another process holds
/// the lock of -- its own install under way, a shell's open -- stays, and
/// one beside a tenant no request opens again goes all the same; a file
/// with a lock file beside it -- a database a user named so -- stays too
/// ([`sweep_one`], each removal and each so kept logged). Before, a
/// crash's `.importing` stayed until an install of the name came again, a
/// compact's `.beside` until the tenant's next compact. A tenant whose file
/// is a link had them written beside the file the link leads to
/// (`fs::resolved`), as its open writes that one and its lock is taken
/// there: looked for there, under the same lock. Looked for in the
/// directory alone, as until the image review's second round, they stayed
/// beside a linked tenant's file for good. A tenant whose file is gone has
/// what is beside it looked at first as its open looks at it ([`finished`]).
///
/// The tenants a freeze is kept for, the notes met on the way
/// ([`frozen::noted`]): one pass over the directory for both. A directory
/// that does not list whole is refused, and the node does not start: its
/// files open by name all the same, and a move's source whose note went
/// unread took writes with nothing said.
fn sweep_left(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut noted = Vec::new();
    let entries = std::fs::read_dir(dir)?;
    // The tenants whose files stay gone, what is beside them kept: each
    // refusal said once, however many side files it keeps.
    let mut refused: Vec<PathBuf> = Vec::new();
    for e in entries {
        let e = e?;
        let name = e.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.ends_with(".fennec") {
            if e.file_type().is_ok_and(|t| t.is_symlink()) {
                let linked = e.path();
                let file = fennec_core::fs::resolved(&linked);
                if file != linked {
                    if let Ok(_held) = fennec_abi::lock::hold(&linked) {
                        if finished(&file, &linked, &mut refused) {
                            for side in SWEPT {
                                sweep_one(&fennec_core::fs::beside(&file, side), &linked);
                            }
                        }
                    }
                }
            }
            continue;
        }
        noted.extend(frozen::noted(dir, name));
        let Some(file) = SWEPT
            .iter()
            .find_map(|side| name.strip_suffix(side).and_then(|n| n.strip_suffix('.')))
        else {
            continue;
        };
        if file.ends_with(".fennec") {
            let file = dir.join(file);
            if let Ok(_held) = fennec_abi::lock::hold(&file) {
                if finished(&file, &file, &mut refused) {
                    sweep_one(&e.path(), &file);
                }
            }
        }
    }
    Ok(noted)
}

/// Whether what is beside `file`, a tenant's -- `named` as the node names
/// it -- may be swept, under the tenant's lock: its file is there; or it is
/// gone, and an open of it would finish the swap a cut left half done --
/// NTFS's rename over a file other handles hold open, logged in two steps
/// -- whose whole image is beside it, which is renamed in here as that
/// open renames it ([`fennec_core::fs::finish_swap`]) and said in its
/// words, the tenant then listed by its file; or nothing a swap renames in
/// is beside it, an install's `.importing` alone, which replaces no file
/// and goes as before. Swept by name as until this, a compact's image
/// beside a tenant whose name the cut took went with every write in it.
/// Anything else beside a file gone stays, the refusal said: a person
/// decides, as an open of the tenant then refuses too.
fn finished(file: &Path, named: &Path, refused: &mut Vec<PathBuf>) -> bool {
    if refused.iter().any(|r| r == file) {
        return false;
    }
    if std::fs::symlink_metadata(file).is_ok() {
        return true;
    }
    match fennec_core::fs::finish_swap(file) {
        Ok(taken) => {
            if let Some(s) = taken {
                crate::log!("{}", s.said(&named.display()));
            }
            true
        }
        Err(e) => {
            crate::log!("{e}");
            refused.push(file.to_path_buf());
            false
        }
    }
}

/// [`Tenants::half_swapped`] under the tenant's lock its caller holds:
/// an install's, which holds it from before its image is taken until its
/// rename, and a create's, until its open's end.
fn half_swapped_held(
    name: &str,
    path: &Path,
    by: &str,
) -> std::result::Result<Option<fennec_core::fs::Swept>, Refused> {
    match fennec_core::fs::finish_swap(&fennec_core::fs::resolved(path)) {
        Ok(None) => Ok(None),
        Ok(Some(s)) => {
            crate::log!("tenant {name}: {}", s.said(&path.display()));
            Ok(Some(s))
        }
        Err(e) => Err(Refused(500, format!("could not {by} tenant `{name}`: {e}"))),
    }
}

/// What a create or an install answers where it finished the swap a cut
/// left half done ([`Tenants::half_swapped`]): the tenant is there.
fn finished_there(name: &str) -> Refused {
    Refused(
        409,
        format!(
            "tenant `{name}` already exists: its file was gone, and the swap a cut left half \
             done is finished with its image"
        ),
    )
}

/// A side file [`sweep_left`] found beside `file`, a tenant's, removed as
/// the tenant's open removes one ([`fennec_core::fs::remove_left`]): kept
/// where it is a directory, or where a lock file stands beside it -- a
/// database a user named so -- and said in the log, removed or kept, in the
/// open's words ([`fennec_core::fs::Swept::said`]).
fn sweep_one(side: &Path, file: &Path) {
    if let Some(s) = fennec_core::fs::remove_left(side) {
        crate::log!("{}", s.said(&file.display()));
    }
}

/// [`fennec_core::fs::sync_dir`] as an I/O error.
fn dir_synced(path: &Path) -> std::io::Result<()> {
    fennec_core::fs::sync_dir(path).map_err(|e| std::io::Error::other(e.to_string()))
}

/// A tenant's file an open just made, `file`, made durable with its name:
/// the database's durability, run here before anything else can write it
/// -- no stream is attached yet, so a primary's waits for none -- which
/// fsyncs what the sink inherited, the magic; then the directory.
fn made_durable(db: &mut Database, file: &Path) -> fennec_core::error::Result<()> {
    if let Some(durable) = db.flush()? {
        durable()?;
    }
    step("file synced")?;
    fennec_core::fs::sync_dir(file)?;
    step("directory synced")?;
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// What this thread did to put a tenant's file in place, in order: the
    /// steps a test holds a create and an install to, an fsync being
    /// nothing a test sees from inside.
    static STEPS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// The step a test has fail as the disk would, its call made and its
    /// error the answer: what takes a failed fsync's path, which no disk
    /// here fails on demand.
    static FAILS: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    /// What a test does at each step: takes the directory as a node killed
    /// there leaves it.
    static AT: std::cell::RefCell<Option<AtStep>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
type AtStep = Box<dyn Fn(&'static str)>;

/// An import's side file as its image is written into it, noting whether
/// a write failed: the disk's refusal is a 500, the image's a 400.
struct Noted<'a> {
    side: &'a mut fennec_core::fs::SideFile,
    failed: bool,
}

impl std::io::Write for Noted<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let r = self.side.write(bytes);
        self.failed |= r.is_err();
        r
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.side.flush()
    }
}

/// Notes `what` among a test build's [`STEPS`], or fails it where the test
/// asked ([`FAILS`]); nothing otherwise, an `Ok` the optimiser drops.
#[inline(always)]
fn step(what: &'static str) -> std::io::Result<()> {
    #[cfg(test)]
    {
        if FAILS.with(|f| f.get()) == Some(what) {
            return Err(std::io::Error::other(format!(
                "{what} failed, as the test asked"
            )));
        }
        STEPS.with(|s| s.borrow_mut().push(what));
        AT.with(|at| {
            if let Some(at) = &*at.borrow() {
                at(what)
            }
        });
    }
    #[cfg(not(test))]
    let _ = what;
    Ok(())
}

/// Notes in a tenant's `.follows` that its copy has heard from the node it
/// was told to follow -- its image taken, or its place in that node's
/// history found -- once since the follow wrote it ([`Tenants::follow`]):
/// kept across a restart, where the copy's `ready` is not, and asked as a
/// promotion is ([`refusal`]). Called on the follower's thread, which a
/// follow halts before it writes the file again, so no hello of the follow
/// before lands after it. A copy with no `.follows` was never told to
/// follow -- a standby's made with its node -- and notes nothing.
fn mark_heard(dir: &Path, name: &str) {
    let Ok(text) = std::fs::read_to_string(dir.join(format!("{name}.follows"))) else {
        return;
    };
    if text.lines().any(|l| l.trim() == HEARD) {
        return;
    }
    let marked = format!("{}\n{HEARD}", text.trim_end_matches('\n'));
    if let Err(e) = write_follows(dir, name, &marked, &mut || Ok(())) {
        crate::log!("tenant `{name}` heard from its primary, but could not note it: {e}");
    }
}

/// Why a copy is not to be promoted as `want` would have it, if it is not.
/// Asked of a following copy alone: a file taking writes is refused as no
/// replica further on. `heard` is whether it heard from the node it follows
/// since it was last told to follow it ([`Tenants::heard_since_told`]).
fn refusal(
    name: &str,
    g: &Database,
    ready: bool,
    heard: Option<bool>,
    want: &Expected,
) -> Option<String> {
    let h = g.history();
    if !h.following {
        return None;
    }
    let text = crate::replication::lineage_text;
    let ours = crate::replication::lineage_of(h);
    if let Some(l) = want.lineage.filter(|l| ours != Some(*l)) {
        return Some(format!(
            "tenant `{name}` here is of lineage {}, not {}, the tenant's: it has not taken \
             its primary's image -- a copy made to follow a primary it never reached, or \
             another file put in its place -- and promoted it would be an empty primary, or \
             another file's",
            ours.map_or("none".into(), text),
            text(l)
        ));
    }
    if let Some(id) = want
        .history
        .filter(|id| heard != Some(true) && h.lineage.iter().all(|e| e.0 != *id))
    {
        let told = match heard {
            Some(_) => "has heard nothing from the node it follows since it was told to follow it",
            None => "keeps no word of hearing from the node it follows",
        };
        return Some(format!(
            "tenant `{name}` here lacks the history the tenant's primary forked at its last \
             failover ({id:016x}) and {told}: it may be an older primary's file, without the \
             writes taken since, and promoted it would take them back"
        ));
    }
    // Nothing said of the tenant -- a router from before lineages were
    // kept, a tenant made before it kept them, an operator's call naming
    // none -- the one copy known to hold nothing of it: no write taken, and
    // no hello from its primary since it opened nor since it was told to
    // follow it. A standby's copy of a tenant that took no write either,
    // its node restarted since, is refused with it, for the operator to
    // force.
    let empty = g.change_seq() == 0 && !ready && heard != Some(true);
    if want.lineage.is_none() && want.history.is_none() && empty {
        return Some(format!(
            "tenant `{name}` here has taken no write and has not heard from its primary since \
             it opened, and nothing was said of the lineage it is to be of: it may hold \
             nothing of the tenant"
        ));
    }
    None
}

impl Tenant {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether a read its client marked may be answered from this copy
    /// ([`Self::ready`]'s field): one not ready is answered 503, which a
    /// router takes to the tenant's home. A copy taking writes is always
    /// ready, whatever made it a primary: asked only where the field says
    /// no, which a following copy says until its primary's hello.
    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
            || !self
                .db
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .history()
                .following
    }

    pub fn is_frozen(&self) -> bool {
        self.fence.is_frozen()
    }

    /// Whether something beside the tenant holds its database: a compact
    /// or a warm-up run beside the queries, a linking slice, the graph
    /// keeper's append. Its follower's hold is the tenant's own. Closed
    /// meanwhile, the database outlived the tenant, holding the file's
    /// lock, and the next request's open waited [`RELEASE_WAIT`] for it
    /// and answered 500 -- each request, for as long as a compact ran.
    fn db_in_use(&self) -> bool {
        if late_holders::listed(&self.name) {
            return false;
        }
        let follower = self.repl.as_ref().and_then(|r| r.follower()).is_some();
        Arc::strong_count(&self.db) > 1 + follower as usize
    }

    /// Whether this node's lease lets it write the tenant now, and why not:
    /// on a node that takes no lease, always. The database refuses the
    /// same writes itself (`Database::set_fence`); this is for answering
    /// before one is tried.
    pub fn writable(&self) -> std::result::Result<(), String> {
        match &self.lease {
            Some(l) => l.allows(&self.name),
            None => Ok(()),
        }
    }

    /// Holds the tenant against `freeze` while a request is being handled.
    pub fn enter(&self) -> RwLockReadGuard<'_, ()> {
        self.fence.enter()
    }

    fn read(&self) -> RwLockReadGuard<'_, Database> {
        self.db.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Database> {
        self.db.write().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Tenant {
    /// The last reference is going: whatever is buffered reaches the disk.
    /// `FileSink` would flush on its own drop, but without an fsync.
    fn drop(&mut self) {
        // The shutdown synced it under the write lock it keeps to the exit,
        // so no write landed after and nothing is left to sync -- and that
        // lock is never let go: a registry dropped after its shutdown, in a
        // test, waited here for good (`Drop for Tenants`).
        if self.kept_to_exit.load(Ordering::Acquire) {
            return;
        }
        let mut g = self.write();
        if g.is_dirty() {
            if let Err(e) = g.sync() {
                crate::log!("sync error ({}): {e}", self.name);
            }
        }
    }
}

pub struct Tenants {
    dir: PathBuf,
    /// Only the tenants that are open, or being opened or closed right now.
    /// Held for a lookup and nothing longer: opening a file (seconds for a
    /// large one with no graph in it) happens under the tenant's own slot
    /// lock, so a slow open stalls requests for that tenant and no other.
    slots: Mutex<HashMap<String, Arc<Slot>>>,
    shutting_down: AtomicBool,
    epoch: Instant,
    setup: Option<Setup>,
    repl: Option<Replicated>,
    change_capacity: usize,
    /// `--call-max-rows` and the policy whose `call` lines each tenant's
    /// database is held to as it opens ([`Tenants::set_calls`]).
    calls: Mutex<(usize, Option<Arc<crate::access::Access>>)>,
    max_memory: usize,
    checkpoint: bool,
    /// Whether tenant files are mapped (`fs::open`) or read into memory
    /// (`fennec-server --no-mmap`).
    mapped: bool,
    /// The router's lease, on a node that takes one (`--lease`).
    lease: Option<Arc<Lease>>,
    /// Whether every tenant's database checks what a scoped token writes
    /// ([`Tenants::check_scoped_writes`]).
    checked: AtomicBool,
    /// The derived indexes built as a tenant opens (`--warm`).
    warm: Option<crate::warm::Warm>,
    /// Every tenant's quota but what its `<tenant>.quota` sets
    /// (`--tenant-max-bytes` and the rest).
    quota: Quota,
    /// The node's streams of every tenant, on a node that replicates its
    /// tenants ([`crate::node_stream`]).
    streams: Option<Arc<NodeStreams>>,
    /// Where each tenant that closed in this process stood: its change and
    /// its history, by which the node's stream judges a closed tenant
    /// without opening it. Only this process writes a tenant's file, and
    /// only while it is open, so it stands there until it opens again.
    closed: Mutex<HashMap<String, (u64, History)>>,
    /// When each tenant deleted in this process went, by the node's clock:
    /// the time the node's stream tells an archive it is gone, as a write's
    /// is the time the node appended it -- told when the stream came to
    /// it, a moment between the two, the stream busy or the archiver away,
    /// restored a tenant the node no longer held. Kept only on a node that
    /// replicates its tenants (`streams`), where an archiver can ask: up to
    /// [`DEPARTED_KEPT`] names, a few megabytes, for nothing elsewhere.
    departed: Mutex<Departed>,
    /// The registry itself, once it is shared ([`Tenants::shared`]): what
    /// a copy refusing another tenant's primary deletes itself through.
    me: std::sync::OnceLock<std::sync::Weak<Tenants>>,
    /// The scheduler running the tenants' scheduled statements
    /// ([`crate::schedule::Node`]), set before any tenant opens: a node
    /// with none -- `--http-read-only` -- takes no scheduled definition,
    /// and says how many each tenant holds unrun as it opens.
    scheduler: std::sync::OnceLock<Arc<crate::schedule::Node>>,
    /// Each tenant's webhook secrets, its `<tenant>.hooks` read as the
    /// node starts and as each is set: an event is verified against them
    /// before its tenant is looked up ([`crate::tenant_hooks`]).
    hooks: Arc<crate::tenant_hooks::Store>,
    /// The freezes kept beside their tenants' files, read as the node
    /// starts and as each is made or ended ([`frozen`]).
    freezes: Arc<frozen::Freezes>,
    /// The threads syncing its tenants under `--sync <ms>`
    /// ([`Tenants::sync_each`]).
    syncs: syncs::Syncs,
    /// The names an install is taking an image for, or a create making a
    /// file for, in this process, and which ([`Tenants::claim`]): an
    /// install, a create or a reclaim of one is refused at once (503),
    /// never left waiting on the holder's `<file>.lock` nor answered as if
    /// the file it may yet put in place were gone.
    claims: Mutex<Vec<(String, &'static str)>>,
    /// The tenants whose open met their file held ([`hold_tenant`]), each said
    /// in the log once until it opens ([`Tenants::open_file`]).
    held_elsewhere: Mutex<Vec<String>>,
    /// The moves ended here, by a thaw or with the file they held frozen,
    /// the last [`UNDONE_KEPT`]: a freeze of one landing after is refused
    /// ([`Tenants::freeze_as`]).
    undone: Mutex<VecDeque<u64>>,
}

/// A tenant's `last_used` where no request has used it since it opened:
/// one a scheduled run or the hint's learning opened ([`Tenants::for_run`]),
/// which a client's open evicts first. A request's is never 0
/// ([`Tenants::now`]).
const UNUSED: u64 = 0;

/// The copies that refused a primary of another lineage than the one they
/// were told -- a tenant made again under their name -- and deleted
/// themselves (`fennec_copies_refused_total`).
static COPIES_REFUSED: AtomicU64 = AtomicU64::new(0);

/// How many copies refused another tenant's primary since the process
/// started.
pub fn copies_refused() -> u64 {
    COPIES_REFUSED.load(Ordering::Relaxed)
}

/// The tenants that left, the last [`DEPARTED_KEPT`] of them: what an
/// archiver told late needs, not every name a node ever held.
#[derive(Default)]
struct Departed {
    at: HashMap<String, u64>,
    order: std::collections::VecDeque<(String, u64)>,
}

const DEPARTED_KEPT: usize = 65_536;

impl Departed {
    fn note(&mut self, name: &str, at: u64) {
        self.at.insert(name.into(), at);
        self.order.push_back((name.into(), at));
        while self.order.len() > DEPARTED_KEPT {
            if let Some((old, when)) = self.order.pop_front() {
                if self.at.get(&old) == Some(&when) {
                    self.at.remove(&old);
                }
            }
        }
    }
}

/// A tenant as the node's stream finds it, without opening it.
pub(crate) enum Seen {
    /// No file.
    Missing,
    /// Being opened or closed now.
    Busy,
    Open(Arc<Tenant>),
    /// Closed: where it stood when it closed, where it closed in this
    /// process.
    Closed(Option<(u64, History)>),
}

/// One tenant's open/closed state. Opening and closing a tenant both happen
/// under this lock, which is what makes "one instance per file" hold: a
/// request arriving mid-close waits and then opens the file again, rather
/// than opening it next to the instance still being closed.
struct Slot {
    held: Mutex<Held>,
}

enum Held {
    Closed,
    Open(Arc<Tenant>),
}

/// A slot as a look that waits for no one finds it ([`Slot::look`]).
enum Look {
    Open(Arc<Tenant>),
    Closed,
    /// Its lock taken: a request on its way to the tenant (`with_slot`,
    /// for a moment), or an open, a close or an install under way.
    Busy,
}

impl Slot {
    /// The slot's tenant if it is open, without waiting for its lock. A
    /// lock a panic poisoned is taken as it stands, as `with_slot` takes
    /// it: passed over, the slot was busy for good to every look.
    fn look(&self) -> Look {
        let held = match self.held.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Look::Busy,
        };
        match &*held {
            Held::Open(t) => Look::Open(Arc::clone(t)),
            Held::Closed => Look::Closed,
        }
    }
}

impl Tenants {
    /// A registry over `dir`, created when missing. Nothing is opened yet.
    pub fn new(dir: impl Into<PathBuf>) -> std::io::Result<Tenants> {
        let dir = dir.into();
        fennec_core::fs::create_dir_private(&dir)?;
        let noted = sweep_left(&dir)?;
        let freezes = Arc::new(frozen::Freezes::open(&dir, noted));
        let hooks = Arc::new(crate::tenant_hooks::Store::open(&dir)?);
        Ok(Tenants {
            dir,
            slots: Mutex::new(HashMap::new()),
            shutting_down: AtomicBool::new(false),
            epoch: Instant::now(),
            setup: None,
            repl: None,
            change_capacity: fennec_core::changes::DEFAULT_CAPACITY,
            calls: Mutex::new((fennec_core::named::CALL_MAX_ROWS, None)),
            max_memory: 0,
            checkpoint: true,
            mapped: true,
            lease: None,
            checked: AtomicBool::new(false),
            warm: None,
            quota: Quota::default(),
            streams: None,
            closed: Mutex::new(HashMap::new()),
            departed: Mutex::new(Departed::default()),
            me: std::sync::OnceLock::new(),
            scheduler: std::sync::OnceLock::new(),
            hooks,
            freezes,
            syncs: syncs::Syncs::default(),
            claims: Mutex::new(Vec::new()),
            held_elsewhere: Mutex::new(Vec::new()),
            undone: Mutex::new(VecDeque::new()),
        })
    }

    /// The tenants' webhook secrets ([`crate::tenant_hooks`]).
    pub fn hooks(&self) -> &crate::tenant_hooks::Store {
        &self.hooks
    }

    /// Has `node` run the tenants' scheduled statements: set by
    /// [`crate::schedule::Node::attach`] before any tenant opens.
    pub(crate) fn set_scheduler(&self, node: Arc<crate::schedule::Node>) {
        let _ = self.scheduler.set(node);
    }

    /// The scheduler running the tenants' scheduled statements, where one
    /// does.
    pub fn scheduler(&self) -> Option<&Arc<crate::schedule::Node>> {
        self.scheduler.get()
    }

    /// Notes the `Arc` the registry is served from, which a copy refusing
    /// another tenant's primary deletes itself through
    /// ([`crate::Server::with_tenants`]).
    pub fn shared(self: &Arc<Self>) {
        let _ = self.me.set(Arc::downgrade(self));
    }

    /// When `name` was last deleted in this process, ms since the epoch by
    /// the node's clock.
    pub(crate) fn departed(&self, name: &str) -> Option<u64> {
        self.departed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .at
            .get(name)
            .copied()
    }

    /// Holds every tenant to `q`, but what a tenant's own quota sets
    /// ([`Self::set_quota`]): the node's defaults.
    pub fn with_quota(mut self, q: Quota) -> Tenants {
        self.quota = q;
        self
    }

    /// The node's default quota.
    pub fn default_quota(&self) -> Quota {
        self.quota
    }

    /// Whether tenant files are mapped, as `fs::open` maps a file, or read
    /// into memory: `fennec-server --no-mmap`, which a network file system wants
    /// -- a read error there kills a process reading a mapping -- and which
    /// has `--max-memory` count the data.
    pub fn with_mmap(mut self, on: bool) -> Tenants {
        self.mapped = on;
        self
    }

    /// Builds each tenant's derived indexes as it opens, beside its first
    /// requests (`fennec-server --warm`, [`crate::warm`]).
    pub fn with_warm(mut self, warm: Option<crate::warm::Warm>) -> Tenants {
        self.warm = warm;
        self
    }

    /// Runs on every database as it is opened -- `fennec-server` installs its
    /// plugin here, so a tenant sees the same functions a single file does.
    pub fn with_setup(
        mut self,
        f: impl Fn(&mut Database) -> Result<()> + Send + Sync + 'static,
    ) -> Tenants {
        self.setup = Some(Box::new(f));
        self
    }

    /// Opens every tenant through a feed, so replicas can be fed from it,
    /// and follows another node's tenants when `upstream` is set.
    pub fn with_replication(mut self, repl: Replicated) -> Tenants {
        self.repl = Some(repl);
        self.streams = Some(NodeStreams::new());
        self
    }

    /// The node's streams of every tenant, when it replicates its tenants.
    pub fn node_streams(&self) -> Option<&Arc<NodeStreams>> {
        self.streams.as_ref()
    }

    /// Tells the node's streams that `name` has news.
    fn touch(&self, name: &str) {
        if let Some(s) = &self.streams {
            s.touch(name);
        }
    }

    /// The tenants open now.
    pub(crate) fn open_now(&self) -> Vec<Arc<Tenant>> {
        self.open_tenants()
    }

    /// Whether `name` has a file on this node.
    pub(crate) fn on_disk(&self, name: &str) -> bool {
        self.path(name).exists()
    }

    /// A tenant as it is now, opened by nobody for it.
    pub(crate) fn seen(&self, name: &str) -> Seen {
        let slot = self.registry().get(name).cloned();
        if let Some(slot) = slot {
            match slot.held.try_lock() {
                Ok(held) => {
                    if let Held::Open(t) = &*held {
                        return Seen::Open(Arc::clone(t));
                    }
                }
                Err(_) => return Seen::Busy,
            }
        }
        if !self.on_disk(name) {
            return Seen::Missing;
        }
        let closed = self.closed.lock().unwrap_or_else(|e| e.into_inner());
        Seen::Closed(closed.get(name).cloned())
    }

    /// Where a closed tenant stands -- its change and history -- read from
    /// its file as a tool that only looks reads one (`fs::open_read_only`):
    /// under its slot, so nothing opens it meanwhile, and kept as a close
    /// keeps it. `None` when it is open or has no file. Opened to be
    /// written, a tenant's file is fsynced first (a replica must be sent
    /// only what is on disk), `F_FULLFSYNC` on macOS: a stream's first look
    /// at 40 closed tenants took 251 ms that way, 6.3 ms a tenant, where a
    /// first pass reading 1 001, one of 64 MB, took 0.29-0.33 s whole
    /// (`make node-archive-bench`). It sends nothing, so the fsync is the
    /// open's to make, once an image is to go out. A sync log not yet
    /// applied (Linux, after the machine went down) would leave it reading
    /// short of the file: it reads nothing then, and the tenant is opened.
    pub(crate) fn peek(&self, name: &str) -> std::result::Result<Option<(u64, History)>, Refused> {
        check_name(name)?;
        self.with_slot(name, |held| {
            if !matches!(held, Held::Closed) || !self.on_disk(name) {
                return Ok(None);
            }
            // A sync log beside it (Linux) holds durable writes the file
            // lacks until it is opened to be written, which applies the
            // log: read short of them, a client standing at the short file's
            // change was sent none of them. Where it stands is not known
            // then, and the tenant is opened.
            let log = fennec_core::fs::beside(&self.path(name), "sync");
            if std::fs::metadata(&log).is_ok_and(|m| m.len() > 0) {
                return Ok(None);
            }
            let db = fennec_core::fs::open_read_only(self.path(name))
                .map_err(|e| Refused(500, format!("could not read tenant `{name}`: {e}")))?;
            let place = (db.change_seq(), db.history().clone());
            self.closed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(name.to_string(), place.clone());
            Ok(Some(place))
        })
    }

    /// Runs `f` on the tenant, opened for it when it is not open and closed
    /// again after -- with no checkpoint, as nothing was written -- where
    /// nothing else took it meanwhile: the node's stream looking at a
    /// tenant it cannot tell the place of, after the node started, holds
    /// one open at a time rather than every one until it idles out.
    pub(crate) fn look<R>(
        &self,
        name: &str,
        f: impl FnOnce(&Arc<Tenant>) -> R,
    ) -> std::result::Result<R, Refused> {
        let (t, opened) = self.get_noting(name)?;
        let r = f(&t);
        drop(t);
        if opened {
            self.with_slot(name, |held| self.close_with(held, false));
        }
        Ok(r)
    }

    /// Writes a tenant only while the router's lease names it and has not
    /// lapsed ([`Lease`]): starting with none, the node takes no write until
    /// its router grants one.
    pub fn with_lease(mut self) -> Tenants {
        self.lease = Some(Arc::new(Lease::new()));
        self
    }

    /// The lease, on a node that takes one.
    pub fn lease(&self) -> Option<&Arc<Lease>> {
        self.lease.as_ref()
    }

    /// The token a tenant's `/_replication` asks for, when the node
    /// replicates its tenants.
    /// The token a tenant's stream and the node's are asked for: none where
    /// it is empty, which a request with no `Authorization` would match.
    pub fn replication_token(&self) -> Option<&str> {
        Some(self.repl.as_ref()?.token.as_str()).filter(|t| !t.is_empty())
    }

    pub fn with_change_capacity(mut self, n: usize) -> Tenants {
        self.change_capacity = n;
        self
    }

    /// Ceiling on the summed footprint of the *open* tenants (0 = off).
    /// Opening one more over it first closes idle tenants, oldest first.
    pub fn with_max_memory(mut self, bytes: usize) -> Tenants {
        self.max_memory = bytes;
        self
    }

    /// Whether closing a tenant (idle, delete, shutdown) writes a checkpoint
    /// when it has a vector index, each graph that changed appended to its
    /// file (`Database::keep_graphs`) -- the same trade as `--no-checkpoint`.
    pub fn with_checkpoint(mut self, on: bool) -> Tenants {
        self.checkpoint = on;
        self
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn registry(&self) -> MutexGuard<'_, HashMap<String, Arc<Slot>>> {
        self.slots.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.fennec"))
    }

    /// Where a tenant that follows a node of its own keeps that node's URL.
    fn follows_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.follows"))
    }

    /// Where a tenant keeps the quota set for it over the node's.
    fn quota_path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.quota"))
    }

    /// What is set for a tenant over the node's quota: nothing where no
    /// file says. A file that does not read keeps the tenant from opening
    /// rather than open it held to the node's quota alone, which may be
    /// none.
    fn quota_set(&self, name: &str) -> std::result::Result<Set, Refused> {
        match std::fs::read_to_string(self.quota_path(name)) {
            // An empty file has always been nothing set, unlike a request's
            // empty body: a tenant that opened with one still opens.
            Ok(text) if text.trim().is_empty() => Ok(Set::default()),
            Ok(text) => Set::parse(&text).map_err(|e| {
                Refused(
                    500,
                    format!("tenant `{name}`'s quota ({name}.quota) does not read: {e}"),
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Set::default()),
            Err(e) => Err(Refused(
                500,
                format!("tenant `{name}`'s quota could not be read: {e}"),
            )),
        }
    }

    /// The node a tenant's file follows when it is a replica's: its own,
    /// recorded by [`Self::follow`], or this node's standby upstream.
    fn upstream_of(&self, name: &str) -> Option<String> {
        let own = std::fs::read_to_string(self.follows_path(name)).ok();
        let first = own.and_then(|text| text.lines().next().map(|l| l.trim().to_string()));
        match first.filter(|u| !u.is_empty()) {
            Some(url) => Some(url),
            None => self.repl.as_ref()?.upstream.clone(),
        }
    }

    /// What `.follows` keeps on lines of its own after the address, read
    /// once as a following tenant opens: the lineage its primary was said
    /// to be of (`lineage <8 hex>`), so a restart keeps refusing another
    /// tenant of the name, and whether the copy is a read replica's
    /// (`reader`), whose stream says so and which no hook's answer at its
    /// primary waits for ([`Follower::read_replica`]).
    fn followed(&self, name: &str) -> (Option<u32>, bool) {
        let text = std::fs::read_to_string(self.follows_path(name)).unwrap_or_default();
        let lineage = (text.lines())
            .find_map(|l| l.trim().strip_prefix("lineage "))
            .and_then(|l| crate::replication::parse_lineage(l.trim()));
        (lineage, text.lines().any(|l| l.trim() == READER))
    }

    /// Whether an open tenant is a copy a failover may promote: its file
    /// `following`, and no read replica's -- told by its follower, or by its
    /// `.follows` where none runs for it ([`Self::followed`]).
    fn promotable(&self, t: &Tenant, following: bool) -> bool {
        following
            && !match t.repl.as_ref().and_then(|r| r.follower()) {
                Some(f) => f.is_read_replica(),
                None => self.followed(&t.name).1,
            }
    }

    /// Whether a tenant's copy has heard from the node it follows since it
    /// was last told to follow it (`.follows`' `heard` line, [`mark_heard`]):
    /// `None` where it was never told, a standby's copy made with its node
    /// or a file from before the mark.
    fn heard_since_told(&self, name: &str) -> Option<bool> {
        let text = std::fs::read_to_string(self.follows_path(name)).ok()?;
        Some(text.lines().any(|l| l.trim() == HEARD))
    }

    /// Forgets the node a tenant followed, durably: a promoted file follows
    /// nobody, and kept -- or brought back by a power loss before its
    /// directory is synced -- the record would have the next open make it
    /// follow its old primary again.
    fn forget_following(&self, name: &str) -> std::io::Result<()> {
        let path = self.follows_path(name);
        match std::fs::remove_file(&path) {
            Ok(()) => dir_synced(&path),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Records the node a tenant is told to follow -- none, on a standby,
    /// for the node's own upstream, an empty line -- and the lineage it is
    /// told that node's tenant is of, as not heard from yet: whole or not at
    /// all, written beside and renamed, as a tenant's file is installed, its
    /// identity turned just before ([`write_follows`]).
    fn record_following(
        &self,
        name: &str,
        url: Option<&str>,
        lineage: Option<u32>,
        reader: bool,
        turn: &mut dyn FnMut() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut text = url.unwrap_or("").to_string();
        if let Some(l) = lineage {
            text.push_str("\nlineage ");
            text.push_str(&crate::replication::lineage_text(l));
        }
        if reader {
            text.push('\n');
            text.push_str(READER);
        }
        write_follows(&self.dir, name, &text, turn)
    }

    /// Opens every tenant that follows a node of its own, and on a standby
    /// every tenant: a follower that is not running is a replica falling
    /// behind, and nothing else opens a replica's tenant. And every tenant a
    /// freeze is kept for ([`frozen`]), which so says in the log and in `GET
    /// /_admin/open` that it is frozen still, or ended, as its node starts
    /// rather than at its first request. What did not open, and why.
    pub fn resume_following(&self) -> Vec<(String, Refused)> {
        let standby = self.repl.as_ref().is_some_and(|r| r.upstream.is_some());
        let mut failed = Vec::new();
        for name in self.names() {
            let resumed = self.follows_path(&name).exists() || self.freezes.holds(&name);
            if !standby && !resumed {
                continue;
            }
            if let Err(e) = self.get(&name) {
                failed.push((name, e));
            }
        }
        failed
    }

    /// Milliseconds since the registry's epoch, from 1: a tenant's
    /// `last_used` of 0 is one no request has used ([`UNUSED`]).
    fn now(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64 + 1
    }

    /// Runs `f` on the tenant's slot, locked. The slot is re-checked against
    /// the registry once locked: one that was dropped in the meantime (the
    /// tenant closed and a new slot took its place) is not the one to act
    /// on, and acting on it could open a second instance of the file. A
    /// slot left closed is dropped from the registry on the way out, so the
    /// map holds open tenants only -- a request naming tenants that do not
    /// exist leaves nothing behind.
    ///
    /// Lock order is slot, then registry; nothing takes a slot lock while
    /// holding the registry.
    fn with_slot<R>(&self, name: &str, f: impl FnOnce(&mut Held) -> R) -> R {
        loop {
            let slot = Arc::clone(self.registry().entry(name.to_string()).or_insert_with(|| {
                Arc::new(Slot {
                    held: Mutex::new(Held::Closed),
                })
            }));
            let mut held = slot.held.lock().unwrap_or_else(|e| e.into_inner());
            let current = self
                .registry()
                .get(name)
                .is_some_and(|s| Arc::ptr_eq(s, &slot));
            if !current {
                continue;
            }
            let out = f(&mut held);
            if matches!(*held, Held::Closed) {
                let mut reg = self.registry();
                if reg.get(name).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
                    reg.remove(name);
                }
            }
            return out;
        }
    }

    /// A snapshot of the slots, taken without holding the registry after.
    /// Has every tenant's database test what a scoped token writes against
    /// its rules (`access::Check`), as [`crate::Server::new`] has a single
    /// database: those open now and each opened after. A node serving JSON
    /// Web Tokens without it took a scoped write outside the token's
    /// filter, `WITH CHECK` being a hook no tenant had installed.
    pub fn check_scoped_writes(&self) {
        self.checked.store(true, Ordering::SeqCst);
        for slot in self.all_slots() {
            let held = slot.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Held::Open(t) = &*held {
                // A second install finds it there and is refused: harmless.
                let _ = crate::held::write(&t.db).install_plugin(&crate::access::CheckPlugin);
            }
        }
    }

    /// `--call-max-rows` for each tenant's database, and the policy whose
    /// `call` lines naming a statement a tenant does not hold are logged as
    /// it opens: those open now and each opened after.
    pub fn set_calls(&self, max_rows: usize, access: Option<Arc<crate::access::Access>>) {
        *self.calls.lock().unwrap_or_else(|e| e.into_inner()) = (max_rows, access);
        for slot in self.all_slots() {
            let held = slot.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Held::Open(t) = &*held {
                crate::held::write(&t.db).set_call_max_rows(max_rows);
            }
        }
    }

    fn all_slots(&self) -> Vec<Arc<Slot>> {
        self.registry().values().cloned().collect()
    }

    /// The followers of the copies open here, by tenant, in no order: what
    /// a node's comparisons with their primaries go through in turn
    /// (`--replica-compare`).
    pub fn followers(&self) -> Vec<(String, Arc<Follower>)> {
        let slots: Vec<(String, Arc<Slot>)> = self
            .registry()
            .iter()
            .map(|(name, slot)| (name.clone(), Arc::clone(slot)))
            .collect();
        let mut out = Vec::new();
        for (name, slot) in slots {
            let held = slot.held.lock().unwrap_or_else(|e| e.into_inner());
            if let Held::Open(t) = &*held {
                if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
                    out.push((name, Arc::clone(f)));
                }
            }
        }
        out
    }

    fn refuse_if_shutting_down(&self) -> std::result::Result<(), Refused> {
        if self.shutting_down.load(Ordering::SeqCst) {
            return Err(Refused(503, "the node is shutting down".into()));
        }
        Ok(())
    }

    /// The tenant, opened if it is on disk and not open yet. 404 when there
    /// is no such file: a tenant comes into being through `create`, never
    /// by a request naming it, or a typo would make an empty database.
    pub fn get(&self, name: &str) -> std::result::Result<Arc<Tenant>, Refused> {
        self.get_noting(name).map(|(t, _)| t)
    }

    /// [`Self::get`], and whether this call opened it.
    fn get_noting(&self, name: &str) -> std::result::Result<(Arc<Tenant>, bool), Refused> {
        check_name(name)?;
        let t = self.with_slot(name, |held| {
            if let Held::Open(t) = held {
                t.last_used.store(self.now(), Ordering::Relaxed);
                return Ok((Arc::clone(t), false));
            }
            self.refuse_if_shutting_down()?;
            let path = self.path(name);
            if !path.exists() {
                return Err(Refused(404, format!("no tenant `{name}` on this node")));
            }
            let t = self.open_file(name, &path)?;
            *held = Held::Open(Arc::clone(&t));
            Ok((t, true))
        });
        let (t, opened) = t?;
        if opened {
            self.make_room(name, false);
        }
        Ok((t, opened))
    }

    /// The tenant for a scheduled run, or for the hint's learning
    /// ([`crate::schedule::Node`]), and whether this opened it: opened as a
    /// request opens it -- under its slot, its lock and the memory ceiling
    /// -- but no use of it. Its `last_used` stays as it was, and one opened
    /// here counts as never used ([`UNUSED`]): a client's open evicts it
    /// before any tenant a client touched, and this open evicts none a
    /// client touched, never a hot tenant for a nightly purge. 404 where
    /// there is no file. For a `run`, `None` where it is closed and its
    /// lease lets this node write it no more: opened, it would run nothing,
    /// and a node whose lease lapsed opened each of its scheduled tenants a
    /// minute to find so.
    pub(crate) fn for_run(
        &self,
        name: &str,
        run: bool,
    ) -> std::result::Result<Option<(Arc<Tenant>, bool)>, Refused> {
        check_name(name)?;
        let t = self.with_slot(name, |held| {
            if let Held::Open(t) = held {
                return Ok(Some((Arc::clone(t), false)));
            }
            self.refuse_if_shutting_down()?;
            if run && self.lease.as_ref().is_some_and(|l| l.allows(name).is_err()) {
                return Ok(None);
            }
            let path = self.path(name);
            if !path.exists() {
                return Err(Refused(404, format!("no tenant `{name}` on this node")));
            }
            let t = self.open_file(name, &path)?;
            t.last_used.store(UNUSED, Ordering::Relaxed);
            *held = Held::Open(Arc::clone(&t));
            Ok(Some((t, true)))
        })?;
        if let Some((_, true)) = &t {
            self.make_room(name, true);
        }
        Ok(t)
    }

    /// Closes a tenant a scheduled run opened ([`Self::for_run`]), its run
    /// done, unless a request used it meanwhile -- its `last_used` moved --
    /// or something holds it: then it closes as any tenant does, idle.
    /// Whether it closed.
    pub(crate) fn close_after_run(&self, name: &str) -> bool {
        self.with_slot(name, |held| match held {
            Held::Open(t) if t.last_used.load(Ordering::Relaxed) == UNUSED => self.close(held),
            _ => false,
        })
    }

    /// Takes this tenant's writes on a replica node: its history forks
    /// here and the follower stops. The failover is one tenant at a time,
    /// because a node's tenants are separate databases -- there is nothing
    /// to make atomic between them.
    pub fn promote(&self, name: &str) -> std::result::Result<(u64, u64), Refused> {
        self.promote_as(name, &Expected::default())
    }

    /// [`Tenants::promote`], the copy held to what the router knows of its
    /// tenant ([`Expected`]): one that is not the tenant as its primary has
    /// it is refused, 409, unless `force`.
    pub fn promote_as(
        &self,
        name: &str,
        want: &Expected,
    ) -> std::result::Result<(u64, u64), Refused> {
        self.promote_heard(name, want).map(|(seq, id, _)| (seq, id))
    }

    /// [`Tenants::promote_as`], and what the copy knew of its primary as
    /// it was promoted ([`crate::replication::Heard`]): what the admin's
    /// promotion answers and a router's failover logs. A copy with no
    /// follower running knew nothing of it: not connected, never heard.
    pub fn promote_heard(
        &self,
        name: &str,
        want: &Expected,
    ) -> std::result::Result<(u64, u64, crate::replication::Heard), Refused> {
        // Its identity goes with its `.follows`, which the promotion
        // removes, synced: a copy a router noted as left and a failover
        // promotes is a live tenant from here, and a reclaim naming what it
        // was took it ([`crate::instance`]). A standby's copy made with its
        // node, which has no `.follows`, was given no identity.
        let promoted = self.promote_held(name, want);
        // And it is given a fresh one, unsynced, which the promote answers
        // with and the promoting router records: once this node fails over
        // in its turn, its file follows the tenant's next primary by it, as
        // the create's did after the first failover. Lost to a crash, the
        // file carries none and is reported. No router behind the promoting
        // one learns it, so none names the live primary by it.
        if promoted.is_ok() {
            self.identity(name, true);
        }
        // The fork's history reached the feed as its record was appended;
        // the node's stream sends it on before the writes after it.
        self.touch(name);
        promoted
    }

    fn promote_held(
        &self,
        name: &str,
        want: &Expected,
    ) -> std::result::Result<(u64, u64, crate::replication::Heard), Refused> {
        // A copy whose name a power cut left half swapped is met as its
        // open meets it ([`Self::half_swapped`]): its swap's image finished
        // and promoted, or what a refusal kept refused in the open's words
        // (500), which the failing-over router logs -- where "no tenant" sent
        // the operator to look for a copy never made.
        //
        // Looked for with no lock first: where nothing is beside the name,
        // there is nothing to finish, and the promotion answers 404 without
        // the lock. Taken to look there too, as #782 had it, the lock made
        // `<name>.fennec.lock` beside every name a node was asked to promote
        // and never held, kept as every lock file is: removed, a process
        // that opened it before the removal and locked it after would hold
        // a lock no later opener sees ([`Self::delete_unfrozen`]).
        let t = match self.get(name) {
            Err(Refused(404, why)) => {
                let path = self.path(name);
                if !fennec_core::fs::anything_beside(&fennec_core::fs::resolved(&path)) {
                    return Err(Refused(404, why));
                }
                match self.half_swapped(name, &path, "promote")? {
                    Some(_) => self.get(name)?,
                    None => return Err(Refused(404, why)),
                }
            }
            t => t?,
        };
        // A test's hold between the tenant taken and its steer.
        #[cfg(test)]
        syncs::held::pass(&format!("{name}#promoting"));
        // Judged and promoted one at a time with a follow of the node the
        // copy follows already, which holds the slot this does not: a
        // follow under way is waited for, and judged after it.
        let _steering = t.steer();
        // A copy that is not its tenant as the primary has it is refused:
        // promoted, a copy that never took its primary's image was an empty
        // primary, and the tenant's rows, whole on its old primary's node,
        // were wiped from there once that node came back and its copy was
        // made to follow this one; an old primary's copy made to follow the
        // tenant's new primary, promoted before it heard from it, took back
        // every write since the failover before. Refused, the tenant stays
        // where its rows are until that node returns.
        let heard = self.heard_since_told(name);
        let refused = refusal(name, &t.read(), t.ready.load(Ordering::SeqCst), heard, want);
        match (refused, want.force) {
            (Some(why), false) => {
                return Err(Refused(
                    409,
                    format!("{why}. {{\"force\": true}} promotes it all the same"),
                ))
            }
            (refused, true) => {
                // The operator's deliberate word, in the audit log whatever
                // it overrode: what the tenant had since is theirs to lose.
                let overrode = refused.as_deref().unwrap_or("");
                crate::log!("tenant `{name}` promoted by force: {overrode}");
                crate::audit::event(
                    "promote_forced",
                    &[
                        ("tenant", crate::audit::Field::Text(name)),
                        ("overrode", crate::audit::Field::Text(overrode)),
                    ],
                );
            }
            (None, false) => {}
        }
        // Promoted, it follows nobody: the record would have the next open
        // make it follow its old primary again.
        // And it is ready: a promoted copy that never heard from its primary
        // since it opened -- a standby's, which a node pair's restart left
        // waiting for a hello no primary now sends -- answered every marked
        // read 503 for as long as it stayed open.
        let forget = |done| {
            t.ready.store(true, Ordering::SeqCst);
            self.forget_following(name)
                .map_err(|e| Refused(500, format!("tenant `{name}` promoted, but {e}")))?;
            Ok(done)
        };
        if let Some(follower) = t.repl.as_ref().and_then(|r| r.follower()) {
            let done = follower
                .promote_heard(fresh_id())
                .map_err(|e| Refused(500, e.to_string()))?;
            return forget(done);
        }
        // A replica's file with nothing following for it -- a node started
        // without --replica-of, after a failover left it unpromoted -- is
        // promoted where it stands, as `fennec-server --promote` promotes a file.
        // It could not be before: it opened refusing writes, and nothing on
        // the running node could make it take them.
        let mut g = crate::held::write(&t.db);
        if !g.history().following {
            return Err(Refused(409, format!("tenant `{name}` is not a replica")));
        }
        let id = crate::replication::fork_id(g.history(), fresh_id());
        g.fork(id)
            .and_then(|_| g.sync())
            .and_then(|_| g.note_run())
            .map_err(|e| Refused(500, e.to_string()))?;
        forget((g.change_seq(), id, Default::default()))
    }

    /// Has a tenant follow `from`, the node its primary is on -- or, with
    /// none, the node this one is the standby of: a primary's file made a
    /// replica's, or a replica's made to follow the node its tenant moved
    /// to. What the router asks of the node it places a replica on, and of
    /// a node rejoining after a failover, for each tenant it held: the
    /// writes that node took that were never sent are gone, the trade a
    /// failover makes.
    pub fn follow(&self, name: &str, from: Option<&str>) -> std::result::Result<(), Refused> {
        self.follow_lineage(name, from, None)
    }

    /// [`Tenants::follow`], the tenant told the lineage its primary is of
    /// (a router's read replica): kept in `.follows`, and a primary of
    /// another taken nothing from ([`Follower::expect_lineage`]).
    pub fn follow_lineage(
        &self,
        name: &str,
        from: Option<&str>,
        lineage: Option<u32>,
    ) -> std::result::Result<(), Refused> {
        // Naming no identity, it judges none: never `Kept::Other`.
        match self.follow_as(name, from, lineage, None, None, false) {
            Err(Kept::Refused(r)) => Err(r),
            _ => Ok(()),
        }
    }

    /// [`Tenants::follow_lineage`], the file given an identity as it is made
    /// to follow, which it answers with (its old one gone and the new one
    /// there in one rename, just before `.follows` says so,
    /// [`instance::turn`]): before then it may have been a file a router
    /// left, and noted under the identity it had. A file whose open then
    /// fails is left none: what keeps it from opening is an operator's to
    /// see, and a reclaim naming the follow's identity would take it. One is
    /// minted where none is `proposed`; a proposal is
    /// the identity of the file the router's own `PUT` made, kept only where
    /// the file carried it as the follow began, and none given otherwise.
    /// A follow the router gave up on and noted under it may land late,
    /// after the router took that file back and made the tenant's replica
    /// there again: given as proposed, the live replica took the identity a
    /// stale row still names -- a router promoted behind the one that took
    /// it back -- and a reclaim of that row took it.
    ///
    /// `named`, where given, is a router's word on the file it means: the
    /// follow is made only where the file carries one of those identities,
    /// judged under the slot as a reclaim is ([`Kept::Other`] otherwise),
    /// and then given its proposal. It is how a router has a file it placed
    /// -- an old primary back from a failover -- follow the tenant's new
    /// primary: an identity goes with every change of what the file is (a
    /// follow puts the old one away, a promotion voids it), so one a router
    /// recorded never names a live primary another placed since. So it is
    /// made over a frozen file too, a follow naming none refused there: a
    /// move's source its router could not thaw -- cut off, then failed over
    /// -- is the tenant's old primary as any is, and refused as frozen it
    /// was no copy again until its node restarted.
    ///
    /// `reader` marks the copy a read replica's, kept in `.follows`: its
    /// stream says so, and no hook's answer at its primary waits for it.
    pub fn follow_as(
        &self,
        name: &str,
        from: Option<&str>,
        lineage: Option<u32>,
        proposed: Option<u64>,
        named: Option<&[u64]>,
        reader: bool,
    ) -> std::result::Result<Option<u64>, Kept> {
        check_name(name)?;
        let Some(repl) = &self.repl else {
            return Err(Refused(
                409,
                "this node replicates nothing (--replication-token)".into(),
            )
            .into());
        };
        match from {
            Some(url) => {
                crate::replication::Upstream::check_node(url).map_err(|_| {
                    Refused(
                        400,
                        format!("`{url}` is not a node's address: http://host:port"),
                    )
                })?;
            }
            None if repl.upstream.is_none() => {
                return Err(Refused(
                    409,
                    "this node is nobody's standby (--replica-of): name the node to follow, \
                     {\"from\": \"http://host:port\"}"
                        .into(),
                )
                .into());
            }
            _ => {}
        }
        let wanted = from.map(str::to_string).or_else(|| repl.upstream.clone());
        if named.is_none() {
            self.open_kept_frozen(name)?;
        }
        let followed = self.with_slot(name, |held| {
            self.refuse_if_shutting_down()?;
            let path = self.path(name);
            let had = self.carried(name, held);
            if let Some(named) = named {
                if !had.is_some_and(|id| named.contains(&id)) {
                    return Err(Kept::Other(had));
                }
            }
            let kept = proposed.is_none() || named.is_some() || had == proposed;
            let id = kept.then(|| proposed.unwrap_or_else(fresh_id));
            let give = |held: &Held| id.and_then(|_| self.stamp(name, id, held));
            // The node it follows recorded, its identity turned with it: an
            // open file's held off its swaps, whose note of the identity it
            // had would bring it back.
            let record = |open: Option<&Tenant>| {
                self.record_following(name, from, lineage, reader, &mut || {
                    let mut bound = open.map(|t| t.bound());
                    instance::turn(&self.dir, name, &path, id, bound.as_deref_mut())
                })
                .map_err(|e| {
                    Refused(
                        500,
                        format!("could not record the node tenant `{name}` follows: {e}"),
                    )
                })
            };
            if let Held::Open(t) = &*held {
                // Let go before its lock is asked for, as a release lets go
                // first: a rebuild of a worn graph that has built it waits
                // for the write lock to place it, and a reader asking after
                // it waits behind it on each platform's lock. Looked at
                // first, the follow waited out the place, and the rebuild,
                // never told, placed a graph into a database going; where a
                // read held the lock until the let-go -- a test's -- the
                // follow and the rebuild waited for good (run 50498927387,
                // on Windows). Taken back where the tenant stays open,
                // following that node already or frozen: a rebuild told
                // meanwhile gives up, as at a release refused, and the next
                // look begins it again.
                crate::held::let_go(&t.db);
                // One at a time with a promotion, which takes the tenant
                // outside the slot: one forking the copy between the look
                // below and the follower started again left a primary with
                // its follower running and its `.follows` recorded.
                let steering = t.steer();
                let again = t.read().history().following && self.upstream_of(name) == wanted;
                let is_frozen = !again && named.is_none() && t.is_frozen();
                if again || is_frozen {
                    crate::held::taken_back(&t.db);
                }
                if again {
                    // A test's hold between the look and the halt.
                    #[cfg(test)]
                    syncs::held::pass(&format!("{name}#again"));
                    // Following that node already: its stream is begun again
                    // and the copy is not ready until the node says hello.
                    // The tenant there may be another than the one it heard
                    // -- deleted and made again while this copy was cut off
                    // -- and a router placing a read replica over a file it
                    // found on the node asks for no more than this follow.
                    // Halted before the record is written again, not heard
                    // from: a hello of the stream before, noted after it,
                    // would mark heard a copy that heard nothing since.
                    // Renewed all the same: a copy a router left following
                    // this node and adopts is its replica from here.
                    self.put_away_hooks(name)?;
                    let follower = t.repl.as_ref().and_then(|r| r.follower());
                    if let Some(f) = follower {
                        f.halt();
                    }
                    let recorded = record(Some(t));
                    if let Some(f) = follower {
                        if recorded.is_ok() {
                            f.expect_lineage(lineage);
                            f.read_replica(reader);
                            t.ready.store(false, Ordering::SeqCst);
                        }
                        f.start(format!("fennec-replica-{name}")).map_err(|e| {
                            Refused(500, format!("tenant `{name}` could not follow again: {e}"))
                        })?;
                    }
                    return Ok(recorded.map(|_| give(held))?);
                }
                // Let go before the release, which waits for the tenant's
                // holders: a promotion waiting for its steer holds it.
                drop(steering);
                // Closed first: one instance over the file, always. What it
                // served ends -- a primary's file made a replica's feeds a
                // replica no longer -- and its follower, which holds the
                // database rather than the tenant, is halted, or it would go
                // on writing the file under the next instance.
                if is_frozen {
                    return Err(frozen(name).into());
                }
                self.release(t, name)?;
                *held = Held::Closed;
            }
            if !path.exists() {
                return Err(Refused(404, format!("no tenant `{name}` on this node")).into());
            }
            // Its file's lock before anything of it changes, as a delete
            // takes it, and kept through the open: a compact beside may hold
            // the database, and its sink, past the release, its swap writing
            // the identity it read before the turn back after it. And a file
            // another process has open is refused as it was, identity and
            // all.
            let lock = hold_tenant(name, &path)?;
            self.put_away_hooks(name)?;
            record(None)?;
            let t = self.open_as(name, &path, lock, true).inspect_err(|_| {
                let _ = instance::put_away(&self.dir, name);
            })?;
            *held = Held::Open(t);
            Ok(give(held))
        });
        self.touch(name);
        followed
    }

    /// Creates an empty tenant. 409 when it exists.
    pub fn create(&self, name: &str) -> std::result::Result<Arc<Tenant>, Refused> {
        self.create_as(name, None).map(|(t, _)| t)
    }

    /// [`Self::create`], the file given its identity -- `proposed`, a
    /// router's, or one minted -- which it answers with
    /// ([`crate::instance`]): none where the sidecar was not written.
    pub fn create_as(
        &self,
        name: &str,
        proposed: Option<u64>,
    ) -> std::result::Result<(Arc<Tenant>, Option<u64>), Refused> {
        check_name(name)?;
        let made = self.with_slot(name, |held| {
            let path = self.path(name);
            if matches!(held, Held::Open(_)) || path.exists() {
                return Err(Refused(409, format!("tenant `{name}` already exists")));
            }
            // Claimed as an install claims it, the look and the claim one
            // step: an install under way refuses the create at once (503),
            // and one coming after meets this claim. Only looked for, an
            // install claiming the name between the look and the open's
            // `<file>.lock` had the create wait the lock out under the slot,
            // every request for the name with it, then answered 500.
            let _claim = self.claim(name, "made")?;
            self.refuse_if_shutting_down()?;
            // Its lock from here to its open's end, which holds it on.
            let lock = hold_tenant(name, &path)?;
            // A tenant a power cut left half swapped, its name gone and its
            // swap's image beside it, is met first ([`half_swapped_held`]):
            // taken by the create's open, it answered as a new tenant with
            // the old one's rows, its identity put away before it.
            if half_swapped_held(name, &path, "create")?.is_some() {
                return Err(finished_there(name));
            }
            // An identity a file of the name left -- a binary from before
            // this one deleting it -- names another file, and goes before
            // this one is made, where a file system that keeps no birth
            // time could give it that one's inode ([`instance`]). So does
            // the freeze of one.
            self.put_away(name)?;
            self.put_away_freeze(name)?;
            // Made beside, empty, as the open would make it, and given its
            // identity before it has the name ([`instance::stamp_beside`]);
            // where an install writes, whose leftovers a start sweeps.
            let unmade =
                |e: std::io::Error| Refused(500, format!("could not make tenant `{name}`: {e}"));
            let file = fennec_core::fs::resolved(&path);
            let beside = fennec_core::fs::beside(&file, "importing");
            drop(fennec_core::fs::create_private(&beside).map_err(unmade)?);
            let id = proposed.unwrap_or_else(fresh_id);
            let id = (!self.standby())
                .then(|| instance::stamp_beside(&self.dir, name, &beside, id))
                .and_then(|given| self.given(name, id, given));
            std::fs::rename(&beside, &file).map_err(unmade)?;
            let t = self.open_as(name, &path, lock, false)?;
            *held = Held::Open(Arc::clone(&t));
            Ok((t, id))
        })?;
        self.make_room(name, false);
        self.touch(name);
        Ok(made)
    }

    /// The identity `name`'s file carries ([`crate::instance`]), asked
    /// under its slot, where every change of it is made.
    pub fn instance(&self, name: &str) -> Option<u64> {
        check_name(name).ok()?;
        self.identity(name, false)
    }

    /// Asks a file's identity under its slot, minting one where it has
    /// none with `mint` (a freeze's, an open file's): one closure for both,
    /// as each `with_slot` is a copy of the slot's code of its own (1.5 KB
    /// each), kept out of line for it.
    #[inline(never)]
    fn identity(&self, name: &str, mint: bool) -> Option<u64> {
        self.with_slot(name, |held| {
            let carried = self.carried(name, held);
            match held {
                Held::Open(_) if mint && carried.is_none() => self.stamp(name, None, held),
                _ => carried,
            }
        })
    }

    /// Whether this node is a standby (`--replica-of`): a copy made on it
    /// with its node follows by the node's word, with no `.follows`, so a
    /// promotion leaves standing what it carries -- it is given nothing at a
    /// create or an install, and no router reads a standby's answers to
    /// either ([`crate::instance`]).
    fn standby(&self) -> bool {
        self.repl.as_ref().is_some_and(|r| r.upstream.is_some())
    }

    /// The identity under the slot: an open file's where the sidecar names
    /// it as this process took it -- its own renames since are bound as it
    /// closes -- a closed one's only where the sidecar names that file; in
    /// either, only in the role it has ([`instance::carried`]).
    fn carried(&self, name: &str, held: &Held) -> Option<u64> {
        match held {
            Held::Open(t) => {
                let bound = t.bound();
                instance::held(&self.dir, name, bound.file)
            }
            Held::Closed => instance::carried(&self.dir, name, &self.path(name)),
        }
    }

    /// Gives a file the slot holds, just made or changed, its identity:
    /// `proposed`, or one minted, bound to the file as it stands -- which an
    /// open tenant then holds it as. None where the sidecar was not written.
    /// Out of line: inlined into its five callers, it was 7 KB of the
    /// server.
    #[inline(never)]
    fn stamp(&self, name: &str, proposed: Option<u64>, held: &Held) -> Option<u64> {
        let id = proposed.unwrap_or_else(fresh_id);
        let mut bound = match held {
            Held::Open(t) => Some(t.bound()),
            Held::Closed => None,
        };
        let given = instance::stamp(&self.dir, name, &self.path(name), id, bound.as_deref_mut());
        self.given(name, id, given)
    }

    /// `id`, where the sidecar giving it was written; else none, said, and
    /// nothing left of it.
    fn given(&self, name: &str, id: u64, given: std::io::Result<()>) -> Option<u64> {
        match given {
            Ok(()) => Some(id),
            Err(e) => {
                crate::log!(
                    "tenant `{name}`'s file was given no identity, and a file a router \
                     leaves there is reported, never taken back: {e}"
                );
                let _ = instance::put_away(&self.dir, name);
                None
            }
        }
    }

    /// Puts away the identity of a file about to go, or left by one gone
    /// where another is about to be made, under its slot: a router that
    /// noted the file as left under it takes back nothing that comes after.
    /// Refused (500) where it could not be. A follow turns it instead
    /// ([`instance::turn`]).
    ///
    /// Its hook secrets go with it ([`Self::put_away_hooks`]).
    fn put_away(&self, name: &str) -> std::result::Result<(), Refused> {
        instance::put_away(&self.dir, name).map_err(|e| {
            Refused(
                500,
                format!("tenant `{name}`'s identity could not be put away before it changes: {e}"),
            )
        })?;
        self.put_away_hooks(name)
    }

    /// Puts away a tenant's hook secrets, synced
    /// (`tenant_hooks::Store::put_away`): a later file at the place --
    /// another tenant of the name, a copy following another primary -- is
    /// armed by no set this one held.
    fn put_away_hooks(&self, name: &str) -> std::result::Result<(), Refused> {
        self.hooks.put_away(name).map_err(|e| {
            Refused(
                500,
                format!(
                    "tenant `{name}`'s hook secrets could not be put away before it changes: {e}"
                ),
            )
        })
    }

    /// Puts away the freeze kept for a file of `name` gone since, synced,
    /// before another is made there: a later file is held by none of it.
    fn put_away_freeze(&self, name: &str) -> std::result::Result<(), Refused> {
        self.freezes.end(name).map_err(|e| {
            Refused(
                500,
                format!("tenant `{name}`'s freeze could not be put away before it changes: {e}"),
            )
        })
    }

    /// Opens tenant `name` where a freeze is kept for its file, before what
    /// goes beside that file is changed: its open says whether the freeze
    /// stands ([`frozen::Freezes::standing`]), its fence refuses the change,
    /// and a frozen tenant is closed by nothing. Asked of an open tenant
    /// alone, a quota, a hook or a follow landed on a move's source whose
    /// node had started again and opened it for nobody yet. One no freeze is
    /// kept for pays a map's look.
    fn open_kept_frozen(&self, name: &str) -> std::result::Result<(), Refused> {
        match self.freezes.holds(name) {
            true => self.get(name).map(|_| ()),
            false => Ok(()),
        }
    }

    /// What a create, an install or a promotion of `name` (`by`), whose
    /// file at `path` is gone, meets beside it, under the tenant's lock,
    /// before anything of the name is put away or made: nothing a swap
    /// renames in (`None`); a swap's whole image, renamed in as a node's
    /// start renames it and logged in the open's words, the tenant there --
    /// a create and an install answer 409 "already exists" as for any
    /// tenant there ([`finished_there`]), which a router takes as the tenant
    /// placed, and a promotion promotes it; or what an open refuses, kept
    /// for a person to decide, 500 with the open's words
    /// ([`fennec_core::fs::finish_swap`]). Each pays a `lstat` of each side
    /// name, under the lock it holds ([`half_swapped_held`]); a promotion,
    /// which takes it here, asks the `lstat`s first with none, and takes it
    /// only where something is beside the name
    /// ([`fennec_core::fs::anything_beside`]).
    fn half_swapped(
        &self,
        name: &str,
        path: &Path,
        by: &str,
    ) -> std::result::Result<Option<fennec_core::fs::Swept>, Refused> {
        let _held = hold_tenant(name, path)?;
        half_swapped_held(name, path, by)
    }

    /// Tenant `name`'s run as it opens to take writes
    /// ([`crate::replication::settle_run`]), the fork of a file that did
    /// not stop clean said.
    fn settle_run(
        &self,
        name: &str,
        db: &mut Database,
        replicating: bool,
    ) -> fennec_core::error::Result<()> {
        let forked = crate::replication::settle_run(db, replicating)?;
        if let Some(id) = forked.filter(|_| !db.stopped_clean()) {
            let what = format!("tenant {name}");
            crate::log!(
                "{}",
                crate::replication::unclean_fork(&what, db.change_seq(), id)
            );
        }
        Ok(())
    }

    /// Removes `file`, the one an open of tenant `name` at `path` made and
    /// could not make durable, once its database was let go: under
    /// `<file>.lock` taken again, as a delete removes a file
    /// ([`Self::delete_unfrozen`]). The database's own hold went with it,
    /// so removed after the drop with none, a process that took the lock
    /// meanwhile -- a shell, an app -- wrote on into a file gone; removed
    /// before it, under the hold, a mapped file stays where it is open
    /// (Windows). Held by another by then, the file is its, and stays. Its
    /// identity goes before it, as at a delete.
    fn take_back_made(&self, name: &str, path: &Path, file: &Path) {
        let _ = instance::put_away(&self.dir, name);
        let Ok(_held) = hold_tenant(name, path) else {
            return;
        };
        if std::fs::remove_file(file).is_ok() {
            let _ = step("taken back");
        }
        // A sync log its first durability began names the file gone.
        let _ = fennec_core::fs::forget_sync_log(path);
    }

    /// Opens a tenant's file, its lock taken first. A file held is said in the
    /// log, once until it opens: a client told to come back does and says
    /// nothing, and the node's own opens -- for a scheduled statement, for its
    /// stream to an archive -- pass over a 503 without a word.
    fn open_file(&self, name: &str, path: &Path) -> std::result::Result<Arc<Tenant>, Refused> {
        let lock = hold_tenant(name, path);
        self.said_held(name, &lock);
        self.open_as(name, path, lock?, false)
    }

    fn said_held(
        &self,
        name: &str,
        lock: &std::result::Result<fennec_abi::lock::FileLock, Refused>,
    ) {
        let mut said = (self.held_elsewhere.lock()).unwrap_or_else(|e| e.into_inner());
        match (lock, said.iter().position(|n| n == name)) {
            (Err(Refused(503, why)), None) => {
                said.push(name.into());
                crate::log!(
                    "{why}; until then its requests are answered 503, and its scheduled \
                     statements and its archive wait (said once)"
                );
            }
            (Ok(_), Some(i)) => {
                said.swap_remove(i);
            }
            _ => {}
        }
    }

    /// Opens a tenant's file under its `lock` ([`hold_tenant`]); `demote`
    /// makes a primary's file follow.
    fn open_as(
        &self,
        name: &str,
        path: &Path,
        lock: fennec_abi::lock::FileLock,
        demote: bool,
    ) -> std::result::Result<Arc<Tenant>, Refused> {
        let failed = |e: fennec_core::error::Error| {
            Refused(500, format!("could not open tenant `{name}`: {e}"))
        };
        // `<file>.lock` before the open, held by the database's sink and let
        // go with the database, whoever drops it last. Taken by nothing, a
        // shell over `acme.fennec` beside the node appended its write where
        // the node appended its next, and the file opened no more.
        //
        // The file as this process takes it, before anything here can
        // rename it: its identity is the sidecar's only where the sidecar
        // names this file ([`instance::held`]). None for a file the open
        // makes.
        let taken = instance::binding(path).ok();
        // Told of each image the file's sink is to rename over it, a
        // compact's or its primary's, before it does: a kill after the
        // rename and before the close leaves the file its identity, and its
        // hook secrets.
        let opened = OPENS.fetch_add(1, Ordering::Relaxed);
        let bound = Arc::new(Mutex::new(instance::Bound::taken(taken, opened)));
        let within = {
            let (bound, file) = (Arc::clone(&bound), path.to_path_buf());
            let (hooks, freezes) = (Arc::clone(&self.hooks), Arc::clone(&self.freezes));
            let name = name.to_string();
            move |mut sink: Box<dyn Sink>| {
                sink.on_swap(Box::new(move |side| {
                    let mut bound = bound.lock().unwrap_or_else(|e| e.into_inner());
                    freezes.rebind(&name, &file);
                    instance::swapping(&mut bound, &file, side);
                    hooks.swapping(&file, &bound);
                    freezes.swapping(&name);
                }));
                fennec_abi::lock::holding(lock)(sink)
            }
        };
        // Made by this open where it is missing or empty: written the magic
        // alone (`fs::open`), with no fsync.
        let file = fennec_core::fs::resolved(path);
        // Missing alone: a `stat` that fails otherwise -- a permission, an
        // I/O error -- says nothing of this open having made the file, and
        // taken for it, a failed fsync then removed a tenant that was there.
        let made = match std::fs::metadata(&file) {
            Ok(m) => m.len() == 0,
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        };
        let (mut db, feed) = match &self.repl {
            None => {
                let db = fennec_core::fs::open_serving(path, self.mapped, Box::new(within));
                (db.map_err(failed)?, None)
            }
            Some(r) => {
                let file = path.to_string_lossy().into_owned();
                let (db, feed) =
                    crate::replication::open_serving_within(&file, r.buffer, self.mapped, within)
                        .map_err(failed)?;
                (db, Some(feed))
            }
        };
        if let Some(c) = db.cut_on_open() {
            crate::log!(
                "tenant {name}: cut {} bytes at {} ({} records) off its file's end, a torn tail: \
                 no whole record after it says a sync covered it",
                c.bytes,
                c.at,
                c.records
            );
        }
        for s in db.swept_on_open() {
            crate::log!("tenant {name}: {}", s.said(&path.display()));
        }
        // A swap's image the open renamed into the name (`Swept::taken`) is
        // no file it made: its rename was made durable as a swap's, and a
        // failed sync here took it back, every write of it with it.
        let made = made && !db.swept_on_open().iter().any(|s| s.taken);
        // A file this open made -- a tenant created -- is on disk with its
        // name before anything says the tenant is there, as a file renamed
        // into a database's place is: its magic fsynced by the database's
        // first durability, which covers what the sink did not append
        // (`Disk::inherited`), and its name by its directory's fsync.
        // Answered with neither, a create a power loss took back left the
        // router placing a tenant on a node that had no file. Not durable,
        // the file goes, the create undone.
        if made {
            if let Err(e) = made_durable(&mut db, &file) {
                drop((db, feed));
                self.take_back_made(name, path, &file);
                return Err(failed(e));
            }
        }
        // A tenant's role is its file's, not the node's. A replica's file
        // goes on following; a primary's stays one, a tenant a failover
        // promoted here included; and a file new to a replica node follows,
        // being the standby copy the router made. Every file on a node with
        // --replica-of was made to follow once, so a promotion was undone at
        // the next open -- an idle close, a restart with the same flags --
        // and the old primary's image then wiped the writes taken since. A
        // rejoining node's tenants follow when told to (`follow`).
        // As the file had it: a fork the open made where it did not stop
        // clean is no primary's (`Database::history_found`).
        let history = db.history_found();
        let upstream = self.upstream_of(name);
        let following = match (&upstream, history.following) {
            (Some(_), true) => true,
            (Some(_), false) if demote || history.lineage.is_empty() => {
                // On disk before the follow is answered: the router counts
                // the copy as the tenant's replica from then on. Left in the
                // sink's buffer -- a copy waiting on its primary's image
                // writes nothing meanwhile -- the record went with a kill,
                // and the restart opened the old primary's file as a
                // primary's, following nothing, with nothing in the log
                // (`make chaos`'s catch-up fault, five runs on 2026-11-13).
                db.follow(history.lineage.clone())
                    .and_then(|_| db.sync())
                    .and_then(|_| Ok(step("made to follow")?))
                    .map_err(failed)?;
                true
            }
            // A primary's run: a history of its own where the file did
            // not stop clean, so no change stream resumes past changes a
            // power loss took, or where a node with replicas is to ship it
            // and it is on the root's (`replication::settle_run`).
            (Some(_), false) => {
                self.settle_run(name, &mut db, false).map_err(failed)?;
                false
            }
            (None, false) => {
                let replicating = self.repl.is_some();
                self.settle_run(name, &mut db, replicating)
                    .map_err(failed)?;
                false
            }
            (None, true) => {
                crate::log!(
                    "tenant `{name}` is a replica's file and this node follows no other: \
                     it takes no write until POST /_admin/tenants/{name}/promote"
                );
                false
            }
        };
        if let Some(setup) = &self.setup {
            setup(&mut db).map_err(|e| Refused(500, e.to_string()))?;
        }
        // Its events are taken at `/t/<tenant>/_hooks/<name>`, verified by
        // the secrets the node keeps beside it -- this open's where they
        // name the file it took, put away where they name another, which a
        // restore put in its place under the running node -- and a
        // statement taking a hook the tenant holds none for is said.
        self.hooks.opened(name, taken, opened);
        db.allow_hooks();
        // The listings' `armed`: whether the tenant's set holds a hook that
        // takes its events as a listing is written -- not one kept with
        // `key delivery`, its events refused -- the router setting and
        // taking them away while the tenant is open.
        let (store, tenant) = (Arc::clone(&self.hooks), name.to_string());
        db.arm_hooks(Arc::new(move |h| store.armed(&tenant, h)));
        self.hooks.log_unarmed(name, &db);
        // Its bytes and rows are asked of each block as it lands, where
        // they are bounded: a tenant with neither has nothing asked.
        let held = QuotaHeld::new(self.quota_set(name)?.over(&self.quota));
        db.set_limit(quota::limit(&held));
        if self.checked.load(Ordering::SeqCst) {
            let _ = db.install_plugin(&crate::access::CheckPlugin);
        }
        // Every write the database lands asks the lease first, whichever
        // way it came in: HTTP, a maintenance, a follower.
        if let Some(lease) = &self.lease {
            let (lease, name) = (Arc::clone(lease), name.to_string());
            db.set_fence(Some(Arc::new(move || lease.allows(&name))));
        }
        let hub = Hub::new();
        db.set_watcher(Arc::clone(&hub) as Arc<dyn Watcher>);
        db.set_change_capacity(self.change_capacity);
        {
            let calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
            db.set_call_max_rows(calls.0);
            // A file this open made holds no statement, and a router's
            // create sends its schema next: said then, after it landed
            // (`admin`'s schema), what is still missing. Said here too,
            // every line naming a statement was logged at every create, a
            // tenant a match on a node making them a second.
            match calls.1.as_deref() {
                Some(access) if made => access.unknown(name),
                access => crate::calls::log_unheld(access, &db, Some(name)),
            }
            crate::calls::log_miskinded(&db, Some(name));
        }
        // The node's scheduler runs its schedules: it takes a definition,
        // entering the hint first, and is told of its slots. A node running
        // none -- `--http-read-only` -- says what each tenant holds unrun as
        // it opens, and as more reach it, never holding one without a word.
        match self.scheduler.get() {
            Some(node) => node.opened(name, &mut db),
            None => crate::schedule::unrun(
                &format!("tenant `{name}`"),
                "this node runs no scheduler",
                &mut db,
            ),
        }
        // Before anything can write it -- its follower starts below: the
        // node's streams that stand where the file does send from its
        // feed, and its writes wait for them.
        if let (Some(streams), Some(feed)) = (&self.streams, &feed) {
            streams.attach(name, feed, db.change_seq(), db.history());
        }
        // And before a sweep, a scheduled run or a request may: a freeze its
        // move has not ended stands, whichever process of the node made it.
        let fence = Arc::new(Fence::default());
        let (seq, follows) = (db.change_seq(), db.history().following);
        if let Some(by) = self.freezes.standing(name, taken, seq, follows) {
            fence.freeze(by);
            fence.still.store(by, Ordering::SeqCst);
        }
        let db = Arc::new(RwLock::new(db));
        crate::link::beside(&format!("tenant `{name}`"), &db);
        // Kept by the process's compacter and graph keeper, but in a test's
        // registry kept apart, whose rebuilds and compacts the test runs
        // itself (`tests::keep_apart`).
        #[cfg(test)]
        let kept = !tests::kept_apart(&self.dir);
        #[cfg(not(test))]
        let kept = true;
        if kept {
            let bytes = Arc::clone(&held);
            crate::link::keep_held(
                &format!("tenant `{name}`"),
                &db,
                Some(Arc::new(move || bytes.get(Kind::Bytes))),
            );
        }
        // Swept through its fence, as a request writes: no sweep lands on
        // a move's source after its export.
        crate::sweep::watch_tenant(&format!("tenant `{name}`"), &db, &fence);
        if let Some(w) = &self.warm {
            crate::warm::start(&format!("tenant `{name}`"), &db, w);
        }
        // The follower applies the primary node's writes for this tenant, and
        // holds the database -- not the tenant -- while it runs; `close`
        // therefore keeps a tenant with a running follower open.
        // A primary's file holds its own history; a follower's a prefix of
        // its primary's once that primary has said hello since this open.
        let ready = Arc::new(AtomicBool::new(!following));
        let mut follower = None;
        if let (Some(r), Some(url), true) = (&self.repl, &upstream, following) {
            let started = Follower::new(
                &format!("{}/t/{name}", url.trim_end_matches('/')),
                r.token.clone(),
                Arc::clone(&db),
                feed.clone(),
                r.sync_on_write,
            )
            .map_err(|e| Refused(500, format!("tenant `{name}` cannot follow {url}: {e}")))
            .and_then(|f| {
                // Ready at the primary's hello, for as long as this open
                // lasts -- and no more where the primary is refused as
                // another tenant of the name, whose image it never takes.
                let seen = Arc::clone(&ready);
                let (me, who) = (self.me.get().cloned(), name.to_string());
                let dir = self.dir.clone();
                f.on_hello(Box::new(move |said| match said {
                    // Noted before it reads as ready, so a copy found ready
                    // has its word on disk: noted after, a restart in between
                    // forgot a hello its reads had been answered after.
                    Said::Taken => {
                        mark_heard(&dir, &who);
                        // Its image in place: the set the router sent it
                        // names the file the image made alone.
                        if let Some(tenants) = me.as_ref().and_then(|m| m.upgrade()) {
                            tenants.hooks.rebind(&who, opened);
                        }
                        seen.store(true, Ordering::SeqCst);
                    }
                    Said::Refused { expected } => {
                        seen.store(false, Ordering::SeqCst);
                        refused_copy(me.clone(), &who, opened, expected);
                    }
                }));
                let (lineage, reader) = self.followed(name);
                f.expect_lineage(lineage);
                f.read_replica(reader);
                f.start(format!("fennec-replica-{name}")).map_err(|e| {
                    Refused(
                        500,
                        format!("tenant `{name}` could not start following: {e}"),
                    )
                })?;
                Ok(f)
            });
            match started {
                Ok(f) => follower = Some(f),
                Err(e) => {
                    if let (Some(streams), Some(feed)) = (&self.streams, &feed) {
                        streams.detach(name, feed);
                    }
                    return Err(e);
                }
            }
        }
        let repl = self
            .repl
            .as_ref()
            .map(|r| Replication::new(Some(r.token.clone()), feed.clone(), follower));
        Ok(Arc::new(Tenant {
            name: name.to_string(),
            db,
            hub,
            repl,
            fence,
            last_used: AtomicU64::new(self.now()),
            lease: self.lease.clone(),
            quota: held,
            ready,
            opened,
            bound,
            syncing: AtomicBool::new(false),
            kept_to_exit: AtomicBool::new(false),
            steering: Mutex::new(()),
        }))
    }

    /// Has each tenant's hook secrets name its file as a compact of this
    /// process's left it -- beside the queries, or a `compact` -- and the
    /// file before no more, at the node's tick ([`crate::tenant_hooks`]).
    /// They name both from before the compact's rename, so a crash costs
    /// nothing; but the file before is gone, its inode free for a file put
    /// at the place by hand, and a tenant busy enough to stay open runs for
    /// hours to the close that names it no more too. A tick costs a look at
    /// the sets the node holds, and a `stat` for each still naming both.
    pub fn rebind_hooks(&self) {
        self.hooks.rebind_swapped();
    }

    /// Runs `f` on tenant `name`'s hook secrets under its slot, where its
    /// file is, with the open holding it (0, none): the answer of an admin
    /// route of its hooks. A set is bound to the file it is written for,
    /// and a delete, a create, an install or a follow puts it away under
    /// the same slot, so none is written beside a file on its way out; one
    /// naming another file than the one there -- a restore over the closed
    /// tenant -- is put away before `f` changes, exports or lists it. A
    /// change (`changes`) is refused while the tenant is frozen, as every
    /// write is: a move takes the set off its source between the freeze
    /// and the flip, and one landing there after it would be lost.
    ///
    /// Through a `dyn` closure, so the slot's code is one copy for the five
    /// routes: generic, each made its own, 4 to 6 KB apiece.
    pub(crate) fn with_hooks(
        &self,
        name: &str,
        changes: bool,
        f: &mut dyn FnMut(
            &crate::tenant_hooks::Store,
            &instance::Bound,
        ) -> std::result::Result<String, Refused>,
    ) -> std::result::Result<String, Refused> {
        check_name(name)?;
        if changes {
            self.open_kept_frozen(name)?;
        }
        self.with_slot(name, |held| {
            if !self.path(name).exists() {
                return Err(Refused(404, format!("no tenant `{name}` on this node")));
            }
            // Held through `f`, as through every write of `.instance`: a
            // swap is told of before a change, which then names its image
            // too, or once it is written ([`crate::tenant_hooks`]).
            let open = match &*held {
                Held::Open(t) if changes && t.is_frozen() => return Err(frozen(name)),
                Held::Open(t) => Some(t.bound()),
                Held::Closed => None,
            };
            let closed = instance::Bound::taken(None, 0);
            let open = open.as_deref().unwrap_or(&closed);
            self.hooks.settle(name, open.open);
            f(&self.hooks, open)
        })
    }

    /// Sets what a tenant's quota is over the node's, kept beside its file
    /// -- written beside and renamed, whole or not at all -- and held to at
    /// once where the tenant is open: its next request, and its next block
    /// as it lands. An empty set leaves the tenant at the node's quota.
    /// What it is held to now.
    ///
    /// Refused while the tenant is frozen, as every write is: a move takes
    /// the quota to its target before the freeze is let go, and one set on
    /// its source meanwhile would be lost with the source.
    pub fn set_quota(&self, name: &str, set: Set) -> std::result::Result<Quota, Refused> {
        check_name(name)?;
        let quota = set.over(&self.quota);
        self.open_kept_frozen(name)?;
        self.with_slot(name, |held| {
            if !self.path(name).exists() {
                return Err(Refused(404, format!("no tenant `{name}` on this node")));
            }
            if matches!(&*held, Held::Open(t) if t.is_frozen()) {
                return Err(frozen(name));
            }
            let path = self.quota_path(name);
            let written = match set.is_empty() {
                true => match std::fs::remove_file(&path) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                    _ => Ok(()),
                },
                false => {
                    let tmp = self.dir.join(format!("{name}.quota.writing"));
                    fennec_core::fs::create_like(&tmp, &path)
                        .and_then(|mut f| {
                            use std::io::Write;
                            f.write_all(set.json().as_bytes())?;
                            f.sync_all()
                        })
                        .and_then(|_| std::fs::rename(&tmp, &path))
                }
            };
            written.map_err(|e| {
                Refused(500, format!("could not write tenant `{name}`'s quota: {e}"))
            })?;
            if let Held::Open(t) = &*held {
                t.quota.set(quota);
                crate::held::write(&t.db).set_limit(quota::limit(&t.quota));
            }
            Ok(quota)
        })
    }

    /// A tenant's quota and what it uses of it, as JSON: what is set for
    /// it, what it is held to, and its file's bytes, rows, streams and
    /// requests in flight now. A tenant that is not open is not opened for
    /// it: its file's size is the disk's, and its rows unknown (`null`).
    pub fn quota_report(&self, name: &str) -> std::result::Result<String, Refused> {
        check_name(name)?;
        if !self.path(name).exists() {
            return Err(Refused(404, format!("no tenant `{name}` on this node")));
        }
        let set = self.quota_set(name)?;
        let open = self.open_tenants().into_iter().find(|t| t.name == name);
        let (quota, usage) = match &open {
            Some(t) => {
                let (bytes, rows) = {
                    let g = t.read();
                    (g.garbage().file, Some(g.documents()))
                };
                let (_, requests, _) = t.quota.holding();
                let streams = t.streams();
                let held = t.hub.waits().stats().held as u64;
                (
                    t.quota.quota(),
                    usage_json(bytes, rows, Some(streams), requests, Some(held)),
                )
            }
            None => {
                let bytes = std::fs::metadata(self.path(name)).map_or(0, |m| m.len());
                (
                    set.over(&self.quota),
                    usage_json(bytes, None, None, 0, None),
                )
            }
        };
        let mut out = String::from("{\"tenant\":");
        fennec_core::json::escape_into(&mut out, name);
        out.push_str(&format!(
            ",\"open\":{},\"set\":{},\"quota\":{},\"usage\":{usage}}}",
            open.is_some(),
            set.json(),
            quota.json()
        ));
        Ok(out)
    }

    /// Every tenant's [`Self::quota_report`], a JSON array: what a router
    /// joins into its list of tenants for the studio. No tenant is opened.
    pub fn quota_reports(&self) -> String {
        let reports: Vec<String> = self
            .names()
            .iter()
            .filter_map(|n| self.quota_report(n).ok())
            .collect();
        format!("[{}]", reports.join(","))
    }

    /// Closes the slot's tenant if nothing but the slot holds it or its
    /// database and it is not frozen: checkpoint when there is a graph to
    /// keep, then the last `Arc` goes and `Drop` does the final sync -- all
    /// under the slot lock. The checkpoint appends the graphs that changed
    /// (`Database::keep_graphs`) rather than rewrite the file, whose image
    /// took the records out of it: a copy or an archive behind the close was
    /// sent the tenant's whole image at its next open.
    fn close(&self, held: &mut Held) -> bool {
        self.close_with(held, self.checkpoint)
    }

    /// [`Self::close`], with a checkpoint where `checkpoint` and the tenant
    /// has a graph to keep.
    fn close_with(&self, held: &mut Held, checkpoint: bool) -> bool {
        let Held::Open(t) = &*held else {
            return false;
        };
        if Arc::strong_count(t) > 1 || t.is_frozen() || t.db_in_use() {
            return false;
        }
        // A test's hold between the look and the let-go, where the
        // compacter may pick the database up.
        #[cfg(test)]
        syncs::held::pass(&format!("{}#looked", t.name));
        // Its follower holds the database rather than the tenant: closed, the
        // tenant would leave it writing the file, and the next open -- a
        // failover's promote -- put a second database over it. A replica
        // node keeps every tenant it follows open.
        if t.repl
            .as_ref()
            .and_then(|r| r.follower())
            .is_some_and(|f| f.running())
        {
            return false;
        }
        // Let go before its lock is asked for, as a release lets go first,
        // and looked at again before the tenant goes: the compacter picks
        // the database up whenever it looks (`held::beside`), and one that
        // did after the look above ran its compact or its rebuild on, never
        // told, through the close's syncs and past it, holding the file's
        // lock -- the next request's open waited `RELEASE_WAIT` for it and
        // answered 500. Told, it gives up at its next step. Taken back
        // wherever the tenant stays open.
        crate::held::let_go(&t.db);
        let kept_open = || {
            crate::held::taken_back(&t.db);
            false
        };
        // And a copy a failover may promote stays open with no follower
        // running for it -- its database failed, or nothing follows for it:
        // closed, nothing opened it again but a request or that failover,
        // and a scrape, which reads the open tenants alone, counted it no
        // more (`fennec_copies_disconnected`), the alert resolving while it
        // followed nothing. A follow, a release or a delete closes it. A
        // restart opens only the copies a `.follows` names, or every tenant
        // on a standby (`resume_following`): one nothing follows for is
        // counted once something opens it -- a request, the failover --
        // since only an open reads whether a file follows, and opening
        // every tenant at a start to look was not worth it.
        let following = t.read().history().following;
        if self.promotable(t, following) {
            return kept_open();
        }
        // The node's stream holds a tenant open until it has sent what the
        // disk holds: the feed goes with the tenant, and writes it had not
        // sent would have come again as an image, a gap in the archive.
        // Writes not on the disk yet would reach it at the close's last
        // sync, after the stream let go of the feed: synced first, they are
        // waited for like the rest.
        let feed = t.repl.as_ref().and_then(|r| r.feed());
        if let Some(feed) = feed {
            let pending = {
                let g = t.read();
                g.is_dirty() && g.failure().is_none()
            };
            if pending {
                sync_now(t);
            }
            if feed.unsent() {
                return kept_open();
            }
        }
        if checkpoint {
            let mut g = t.write();
            if g.stats().iter().any(|s| !s.vector_indexes.is_empty()) {
                if let Err(e) = g.keep_graphs() {
                    crate::log!("could not write the checkpoint ({}): {e}", t.name);
                }
            }
        }
        // The marks of its runs that wrote nothing, and where its file
        // stands, for the scheduler to keep by name: lost with the database,
        // each closed tenant's empty runs were made again at every open.
        // Synced here rather than by its drop, which only logs a failure: a
        // tenant whose last schedule's drop did not reach the disk leaves
        // the hint no sooner.
        let closing = self.scheduler.get().map(|node| {
            let mut g = t.write();
            let synced = match g.is_dirty() {
                false => true,
                true => g
                    .sync()
                    .map_err(|e| crate::log!("sync error ({}): {e}", t.name))
                    .is_ok(),
            };
            (node, crate::schedule::closing(&g, synced))
        });
        // Whatever picked the database up since the look -- a compact told
        // to stop that has not let it go yet, a sweep, a graph's save --
        // keeps the tenant open, its feed attached, until the next close:
        // closed past it, that holder was the database's last, and its
        // file's lock went only with it.
        if t.db_in_use() {
            return kept_open();
        }
        if let (Some(streams), Some(feed)) = (&self.streams, feed) {
            let g = t.read();
            let place = (g.change_seq(), g.history().clone());
            drop(g);
            self.closed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(t.name.clone(), place);
            streams.detach(&t.name, feed);
        }
        let (name, bound, opened) = (t.name.clone(), t.bound().file, t.opened);
        *held = Held::Closed;
        // Held from its open: a compact's or a checkpoint's rename is this
        // process's own, and the file keeps its identity across it.
        instance::closing(&self.dir, &name, bound, &self.path(&name));
        self.hooks.rebind(&name, opened);
        // Told once the last `Arc` went and its file was synced: one closing
        // holding no schedule leaves the hint only with its drop durable.
        if let Some((node, closing)) = closing {
            node.closed(&name, closing);
        }
        true
    }

    /// Closes idle tenants, least recently used first, until the open ones
    /// fit under the ceiling or nothing more can be closed. Over the ceiling
    /// with everything busy, the open goes ahead anyway: refusing a read
    /// because other tenants are busy would turn a memory warning into an
    /// outage. A tenant in the middle of a write is counted as zero rather
    /// than waited for -- the ceiling is an early warning, not a guarantee.
    /// A scheduled run's open (`run`) closes only tenants no client has
    /// used since they opened: a hot tenant is never evicted for one.
    fn make_room(&self, just_opened: &str, run: bool) {
        if self.max_memory == 0 {
            return;
        }
        let mut used = 0usize;
        let mut idle: Vec<(u64, String)> = Vec::new();
        for slot in self.all_slots() {
            let Ok(held) = slot.held.try_lock() else {
                continue;
            };
            let Held::Open(t) = &*held else { continue };
            used += t.db.try_read().map(|g| g.memory_bytes()).unwrap_or(0);
            let last = t.last_used.load(Ordering::Relaxed);
            if t.name != just_opened
                && Arc::strong_count(t) == 1
                && !t.is_frozen()
                && (!run || last == UNUSED)
            {
                idle.push((last, t.name.clone()));
            }
        }
        idle.sort();
        for (_, name) in idle {
            if used < self.max_memory {
                break;
            }
            used = used.saturating_sub(self.with_slot(&name, |held| {
                let freed = match &*held {
                    Held::Open(t) => t.db.try_read().map(|g| g.memory_bytes()).unwrap_or(0),
                    Held::Closed => 0,
                };
                if self.close(held) {
                    freed
                } else {
                    0
                }
            }));
        }
    }

    /// The open tenants, cloned out of their slots. A slot busy as it looks
    /// is skipped: opening or closing, it is not open yet or not any more,
    /// and a request on its way to its tenant holds it for a moment, which
    /// these looks pass over and a sync may not -- the tick and the pass in
    /// turn look again ([`Self::sync_each`], [`Self::sync_dirty`]), and take
    /// the tenant a release lends while it waits under its slot
    /// ([`Self::lend`]).
    fn open_tenants(&self) -> Vec<Arc<Tenant>> {
        self.all_slots()
            .iter()
            .filter_map(|s| match s.look() {
                Look::Open(t) => Some(t),
                Look::Closed | Look::Busy => None,
            })
            .collect()
    }

    /// Sets every open tenant's clock to `at` (`Database::set_clock`), the
    /// system's where `None`: a test build's ([`crate::test_clock`]). A
    /// tenant opened after it runs on the system's clock until the next.
    /// Whether it reached every slot: one busy as it looked -- opening,
    /// closing, installing -- is passed over, as [`Self::open_tenants`]
    /// passes it, and its tenant keeps the clock it had, so the caller sets
    /// the system's again until none was.
    #[cfg(feature = "test-clock")]
    pub(crate) fn set_clocks(&self, at: Option<i64>) -> bool {
        let mut open = Vec::new();
        let mut every = true;
        for s in self.all_slots() {
            let held = match s.held.try_lock() {
                Ok(h) => h,
                // Taken as it stands, as every lock a panic poisoned is
                // here: passed over, the slot would be busy for good.
                Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    every = false;
                    continue;
                }
            };
            if let Held::Open(t) = &*held {
                open.push(Arc::clone(t));
            }
        }
        // Each database's lock taken with no slot's held, as the syncer
        // takes them.
        for t in open {
            crate::held::write(&t.db).set_clock(at);
        }
        every
    }

    /// Pushes every dirty open tenant to disk, one after another, before it
    /// returns: Windows' shutdown, synced before each of its waits, and a
    /// caller that must know the writes are down. It does as the single
    /// database's syncer does: the flush under the tenant's write lock, the
    /// fsync once it is let go. Held through the fsync, the lock kept every
    /// read and write of the tenant waiting out the disk once a pass: up to
    /// 27 ms at a time on macOS, against 1.8 this way, with a write every
    /// millisecond beside four readers. `--sync <ms>` syncs each tenant on
    /// a thread of its own instead (`sync_each`): one after another,
    /// a tenant's sync waited for every one before it.
    ///
    /// A slot busy as it looks is looked at again, as a tick's is, at waits
    /// doubling from 1 ms, 127 ms of them in all (`syncs::IN_TURN`) however
    /// long the syncs between take, and a tenant a release lends while it
    /// waits under its slot is synced (`lend`): passed over -- a request on
    /// its way in holding the slot a moment, a delete waiting out a request
    /// under it -- its acknowledged writes waited for the final sync, which
    /// a process the system ends first never makes.
    pub fn sync_dirty(&self) {
        let mut busy = self.sync_in_turn(self.all_slots().iter().map(Arc::downgrade).collect());
        #[cfg(test)]
        syncs::held::pass(&self.dir.to_string_lossy());
        let mut again = syncs::AGAIN;
        let mut waited = Duration::ZERO;
        while !busy.is_empty() && waited + again <= syncs::IN_TURN {
            std::thread::sleep(again);
            waited += again;
            again *= 2;
            busy = self.sync_in_turn(busy);
        }
    }

    /// Closes the tenants untouched for `idle` that nothing holds. A frozen
    /// tenant stays: a freeze naming no move lives on the open instance
    /// alone, and one naming its move is listed frozen (`GET /_admin/open`)
    /// for as long as it stands.
    pub fn close_idle(&self, idle: Duration) -> usize {
        let cutoff = self.now().saturating_sub(idle.as_millis() as u64);
        let names: Vec<String> = self
            .open_tenants()
            .iter()
            .filter(|t| t.last_used.load(Ordering::Relaxed) <= cutoff)
            .map(|t| t.name.clone())
            .collect();
        names
            .iter()
            .filter(|name| {
                self.with_slot(name, |held| match held {
                    Held::Open(t) if t.last_used.load(Ordering::Relaxed) <= cutoff => {
                        self.close(held)
                    }
                    _ => false,
                })
            })
            .count()
    }

    /// Stops writes to a tenant and waits for the ones in flight: once it
    /// returns, the database will not change until `thaw`.
    pub fn freeze(&self, name: &str) -> std::result::Result<(), Refused> {
        self.freeze_as(name, None).map(|_| ())
    }

    /// [`Self::freeze`], answering the file's identity: what a router
    /// moving the tenant notes its source by where the source will not go
    /// once the move is done. One is minted where the file has none -- made
    /// before identities -- as nothing but this answer names it: a move
    /// thawed leaves it known to no router.
    ///
    /// The freeze is its move's, `of`, the identity its router proposes for
    /// the move's image: refused once a thaw named that move
    /// ([`Self::thaw_as`]). A request a node cut off never answered is sent
    /// again by its connection for minutes, the router's end closed or not:
    /// landing after the thaw that undid its move, it froze the tenant with
    /// no move under way and no router to say so.
    ///
    /// One naming its move is on disk before it is answered ([`frozen`]),
    /// and stands whatever becomes of this process until that move ends; one
    /// naming none is this process's.
    pub fn freeze_as(
        &self,
        name: &str,
        of: Option<u64>,
    ) -> std::result::Result<Option<u64>, Refused> {
        self.frozen_as(name, of, false)
    }

    /// [`Self::freeze_as`], but a freeze of another's standing is left as it
    /// is: a router's for the source of a move it may not end by itself,
    /// which one of its looks found taking writes (`fennec-shard`'s
    /// `hold_source`). Taken over by that move's name, a hand's freeze, or
    /// one of a move another router makes, ended with that move's thaw.
    pub fn hold_as(
        &self,
        name: &str,
        of: Option<u64>,
    ) -> std::result::Result<Option<u64>, Refused> {
        self.frozen_as(name, of, true)
    }

    fn frozen_as(
        &self,
        name: &str,
        of: Option<u64>,
        hold: bool,
    ) -> std::result::Result<Option<u64>, Refused> {
        let ended = || {
            let why =
                format!("tenant `{name}` is not frozen: its move was undone before this came");
            Err(Refused(409, why))
        };
        let t = self.get(name)?;
        let (anothers, still) = {
            // One step with a thaw's, whose look at whose freeze stands and
            // its end no other's lands between.
            let _turn = t.fence.noting();
            if of.is_some_and(|id| self.undone().contains(&id)) {
                return ended();
            }
            let still = t.fence.is_still(of);
            let anothers = t.is_frozen() && t.fence.frozen_by() != of;
            if !(hold && anothers) {
                t.fence.freeze(of.unwrap_or(0));
            }
            (anothers, still)
        };
        if hold && anothers {
            return Ok(self.identity(name, true));
        }
        // The turn let go through this, which waits for a request as long as
        // one takes: a thaw meanwhile ends the freeze rather than wait. Once
        // a freeze ([`Fence::still`]).
        if !still {
            drop(t.fence.gate.write().unwrap_or_else(|e| e.into_inner()));
        }
        let id = self.identity(name, true);
        let Some(by) = of else {
            return Ok(id);
        };
        // Its move's still, or its router gave it up and thawed the tenant
        // while a write was waited for: a note then is nobody's to end. A
        // freeze of another move since is that one's to keep.
        let _turn = t.fence.noting();
        match t.fence.frozen_by() {
            None => return ended(),
            Some(now) if now != by => return Ok(id),
            Some(_) => t.fence.still.store(by, Ordering::SeqCst),
        }
        if let Err(e) = self.keep_freeze(&t, by, id) {
            // Answered all the same: a node whose disk is full is one its
            // tenants are moved off, and refused, none would be. Its move's
            // router undoes or finishes it as ever, but for a restart.
            crate::log!(
                "tenant `{name}` is frozen in this process's memory alone, its freeze not kept: \
                 its node started again before its move ends would have it take writes: {e}"
            );
        }
        Ok(id)
    }

    /// Keeps the freeze of `t`'s file, whose identity is `id`, by the move
    /// `by` ([`frozen::Freezes::keep`]).
    fn keep_freeze(&self, t: &Tenant, by: u64, id: Option<u64>) -> std::io::Result<()> {
        let Some(of) = id else {
            return Err(std::io::Error::other(
                "the file carries no identity to keep it by",
            ));
        };
        let file = instance::binding(&self.path(&t.name))?;
        let seq = t.read().change_seq();
        self.freezes
            .keep(&t.name, frozen::Note { by, of, file, seq })
    }

    /// The moves ended here ([`Self::undone`]'s field).
    fn undone(&self) -> MutexGuard<'_, VecDeque<u64>> {
        self.undone.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Notes the move `id` ended here, 0 for none, once: a freeze of it after
    /// is refused.
    fn move_ended(&self, id: u64) {
        let mut undone = self.undone();
        if id == 0 || undone.contains(&id) {
            return;
        }
        if undone.len() >= UNDONE_KEPT {
            undone.pop_front();
        }
        undone.push_back(id);
    }

    /// Has the tenant take writes again, whoever froze it.
    pub fn thaw(&self, name: &str) -> std::result::Result<(), Refused> {
        self.thaw_as(name, None).map(|_| ())
    }

    /// [`Self::thaw`], ending the freeze of the move `of` alone where it
    /// names one, and any of it that comes after ([`Self::freeze_as`]):
    /// whether another's stands. One a router sent for a move it undid may
    /// land as late as a freeze, in the middle of the tenant's next move,
    /// whose source then took writes its image held none of, lost at the
    /// flip.
    ///
    /// The note of a freeze kept ([`frozen`]) is gone, on disk, before the
    /// tenant takes a write, and one that would not go refuses the thaw
    /// (500), the tenant frozen still, its router to ask again: thawed over
    /// it, a restart would have frozen the tenant for a move long ended. So
    /// is this move's where another's freeze stands over it, one naming none
    /// among them: that one is left, and ends with this process.
    pub fn thaw_as(&self, name: &str, of: Option<u64>) -> std::result::Result<bool, Refused> {
        let t = self.get(name)?;
        {
            let _turn = t.fence.noting();
            let (by, kept) = (t.fence.frozen_by(), self.freezes.by(name));
            let anothers = of.is_some() && by.is_some() && by != of;
            if let Some(id) = of {
                self.move_ended(id);
            }
            if !anothers || kept == of {
                self.freezes.end(name).map_err(|e| {
                    let why = format!("{name}.frozen was not removed: {e}");
                    Refused(500, format!("tenant `{name}` is frozen still: {why}"))
                })?;
            }
            if anothers {
                return Ok(true);
            }
            t.fence.thaw();
            // A thaw naming no move ends the ones it met as one naming each
            // does: a router freezing the source again for a move it holds
            // for an operator (`fennec-shard`'s `undo_moves`) is told so, and
            // undoes nothing the operator did.
            if of.is_none() {
                for id in [by, kept].into_iter().flatten() {
                    self.move_ended(id);
                }
            }
        }
        // A move undone leaves the source to run the slot it passed over
        // while frozen: looked at now, not a minute on -- and named in the
        // hint again where a delete refused had it leave.
        if let Some(node) = self.scheduler.get() {
            let held = usize::from(t.read().holds_schedules());
            node.woken(name, held);
        }
        Ok(false)
    }

    /// One sweep of `name`'s rows past their time, now: the sweeper's a
    /// minute on, through the tenant's fence, a frozen tenant passed over
    /// ([`crate::sweep`]) -- what a test runs in place of that minute. How
    /// many rows it deleted.
    pub fn sweep_expired(&self, name: &str) -> std::result::Result<usize, Refused> {
        let t = self.get(name)?;
        let what = format!("tenant `{name}`");
        Ok(crate::sweep::pass_held(
            &what,
            &t.db,
            Duration::ZERO,
            Some(&t.fence),
        ))
    }

    /// The tenant's whole image, graph included -- what a checkpoint would
    /// write, so the receiving node opens it without rebuilding anything --
    /// in memory: what a test reads. A move's is written out as it is read
    /// ([`Self::export_pinned`]).
    pub fn export(&self, name: &str) -> std::result::Result<Vec<u8>, Refused> {
        self.export_pinned(name).map(|image| image.to_vec())
    }

    /// [`Self::export`] pinned under the tenant's read lock, for
    /// `admin::export` to write out with none held ([`PinnedImage`]): taken
    /// whole, a move's image was a second copy of the tenant in the node's
    /// memory.
    pub fn export_pinned(&self, name: &str) -> std::result::Result<PinnedImage, Refused> {
        let t = self.get(name)?;
        let image = crate::held::read(&t.db).pin_image(false);
        image.map_err(|e| Refused(500, e.to_string()))
    }

    /// Installs an image as a new tenant: written beside its file and
    /// checked there ([`Self::import_from`]), so a truncated or corrupt
    /// transfer is refused before it reaches the directory; the file then
    /// appears by rename, never half-written.
    pub fn import(&self, name: &str, image: &[u8]) -> std::result::Result<(), Refused> {
        self.import_as(name, image, None).map(|_| ())
    }

    /// [`Self::import`], the file given its identity -- `proposed`, or one
    /// minted -- which it answers with: a move's target, the tenant there
    /// a file the router may have to take back if the move is undone.
    pub fn import_as(
        &self,
        name: &str,
        image: &[u8],
        proposed: Option<u64>,
    ) -> std::result::Result<Option<u64>, Refused> {
        self.import_from(name, &mut &image[..], image.len() as u64, proposed)
    }

    /// [`Self::import_as`] of an image of `len` bytes read off `body` as it
    /// comes -- a move's, off the router's connection (`admin::import`):
    /// written into a file beside the tenant's (`<file>.importing`, made as
    /// `fs::SideFile` makes one, under the tenant's lock and this install's
    /// claim of the name) as its bytes arrive, every record held to
    /// its sum as it streams (`replication::take_image`), synced, and
    /// opened from there as the node opens its tenants -- mapped, or read
    /// into memory under `--no-mmap` -- to check it: a record cut short or one
    /// that does not read refused, the file gone -- before it is renamed
    /// into place under the tenant's slot. Read whole as the
    /// request's body and replayed in memory, an image was the tenant twice
    /// in the node's memory, and one larger than it never moved.
    pub fn import_from(
        &self,
        name: &str,
        body: &mut dyn std::io::Read,
        len: u64,
        proposed: Option<u64>,
    ) -> std::result::Result<Option<u64>, Refused> {
        check_name(name)?;
        let unwritten = |e: &dyn std::fmt::Display| {
            Refused(500, format!("could not write tenant `{name}`: {e}"))
        };
        let path = self.path(name);
        let there = || Refused(409, format!("tenant `{name}` already exists"));
        if path.exists() {
            return Err(there());
        }
        // The file beside the tenant's is this install's own: the name
        // claimed in this process, then `<file>.lock` held -- across the
        // image's take, its check and the rename -- before it is made, and
        // it goes before either is let go (dropped in turn). Made before
        // the slot was taken, as up to the image's review, two installs of
        // one name each made `.importing` anew, removing the other's, and
        // each removed it by its name as it went; on Windows, where no
        // rename is held to its writer's handle, one could rename the
        // other's half-written image into the tenant's place. The lock
        // also keeps another process's install of the name -- whose file
        // it is -- from this one's, and from a node's sweep as it starts
        // ([`sweep_left`]).
        let _claim = self.claim(name, "installed")?;
        let _held = hold_tenant(name, &path)?;
        if path.exists() {
            return Err(there());
        }
        // A name a power cut left half swapped is met as a create meets it
        // ([`Tenants::half_swapped`]), under the lock held: the swap's
        // image finished as the tenant there (409), or what an open
        // refuses kept, the install refused in its words (500). Installed
        // over by the name alone, the tenant's next open removed what a
        // refusal had kept for a person -- an image among it.
        if half_swapped_held(name, &path, "install")?.is_some() {
            return Err(finished_there(name));
        }
        // Through a link, the file it leads to, as the open writes it, and
        // the image written beside that one: renamed over, the link would
        // be a file of its own.
        let target = fennec_core::fs::resolved(&path);
        let tmp = fennec_core::fs::beside(&target, "importing");
        let mut side = fennec_core::fs::SideFile::create(&tmp).map_err(|e| unwritten(&e))?;
        let mut out = Noted {
            side: &mut side,
            failed: false,
        };
        if let Err(e) = crate::replication::take_image(body, len, &mut out) {
            return Err(match e.kind() {
                _ if out.failed => unwritten(&e),
                std::io::ErrorKind::UnexpectedEof => Refused(400, "the image is cut short".into()),
                _ => Refused(400, format!("the image does not load: {e}")),
            });
        }
        side.sync()
            .map_err(|e| unwritten(&e))
            .and_then(|_| step("image synced").map_err(|e| unwritten(&e)))?;
        let check = Database::from_side(&mut side, self.mapped).map_err(|e| match e {
            fennec_core::error::Error::Io(_) => unwritten(&e),
            _ => Refused(400, format!("the image does not load: {e}")),
        })?;
        // An image holding a schedule -- an install, a move's target -- enters
        // the tenant in the scheduler's hint, synced, before its file is in
        // place, so a start finds it whatever opens it first; its first look
        // is queued once the file is in place, never before, where a look
        // finding no file forgot the tenant for good. A node running no
        // scheduler (`--http-read-only`) takes no definition, and no image
        // holding one: a schedule no one runs. Not a 409, which a move reads
        // as a file left at the target.
        let mut scheduled = None;
        if let Some(s) = check.statements().iter().find(|s| s.schedule.is_some()) {
            let Some(node) = self.scheduler.get() else {
                return Err(Refused(
                    400,
                    format!(
                        "the image holds the scheduled statement `{}`, and this node runs no \
                         scheduler: install it on a node that runs one",
                        s.name
                    ),
                ));
            };
            node.note(name, false).map_err(|e| {
                Refused(
                    500,
                    format!(
                        "could not note tenant `{name}` in the node's schedule hint, and \
                         installs no schedule a start would not find: {e}"
                    ),
                )
            })?;
            scheduled = Some(node);
        }
        drop(check);

        let id = self.with_slot(name, |held| {
            if matches!(held, Held::Open(_)) || path.exists() {
                return Err(there());
            }
            // Its lock, held since before the image was taken, across the
            // rename: a file put in place under a shell or an app that has
            // the name open would be written by both.
            // A tenant installed here is its primary: a record left by a
            // replica of the same name deleted before would have it follow.
            let _ = std::fs::remove_file(self.follows_path(name));
            // A log a tenant of this name left (`fennec_core::fs`) is not
            // this image's: gone, durably, before the rename.
            // Nor is an identity one left, a binary from before this one
            // deleting it ([`instance`]): it names another file, and is
            // unlinked before the rename where a file system that keeps no
            // birth time could give this one its inode. The rename goes by
            // the name, held to the handle that wrote it first: another
            // file put there since is renamed into no tenant's place.
            let written = fennec_core::fs::forget_sync_log(&target)
                .and_then(|_| step("log forgotten"))
                .and_then(|_| instance::put_away(&self.dir, name))
                .and_then(|_| self.hooks.put_away(name))
                .and_then(|_| self.freezes.end(name))
                .and_then(|_| {
                    #[cfg(any(unix, windows))]
                    fennec_core::fs::still_named(side.file(), &tmp)?;
                    std::fs::rename(&tmp, &target)
                })
                .map(|_| side.adopted())
                .and_then(|_| step("renamed"));
            if let Err(e) = written {
                return Err(unwritten(&e));
            }
            // The rename durable before the answer says the tenant is here,
            // as every rename into a database's place is (`fs::sync_dir`):
            // until the directory is synced a power loss can take the name
            // back, and a move's flip had pointed the router at a node
            // without the file. Not durable, the file goes, the install
            // undone: kept, it was a file at the place no router had placed
            // and none could take back, which every install after it met
            // as there (409).
            if let Err(e) = dir_synced(&target).and_then(|_| step("directory synced")) {
                if std::fs::remove_file(&target).is_ok() {
                    let _ = step("taken back");
                }
                return Err(Refused(
                    500,
                    format!("could not make tenant `{name}`'s file durable in its directory: {e}"),
                ));
            }
            self.forget_place(name);
            // In place: its first look queued, the thread woken -- under the
            // slot, which a look's open waits on.
            if let Some(node) = scheduled {
                node.installed(name);
            }
            Ok((!self.standby())
                .then(|| self.stamp(name, proposed, held))
                .flatten())
        });
        // Not installed: the tenant noted for it looked at once, and
        // forgotten where there is no file.
        if let (Err(_), Some(node)) = (&id, scheduled) {
            node.woken(name, 0);
        }
        let id = id?;
        self.touch(name);
        Ok(id)
    }

    /// Claims `name` for an install ([`Self::import_from`]) or a create
    /// ([`Self::create_as`]), `by` saying which, until the claim drops:
    /// refused (503) where another request holds it.
    fn claim(&self, name: &str, by: &'static str) -> std::result::Result<Claim<'_>, Refused> {
        let mut claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, held)) = claims.iter().find(|(n, _)| n == name) {
            return Err(claimed(name, held));
        }
        claims.push((name.to_string(), by));
        Ok(Claim(self, name.to_string()))
    }

    /// 503 where an install or a create holds `name` ([`Self::claim`]):
    /// a reclaim judging the place meanwhile found no file and answered it
    /// gone, and the router forgot its note of the file the install then
    /// put there.
    fn refuse_if_claimed(&self, name: &str) -> std::result::Result<(), Refused> {
        let claims = self.claims.lock().unwrap_or_else(|e| e.into_inner());
        match claims.iter().find(|(n, _)| n == name) {
            Some((_, by)) => Err(claimed(name, by)),
            None => Ok(()),
        }
    }

    /// Where a tenant whose file goes or is replaced stood is no more.
    fn forget_place(&self, name: &str) {
        self.closed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(name);
    }

    /// Closes the tenant and removes its file. The streams on it are told to
    /// end; a request still running is waited for up to [`RELEASE_WAIT`].
    /// Requests for this tenant wait meanwhile; other tenants do not notice.
    pub fn delete(&self, name: &str) -> std::result::Result<(), Refused> {
        check_name(name)?;
        self.with_slot(name, |held| self.delete_held(name, held))?;
        self.touch(name);
        Ok(())
    }

    /// Deletes the copy `name` that refused a primary of another lineage
    /// than `expected` -- and only where, under the slot's lock the delete
    /// takes, it is still that copy: open as `opened`, the open whose
    /// follower refused, still following, its follower still refusing,
    /// `.follows` still naming `expected`. Checked before the slot was
    /// taken, a promotion of the copy or a move installing the tenant
    /// there landing between the check and the delete had the primary
    /// deleted. Whether it was deleted.
    pub(crate) fn delete_refused(
        &self,
        name: &str,
        opened: u64,
        expected: u32,
    ) -> std::result::Result<bool, Refused> {
        let deleted = self.with_slot(name, |held| {
            let Held::Open(t) = &*held else {
                return Ok(false);
            };
            let refusing = t.opened == opened
                && t.repl
                    .as_ref()
                    .and_then(|r| r.follower())
                    .is_some_and(|f| f.refused())
                && self.followed(name).0 == Some(expected);
            if !refusing {
                return Ok(false);
            }
            // Let go before the database's lock is asked for, as a follow
            // lets go before it looks (`follow_as`): asked first, the read
            // waited behind a rebuild waiting to place a graph it built,
            // which then placed it, never told, into a copy going. Taken
            // back where the copy was promoted meanwhile.
            crate::held::let_go(&t.db);
            if !t.read().history().following {
                crate::held::taken_back(&t.db);
                return Ok(false);
            }
            self.delete_held(name, held).map(|_| true)
        })?;
        if deleted {
            self.touch(name);
        }
        Ok(deleted)
    }

    /// Takes back a file a router left here -- made and placed by nothing,
    /// or meant to go and kept -- only where it carries one of `named`, the
    /// identities the router learned as its calls made or changed it
    /// ([`crate::instance`]): unchanged since, it is the file the router
    /// left; another identity is a later file at the place -- the tenant
    /// moved back, made again, made to follow or promoted -- and none is a
    /// file this node cannot vouch for. Judged under the slot's lock, where
    /// every change of a file's identity is made: first as it stands, so a
    /// live tenant of another is answered without its streams ended, then
    /// again once the requests and streams holding an open file let go and
    /// it is closed, before it goes. Whether the file was there to take.
    pub fn reclaim(&self, name: &str, named: &[u64]) -> std::result::Result<bool, Kept> {
        check_name(name)?;
        let mut frozen = false;
        let out = self.with_slot(name, |held| {
            self.refuse_if_shutting_down()?;
            // An install of the name under way may put a file there yet --
            // the very one a router noted, its answer lost -- so nothing is
            // judged meanwhile: the router waits and asks again.
            self.refuse_if_claimed(name)?;
            let path = self.path(name);
            if matches!(held, Held::Closed) && !path.exists() {
                return Ok(false);
            }
            frozen = matches!(&*held, Held::Open(t) if t.is_frozen());
            let is_named = |id: Option<u64>| id.is_some_and(|id| named.contains(&id));
            let carried = self.carried(name, held);
            if !is_named(carried) {
                return Err(Kept::Other(carried));
            }
            if let Held::Open(t) = &*held {
                self.release(t, name)?;
                let bound = Arc::clone(&t.bound);
                *held = Held::Closed;
                // Once whatever ran beside the database let it go too: a
                // compact between its note of an image and its rename had
                // the note dropped here, and the file it then left, kept.
                let _gone = hold_tenant(name, &path)?;
                let bound = bound.lock().unwrap_or_else(|e| e.into_inner()).file;
                // Held from its open to here: what its own renames made of
                // the file is still the file it was.
                instance::closing(&self.dir, name, bound, &path);
                let carried = self.carried(name, held);
                if !is_named(carried) {
                    return Err(Kept::Other(carried));
                }
            }
            self.delete_held(name, held)
                .map(|_| true)
                .map_err(Kept::from)
        });
        // A frozen copy kept, refused or closed and then kept: as a delete's.
        if out.is_err() && frozen {
            self.left_frozen(name);
        }
        match &out {
            Ok(true) => {
                crate::log!("tenant `{name}`'s file, left by a router, taken back");
                self.touch(name);
            }
            Err(Kept::Other(had)) => crate::log!(
                "tenant `{name}`'s file kept: it carries {}, not what a router left",
                had.map_or("no identity".into(), instance::text)
            ),
            _ => {}
        }
        out
    }

    /// Ends what holds an open tenant besides its slot -- its
    /// subscriptions, the replicas it feeds and its follower -- and waits up
    /// to [`RELEASE_WAIT`] for a request still running, under the slot its
    /// caller holds (a delete, a follow, a router's take-back). A replica's
    /// stream holds the tenant as a subscription does, and is ended for the
    /// same reason. 409 when something does not let go, with everything
    /// started again: left ended, the tenant took writes its replicas were
    /// never sent. A rebuild of a worn graph beside the database, and a
    /// compact rebuilding its graphs, give up at their next step
    /// (`held::let_go`): let run, it held the database, and its file's lock,
    /// through a build of up to a minute, and the delete or the open after
    /// the release waited [`RELEASE_WAIT`] for the lock and answered 500.
    ///
    /// The tenant is lent to the syncs while it waits ([`Self::lend`]):
    /// every look found its slot busy, and the writes it acknowledged before
    /// reached the disk only once the wait ended -- five seconds and an
    /// interval on where it gave up, the tenant left open.
    fn release(&self, t: &Arc<Tenant>, name: &str) -> std::result::Result<(), Refused> {
        // From the first: a copy's follower, halted with its streams, may
        // take as long to end as an image's load under way.
        let mut lent = self.lend(name, t);
        crate::held::let_go(&t.db);
        t.hub.close();
        if let Some(repl) = &t.repl {
            repl.close_streams();
        }
        let deadline = Instant::now() + RELEASE_WAIT;
        loop {
            if Arc::strong_count(t) == 1 {
                // A test's hold between the count and the withdrawal, where
                // a look may take the tenant lent.
                #[cfg(test)]
                syncs::held::pass(&format!("{name}#counted"));
                // Withdrawn, then counted again: a sync that took it before
                // is a holder, waited out as any is, and none takes it after
                // -- the close after this is its last `Arc`'s.
                drop(lent.take());
                if Arc::strong_count(t) == 1 {
                    return Ok(());
                }
            }
            if Instant::now() >= deadline {
                t.hub.reopen();
                if let Some(repl) = &t.repl {
                    repl.reopen_streams(format!("fennec-replica-{name}"));
                }
                crate::held::taken_back(&t.db);
                return Err(Refused(409, format!("tenant `{name}` is still in use")));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn delete_held(&self, name: &str, held: &mut Held) -> std::result::Result<(), Refused> {
        let frozen = matches!(&*held, Held::Open(t) if t.is_frozen());
        let deleted = self.delete_unfrozen(name, held);
        if deleted.is_err() && frozen {
            self.left_frozen(name);
        }
        deleted
    }

    /// A move's source, deleted after the flip, its delete refused -- a
    /// request holds it -- or failed once it was closed, a freeze naming no
    /// move gone with it: no longer this node's to run. Named in the hint,
    /// a look or a restart would open it for nothing, or -- its freeze
    /// memory's -- run its slots into a file no router sends to, which the
    /// router takes back by its identity.
    fn left_frozen(&self, name: &str) {
        if let Some(node) = self.scheduler.get() {
            node.left(name);
        }
    }

    /// [`Self::delete_held`] but for what a frozen tenant's failure owes.
    fn delete_unfrozen(&self, name: &str, held: &mut Held) -> std::result::Result<(), Refused> {
        let by = match &*held {
            Held::Open(t) => t.fence.frozen_by(),
            Held::Closed => None,
        };
        let moves = [by, self.freezes.by(name)];
        if let Held::Open(t) = &*held {
            self.release(t, name)?;
            // The last `Arc`: dropping it syncs, and the file is closed
            // before it is removed.
            *held = Held::Closed;
        }
        let path = self.path(name);
        if !path.exists() {
            return Err(Refused(404, format!("no tenant `{name}` on this node")));
        }
        // Not removed from under another process that has it open -- a
        // shell, an app -- which would write on into a file gone. The lock
        // file stays: removed, a process that opened it before the removal
        // and locked it after would hold a lock no later opener sees.
        let _held = hold_tenant(name, &path)?;
        // Its identity before the file: a removal that fails then leaves a
        // file of none, which no reclaim takes, rather than a sidecar
        // naming a file gone -- by its inode alone where the file system
        // keeps no birth time, which the next file there may be given.
        // Kept, the delete is refused.
        self.freezes.rebind(name, &path);
        self.put_away(name)?;
        // Let go of in steps once its database and every mapping of it
        // are gone (`fennec_core::fs::release`): on a disk mounted with
        // `discard`, removed whole it held every tenant's reads and fsyncs
        // behind its discards, 0.25 s a gigabyte.
        step("identity put away")
            .and_then(|_| fennec_core::fs::remove_in_steps(&path))
            .and_then(|_| step("file removed"))
            .map_err(|e| Refused(500, format!("could not remove tenant `{name}`: {e}")))?;
        // Its freeze after the file: put away first, a delete that failed or
        // was cut short between the two left a move's source to take writes
        // its target, the tenant's primary by then, held none of. One that
        // stays names a file gone, and holds none after it.
        if let Err(e) = self.freezes.forget(name) {
            crate::log!("tenant `{name}` is deleted, and {name}.frozen was not removed: {e}");
        }
        // Its move ended with it: a router that looks after the move goes on
        // freezing its source until it is told, and a file an operator put
        // in this one's place (`deploy/RUNBOOK.md`) is none of the move's.
        for id in moves.into_iter().flatten() {
            self.move_ended(id);
        }
        // Once the file is gone: a delete that failed is no departure --
        // noted before, a removal refused had the archive say the tenant
        // went and came back 62 ms later, and a restore between left out
        // a tenant that never left. The stream, which looks for the file
        // without the slot, may find it gone a moment first, and takes
        // that moment.
        if self.streams.is_some() {
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64);
            self.departed
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .note(name, at);
        }
        let _ = fennec_core::fs::remove_in_steps(&path.with_extension("fennec.compacting"));
        // The sync log beside it (`fennec_core::fs`): a log names the
        // file it was written for, and is kept from a tenant made
        // again under the name that way too.
        let _ = fennec_core::fs::forget_sync_log(&path);
        let _ = std::fs::remove_file(self.follows_path(name));
        // A tenant made again under the name starts at the node's quota;
        // a router that keeps one sends it with the tenant.
        let _ = std::fs::remove_file(self.quota_path(name));
        self.forget_place(name);
        if let Some(node) = self.scheduler.get() {
            node.forget(name);
        }
        Ok(())
    }

    /// Every tenant on disk, sorted; a device's name passed over, said.
    pub fn names(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for e in entries.flatten() {
                let file = e.file_name();
                let Some(file) = file.to_str() else { continue };
                if let Some(name) = file.strip_suffix(".fennec") {
                    if listed(name, &self.dir, file) {
                        out.push(name.to_string());
                    }
                }
            }
        }
        out.sort();
        out
    }

    /// `(name, footprint)` of the open tenants and the bytes on disk of all
    /// of them -- what a router places new tenants by.
    /// The bytes a tenant holds on disk: its file, the sync log beside it
    /// where one is kept, and the times of its writes beside it where it is
    /// replicated (`<tenant>.fennec.times`) -- by the blocks they hold, a
    /// file made sparse: 3.5 MiB long at the default buffer, a few pages of
    /// it written for a tenant that writes little.
    pub fn disk(&self, name: &str) -> u64 {
        let p = self.path(name);
        let files: u64 = [fennec_core::fs::beside(&p, "sync"), p.clone()]
            .iter()
            .filter_map(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .sum();
        #[cfg(unix)]
        let times = std::fs::metadata(fennec_core::fs::beside(&p, "times"))
            .map_or(0, |m| std::os::unix::fs::MetadataExt::blocks(&m) * 512);
        #[cfg(not(unix))]
        let times = 0;
        files + times
    }

    pub fn stats(&self) -> Stats {
        let mut open: Vec<(String, usize, bool)> = self
            .open_tenants()
            .iter()
            .map(|t| (t.name.clone(), t.read().memory_bytes(), t.is_frozen()))
            .collect();
        open.sort();
        // The copies a failover may promote -- a standby's, a tenant's own
        // replica, never a read replica's -- each still following: one not
        // connected, or with no follower running -- its database failed, or
        // none follows for it -- and the most writes one trails its
        // primary's disk by. Every such copy a node holds is open, its
        // follower running or not ([`Self::close`]).
        let mut copies = Copies::default();
        for t in self.open_tenants() {
            let (seq, following) = {
                let g = t.read();
                (g.change_seq(), g.history().following)
            };
            if !self.promotable(&t, following) {
                continue;
            }
            let f = t.repl.as_ref().and_then(|r| r.follower());
            let (connected, primary_durable) = f.map_or((false, 0), |f| f.progress());
            let running = f.is_some_and(|f| f.running());
            copies.disconnected += usize::from(!connected || !running);
            copies.behind = copies.behind.max(primary_durable.saturating_sub(seq));
            copies.lag_ms = copies.lag_ms.max(f.map_or(0, |f| f.lag_ms()));
        }
        let unlinked = self
            .open_tenants()
            .iter()
            .map(|t| t.read().unlinked())
            .sum();
        // A tenant's streams, never by tenant: together, and the most any
        // one holds -- its quota's to fill -- read where each is counted.
        let (mut streams, mut streams_most) = (0, 0);
        for t in self.open_tenants() {
            let n = t.streams();
            streams += n;
            streams_most = streams_most.max(n);
        }
        let names = self.names();
        let disk = names.iter().map(|n| self.disk(n)).sum();
        Stats {
            tenants: names.len(),
            disk,
            disk_free: fennec_core::fs::free_in(&self.dir),
            open,
            unlinked,
            node_streams: self.streams.as_ref().map(|s| s.connected()),
            streams,
            streams_most,
            copies,
        }
    }

    /// The shutdown path: no tenant opens from here on, and every open one
    /// is synced, checkpointed when it has a graph, and its slot and write
    /// lock are **kept** -- the caller exits with them held, so no write is
    /// accepted between the last sync and exit. Returns how many were open.
    pub fn shutdown(&self) -> usize {
        self.shutdown_with(true).0
    }

    /// [`Tenants::shutdown`], checkpointing only where `checkpoint` and the
    /// node's own setting both say so: a node that stops before it served,
    /// or on a failure, writes none, since a checkpoint rewrites a tenant's
    /// whole file, and a node failing to start under a supervisor's
    /// restarts rewrote its tenants' files at each one. Beside how many were
    /// open, how many hold writes no disk does: their last sync failed, or
    /// one before it, after which none is tried. `1 open tenant(s) synced`
    /// stood under that sync's error, and the node exited 0.
    pub fn shutdown_with(&self, checkpoint: bool) -> (usize, usize) {
        // The flag first, the snapshot after: an open that got past the flag
        // inserted its slot before the snapshot, and is waited for below.
        self.shutting_down.store(true, Ordering::SeqCst);
        // Every rebuild beside a tenant gives up at its next step, a
        // compact's graph phase too, before the syncs and checkpoints
        // below: one goes on with every core while they run, and waits for
        // the lock kept below for good. A look, not a wait: `open_tenants`
        // passes over a slot busy opening, closing or releasing, and a
        // release or a close refused meanwhile takes its tenant's let-go back
        // (`held::taken_back`). Neither escapes: the loop below takes every
        // slot's lock, and marks its tenant kept to the exit before it
        // takes the write lock, which `held::stops_since` reads as it reads
        // a let-go -- such a rebuild gives up there, having run on only
        // through the syncs of the tenants before it; one picked up before
        // the take-back gives up at its next step anyway. Waited for here, a
        // release's `RELEASE_WAIT` held every other tenant's let-go back.
        for t in self.open_tenants() {
            crate::held::let_go(&t.db);
        }
        // Before any lock is kept: a sync thread reaching for one after
        // waited for it for good.
        self.syncs.close();
        let (mut count, mut unsynced) = (0, 0);
        let mut kept = Vec::new();
        let mut keep = |held: MutexGuard<'_, Held>| {
            if let Held::Open(t) = &*held {
                count += 1;
                // Before its lock is kept: a compact, a sweep or a linking
                // slice beginning after passes it over.
                crate::held::kept_to_exit(&t.db);
                let mut g = t.write();
                let mut whole = true;
                if g.is_dirty() || g.failure().is_some() {
                    if let Err(e) = g.sync() {
                        crate::log!("sync error ({}): {e}", t.name);
                        whole = false;
                        unsynced += 1;
                    }
                }
                // A run in flight landed whole before this lock was had, or
                // never began; what its empty runs marked is kept as a close
                // keeps it.
                if self.scheduler.get().is_some() {
                    kept.push((t.name.clone(), crate::schedule::closing(&g, false)));
                }
                let graphs = g.stats().iter().any(|s| !s.vector_indexes.is_empty());
                if checkpoint && self.checkpoint && graphs && whole {
                    if let Err(e) = g.keep_graphs() {
                        crate::log!("could not write the checkpoint ({}): {e}", t.name);
                    }
                }
                // Its last rewrite this process's, as a close's is. The note
                // of a frozen one first, which no close meets.
                self.freezes.rebind(&t.name, &self.path(&t.name));
                instance::closing(&self.dir, &t.name, t.bound().file, &self.path(&t.name));
                self.hooks.rebind(&t.name, t.opened);
                // The file synced and its sync log removed, as the close the
                // lock kept below never runs would (`Database::close_log`).
                g.close_log();
                t.kept_to_exit.store(true, Ordering::Release);
                // Leaked on purpose: the process is about to exit, and a lock
                // released here would let a session write after the final sync.
                std::mem::forget(g);
            }
            std::mem::forget(held);
        };
        // Every slot free as it looks first, then each busy one, a tenant
        // its holder lends synced while it is waited for (`held_at_the_end`).
        // In turn, a release waiting under one held every tenant after it
        // for its five seconds, their acknowledged writes off the disk and
        // their locks taking more, the syncs ended.
        let slots = self.all_slots();
        let mut busy = Vec::new();
        for slot in &slots {
            match slot.held.try_lock() {
                Ok(held) => keep(held),
                Err(std::sync::TryLockError::Poisoned(p)) => keep(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => busy.push(slot),
            }
        }
        for slot in busy {
            keep(self.held_at_the_end(slot));
        }
        if let Some(node) = self.scheduler.get() {
            node.shutdown(kept);
        }
        (count, unsynced)
    }
}

impl Drop for Tenants {
    /// A registry dropped after its shutdown -- in a process going on past
    /// it, as a test's does; a server exits holding it -- lets its tenants
    /// go as the shutdown left them: synced, their write locks kept, each
    /// tenant's drop syncing nothing (`Tenant::kept_to_exit`). Each drop
    /// waited for that lock for good, the compacter and the sweeper parked
    /// behind it. Said once, so that code dropping one so is seen.
    fn drop(&mut self) {
        if !self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let line = dropped_after_shutdown(&self.dir);
        crate::log!("{line}");
        #[cfg(test)]
        tests::DROPPED_AFTER_SHUTDOWN
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(line);
    }
}

/// What a registry dropped after its shutdown says ([`Tenants`]' drop).
fn dropped_after_shutdown(dir: &Path) -> String {
    format!(
        "the tenants of {} were dropped after their shutdown, left as it left them: synced, \
         their write locks kept",
        dir.display()
    )
}

/// Pushes a tenant's writes to disk as the syncer does: the flush under its
/// write lock, the fsync once it is let go, and no wait for the streams to
/// send them (`replication::unwaited`): no client's answer waits on the
/// syncer or a close, and the wait held each tenant of a pass, and a close
/// under its slot's lock, a `SENT_WAIT` for a stream busy elsewhere.
fn sync_now(t: &Tenant) {
    let flushed = t.write().flush();
    match flushed {
        Ok(Some(durability)) => {
            #[cfg(test)]
            syncs::held::pass(&t.name);
            if let Err(e) = crate::replication::unwaited(durability) {
                crate::log!("sync error ({}): {e}", t.name);
                t.write().fail(&e);
            }
        }
        Ok(None) => {}
        Err(e) => crate::log!("sync error ({}): {e}", t.name),
    }
}

/// A copy that refused a primary of another lineage -- its tenant deleted
/// and made again under the name -- deletes itself, file and `.follows`:
/// it is derived data, and its primary is another tenant's or gone.
/// Stopped and kept, it held the deleted tenant's rows on a node of a
/// region nobody had chosen for the new one, for anyone reading the node
/// to find. On a thread of its own -- the follower calling this has to end
/// before the delete can close the tenant -- and only where the tenant is
/// still the copy that refused, as the delete finds it
/// ([`Tenants::delete_refused`]).
fn refused_copy(me: Option<std::sync::Weak<Tenants>>, name: &str, opened: u64, expected: u32) {
    let Some(tenants) = me.and_then(|w| w.upgrade()) else {
        crate::log!(
            "tenant `{name}`'s copy here refused another tenant of its name, and stays until \
             deleted"
        );
        return;
    };
    let who = name.to_string();
    let spawned = std::thread::Builder::new()
        .name("fennec-refused-copy".into())
        .spawn(move || {
            refusals::pass(&who);
            match tenants.delete_refused(&who, opened, expected) {
                Ok(true) => {
                    COPIES_REFUSED.fetch_add(1, Ordering::Relaxed);
                    crate::log!(
                        "tenant `{who}`'s copy here followed a primary of another lineage -- the \
                         name made again -- and is deleted"
                    )
                }
                // Promoted, installed anew, told another lineage or
                // closed meanwhile: no longer the copy that refused.
                Ok(false) => {}
                Err(e) => crate::log!(
                    "tenant `{who}`'s copy here refused another tenant of its name, and stayed: {}",
                    e.1
                ),
            }
            refusals::done(&who);
        });
    if let Err(e) = spawned {
        crate::log!(
            "tenant `{name}`'s copy here refused another tenant of its name, and stayed: {e}"
        );
    }
}

/// A test's stand-in for a holder that took a tenant's database after its
/// close looked ([`Tenant::db_in_use`]) -- the `@ttl` sweeper or the graph
/// keeper upgrading its `Weak` between the look and the drop -- which then
/// writes the file past the close: a close of a name listed here closes
/// past what holds the database. Tests list names of their own, the
/// process's being shared.
#[doc(hidden)]
pub mod late_holders {
    use std::sync::{Mutex, MutexGuard};

    static NAMES: Mutex<Vec<String>> = Mutex::new(Vec::new());

    fn names() -> MutexGuard<'static, Vec<String>> {
        NAMES.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Closes the tenant `name` past its database's holders until
    /// [`forget`].
    pub fn close_past(name: &str) {
        names().push(name.to_string());
    }

    pub fn forget(name: &str) {
        names().retain(|n| n != name);
    }

    pub(super) fn listed(name: &str) -> bool {
        let names = names();
        !names.is_empty() && names.iter().any(|n| n == name)
    }
}

/// A test's hold on a refused copy's delete, by the tenant's name: the
/// thread waits at [`pass`] until let go, so that a promotion or an install
/// lands between the refusal and the delete. Names no test holds pass at
/// once; tests hold names of their own, the process's being shared.
#[doc(hidden)]
pub mod refusals {
    use std::collections::HashMap;
    use std::sync::{Condvar, Mutex};

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    pub enum Stage {
        /// Held by a test, no copy of the name refused yet.
        Held,
        /// A refusal waits at the hold, its delete not asked.
        Waiting,
        /// Let go.
        Let,
        /// Its delete asked, done or not.
        Done,
    }

    static STAGES: Mutex<Option<HashMap<String, Stage>>> = Mutex::new(None);
    static MOVED: Condvar = Condvar::new();

    fn set(name: &str, from: Option<Stage>, to: Stage) {
        let mut g = STAGES.lock().unwrap_or_else(|e| e.into_inner());
        let map = g.get_or_insert_with(HashMap::new);
        if from.is_none() || map.get(name).copied() == from {
            map.insert(name.to_string(), to);
            MOVED.notify_all();
        }
    }

    /// Holds the next refused copy of `name` before its delete.
    pub fn hold(name: &str) {
        set(name, None, Stage::Held);
    }

    /// Lets it go.
    pub fn release(name: &str) {
        set(name, None, Stage::Let);
    }

    /// Waits until `name`'s refusal reaches `stage`, up to `within`.
    pub fn wait_for(name: &str, stage: Stage, within: std::time::Duration) -> bool {
        let until = std::time::Instant::now() + within;
        let mut g = STAGES.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if g.as_ref().and_then(|m| m.get(name)) == Some(&stage) {
                return true;
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return false;
            }
            g = MOVED
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub(crate) fn pass(name: &str) {
        let mut g = STAGES.lock().unwrap_or_else(|e| e.into_inner());
        let held = g.as_ref().and_then(|m| m.get(name)) == Some(&Stage::Held);
        if !held {
            return;
        }
        g.get_or_insert_with(HashMap::new)
            .insert(name.to_string(), Stage::Waiting);
        MOVED.notify_all();
        while g.as_ref().and_then(|m| m.get(name)) == Some(&Stage::Waiting) {
            g = MOVED.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(crate) fn done(name: &str) {
        set(name, Some(Stage::Let), Stage::Done);
    }
}

pub struct Stats {
    pub tenants: usize,
    pub disk: u64,
    /// The bytes free on the volume holding `--dir`, which every tenant's
    /// file is on: one `statvfs` a scrape. `None` where it does not say.
    pub disk_free: Option<u64>,
    /// `(name, memory_bytes, frozen)`
    pub open: Vec<(String, usize, bool)>,
    /// The open tenants' vectors still to be linked into their graphs
    /// (`link::beside`).
    pub unlinked: usize,
    /// The node's streams of every tenant connected now, on a node that
    /// replicates its tenants: its archivers.
    pub node_streams: Option<usize>,
    /// The streams the open tenants hold now -- subscriptions, waits for
    /// changes, as each one's quota report counts them -- together, and
    /// the most any one of them holds: never by tenant, whose own are its
    /// report's `usage.streams` (`/_admin/quotas`, the router's
    /// `/_shard/tenants/<t>/quota`).
    pub streams: u64,
    pub streams_most: u64,
    /// The copies here a failover may promote, as their followers stand.
    pub copies: Copies,
}

/// The copies of tenants a node holds that a failover may promote -- a
/// standby's, a tenant's own replica -- as a scrape reads them, never by
/// tenant: how many are not connected to their primary now, the most
/// writes on its primary's disk any of them has not applied, and the most
/// any trails its primary in time, writes in the sockets between them
/// counted (`Follower::lag_ms`). A failover promotes a copy where it
/// stands: what it was not sent is lost ([`crate::replication::Heard`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct Copies {
    pub disconnected: usize,
    pub behind: u64,
    pub lag_ms: u64,
}

/// What a tenant uses of its quota, as `quota_report` writes it.
fn usage_json(
    bytes: u64,
    rows: Option<u64>,
    streams: Option<u64>,
    requests: u64,
    held: Option<u64>,
) -> String {
    let opt = |v: Option<u64>| v.map_or("null".to_string(), |n| n.to_string());
    format!(
        "{{\"bytes\":{bytes},\"rows\":{},\"streams\":{},\"requests\":{requests},\"held\":{}}}",
        opt(rows),
        opt(streams),
        opt(held)
    )
}

/// A change of a frozen tenant's refused: a move is under way, and what
/// lands on its source after the freeze is lost with the source.
fn frozen(name: &str) -> Refused {
    Refused(
        409,
        format!("tenant `{name}` is frozen: a move is under way, ask again once it ends"),
    )
}

/// What a router puts before a tenant's name in a request it sends a node
/// of its own in the place of a tenant it does not place (fennec-shard's
/// `Router::stand_in`): `~` is no character of a name ([`check_name`]), so
/// no tenant can be made under it and no file of any node answers it -- a
/// node from before refuses it as a name, after its token. A node reads
/// the tenant's name past it, asks every credential of it as of a tenant
/// it holds, and answers as for one it holds no file of (`route_tenant`):
/// a leftover file of that name -- a deleted tenant's copy that would not
/// come off, a create taken back whose delete failed -- is no tenant of
/// the router's, and sent the name, a node opened it for any token
/// reaching the name, to read and to write.
pub const STAND_IN: &str = "~";

/// `[a-z0-9_-]{1,64}`, and no device's name ([`a_device`]): safe as a file
/// name everywhere, no traversal, and the same name on a case-insensitive
/// file system.
pub fn check_name(name: &str) -> std::result::Result<(), Refused> {
    if !shaped(name) {
        return Err(Refused(
            400,
            format!("invalid tenant name `{name}`: [a-z0-9_-], 1 to {MAX_NAME} characters"),
        ));
    }
    no_device(name)
}

/// [`check_name`]'s device half, out of line with its refusal: inlined, it
/// was 16 to 100 bytes more in each of the twenty-odd callers `check_name`
/// is inlined into. Each pays a call.
#[inline(never)]
fn no_device(name: &str) -> std::result::Result<(), Refused> {
    if !a_device(name) {
        return Ok(());
    }
    Err(Refused(
        400,
        format!(
            "invalid tenant name `{name}`: a device's name on Windows (con, prn, aux, nul, com1 \
             to com9, lpt1 to lpt9), refused on every system"
        ),
    ))
}

/// `[a-z0-9_-]`, 1 to [`MAX_NAME`] characters: a tenant's name's shape,
/// and the whole rule for a region's and a zone's, which name no file.
pub fn shaped(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_NAME
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// Whether Windows may read `name` as a device rather than a file: `con`,
/// `prn`, `aux`, `nul`, `com1` to `com9` and `lpt1` to `lpt9`, in any case,
/// with any extension before Windows 11 (`T\con.fennec` the console there,
/// `T\com1.hooks` a serial port). Server 2025 reads a name alone so, and in
/// a full path `nul` alone (docs/design/windows.md, 7b, settled on CI).
/// Refused on every system, not on Windows alone: a node's directory and
/// its archive made on Linux restore on any Windows, the naming page's
/// rule the one to hold. The superscript digits Windows reads as digits
/// too (`com¹`) are no tenant's: [`shaped`] refuses them.
///
/// One call to `device`, out of line.
pub fn a_device(name: &str) -> bool {
    device(name) != 0
}

/// The device `name` reads as, a bit of its own of 22, or 0 for none:
/// what [`passed_over`] says each once by. The stem -- three or four bytes
/// before the end or a `.` -- is read as one word, a short one ended with a
/// space, each byte's 0x20 set, which lowercases a letter and leaves a
/// digit, a space and a dot as they are: one word compared, where the stem
/// lowercased byte by byte and matched was a decision tree of 420 bytes,
/// and split and compared word by word 852. A byte below 0x20 folds onto
/// one above, which no name [`shaped`] holds; a NUL so ends a stem, as
/// Windows ends a name at one, and a space too, as Windows trims it.
#[inline(never)]
fn device(name: &str) -> u32 {
    const fn word(w: [u8; 4]) -> u32 {
        u32::from_le_bytes(w)
    }
    const NAMED: [u32; 4] = [
        word(*b"con "),
        word(*b"prn "),
        word(*b"aux "),
        word(*b"nul "),
    ];
    const NUMBERED: [u32; 2] = [word(*b"com\0"), word(*b"lpt\0")];
    let stem = match *name.as_bytes() {
        [a, b, c] | [a, b, c, b'.', ..] => [a, b, c, b' '],
        [a, b, c, d] | [a, b, c, d, b'.', ..] => [a, b, c, d],
        _ => return 0,
    };
    let w = word(stem) | 0x2020_2020;
    if let Some(i) = NAMED.iter().position(|&n| n == w) {
        return 1 << i;
    }
    let digit = (w >> 24).wrapping_sub(u32::from(b'1'));
    match NUMBERED.iter().position(|&n| n == w & 0x00ff_ffff) {
        Some(i) if digit < 9 => 1 << (4 + 9 * i as u32 + digit),
        _ => 0,
    }
}

/// Whether `name`, read off `file` in `dir` -- a node's directory or an
/// archive's -- is a tenant's to list: [`check_name`]'s rule, no refusal
/// written. A device's name, which a node on a Unix took before the rule,
/// is passed over and said ([`passed_over`]): its tenant is out of reach
/// until renamed by hand, and a node that only skipped it said nothing.
pub fn listed(name: &str, dir: &Path, file: &str) -> bool {
    if !shaped(name) {
        return false;
    }
    let device = device(name);
    if device != 0 {
        passed_over(device, dir, file, name);
        return false;
    }
    true
}

/// Says a device-named `file` in `dir` is passed over, once a process for
/// each device: the listings it is met by run at every stats request and
/// archive round, and the way back it names covers every file of the name.
/// A bit of a word, where a list of the files said, behind a mutex, was
/// 768 bytes of the server.
#[cold]
#[inline(never)]
fn passed_over(device: u32, dir: &Path, file: &str, name: &str) {
    static SAID: AtomicU32 = AtomicU32::new(0);
    if SAID.fetch_or(device, Ordering::Relaxed) & device != 0 {
        return;
    }
    crate::log!(
        "{}{MAIN_SEPARATOR}{file}: `{name}` is a device's name on Windows, no tenant's on any \
         system since: passed over, its tenant out of reach. With the server stopped, rename it \
         and whatever beside it is named `{name}.*` by hand to a name a tenant may take, and \
         remove `schedules.hint` beside it if there is one, for the node to learn its schedules \
         again (docs: sharding-reference.html)",
        dir.display()
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory of the caller's own, by a count beside the clock: a Mac's
    /// clock steps by the microsecond, and two threads asking under one tag
    /// in the same one were given one directory.
    pub(super) fn scratch(tag: &str) -> PathBuf {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "fennec-registry-{tag}-{}-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
            MADE.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    pub(super) fn run(t: &Tenant, sql: &str) {
        let stmt = fennec_ql::parse_one(sql).unwrap();
        t.db.write().unwrap().execute(&stmt).unwrap();
    }

    /// A test build's clock (`test-clock`, `crate::test_clock`): a shift's
    /// end reaches a tenant whose slot was busy as it ended. Set once, as it
    /// first was, the tenant's clock stood at the shifted time for good --
    /// `open_tenants` passes a busy slot over -- and `make chaos` jumped
    /// nodes' clocks while their tenants opened and closed. The slot held
    /// here as an open or a close holds it, a reset seen to pass it over, then
    /// let go: the system's clock comes back.
    #[cfg(feature = "test-clock")]
    #[test]
    fn a_tenant_busy_as_its_clock_shift_ends_takes_the_systems_clock_back() {
        use crate::test_clock::PASSED_OVER;
        let dir = scratch("test-clock");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        let t = reg.create("acme").unwrap();
        let file = dir.join("shift");
        let day: i64 = 86_400_000;
        std::fs::write(&file, day.to_string()).unwrap();
        crate::test_clock::follow_file(&reg, file.clone()).unwrap();
        let system = || fennec_core::time::now_ms().unwrap();
        let clock = || crate::held::read(&t.db).now_ms().unwrap();
        let until = |what: &str, ok: &dyn Fn() -> bool| {
            let end = Instant::now() + Duration::from_secs(30);
            while !ok() {
                assert!(Instant::now() < end, "never {what}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until("shifted a day", &|| clock() > system() + day / 2);
        let slot = Arc::clone(reg.registry().get("acme").unwrap());
        let held = slot.held.lock().unwrap();
        let before = PASSED_OVER.load(Ordering::SeqCst);
        std::fs::write(&file, "").unwrap();
        until("passed the busy slot over", &|| {
            PASSED_OVER.load(Ordering::SeqCst) > before
        });
        assert!(
            clock() > system() + day / 2,
            "the clock moved under a slot held"
        );
        drop(held);
        until("back to the system's clock", &|| {
            (clock() - system()).abs() < day / 2
        });
        drop(t);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The steps this thread took since it last asked.
    fn steps_taken() -> Vec<&'static str> {
        STEPS.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    /// A tenant's file is on disk with its name before a create or an
    /// install answers that it is there: a create's file, which the open
    /// made with its magic alone, fsynced and then its directory; an
    /// install's image fsynced beside, the old log forgotten, renamed, and
    /// then its directory, where the rename was answered undone before.
    /// Held by the steps, in order, a node with replicas too (its sink a
    /// `Tee`); an open of a file that was there takes none. That each fsync
    /// reaches the disk is fennec-core's (`Disk::inherited`, `sync_dir`):
    /// nothing a process sees of its own, short of a power loss.
    #[test]
    fn a_tenants_file_is_durable_in_its_directory_before_it_is_answered() {
        for replicated in [false, true] {
            let dir = scratch(&format!("durable-{replicated}"));
            let reg = Tenants::new(&dir).unwrap();
            let reg = match replicated {
                false => reg,
                true => reg.with_replication(Replicated {
                    token: "repl".into(),
                    buffer: 1 << 20,
                    upstream: None,
                    sync_on_write: true,
                }),
            };
            steps_taken();
            run(&reg.create("made").unwrap(), "create collection n (i int)");
            assert_eq!(
                steps_taken(),
                ["file synced", "directory synced"],
                "a create, replicated {replicated}"
            );
            let image = reg.export("made").unwrap();
            reg.import("installed", &image).unwrap();
            assert_eq!(
                steps_taken(),
                [
                    "image synced",
                    "log forgotten",
                    "renamed",
                    "directory synced"
                ],
                "an install, replicated {replicated}"
            );
            // An install opens nothing: `made` alone is open.
            assert_eq!(reg.close_idle(Duration::ZERO), 1);
            for name in ["made", "installed"] {
                run(&reg.get(name).unwrap(), "put n {i: 1}");
            }
            assert!(steps_taken().is_empty(), "an open of a file that was there");
            drop(reg);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// How many rows tenant `t`'s collection `n` holds.
    fn count_in(t: &Tenant) -> Value {
        let stmt = fennec_ql::parse_one("get n count").unwrap();
        let Ok(Response::Rows(rs)) = t.db.read().unwrap().query(&stmt, &[]) else {
            panic!("count")
        };
        rs.rows[0].values[0].clone()
    }

    /// Tenant `name` as a power cut leaves it where NTFS's replacing rename
    /// is half applied: its name gone, its whole image -- a checkpoint and a
    /// write past it -- at `<file>.beside`, which this returns. Made under a
    /// running node, whose start would have finished the swap itself.
    fn half_swapped(reg: &Tenants, name: &str) -> PathBuf {
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        t.db.write().unwrap().checkpoint().unwrap();
        run(&t, "put n {i: 2}");
        drop(t);
        // Waited for until it is closed, not asked once: a warm-up or a
        // linking slice a write began holds the database a few
        // milliseconds past the write (`db_in_use`: one round in 1 500
        // here, 3.5 ms), and a tenant left open answers the create after
        // "already exists" from the registry, its files never looked at
        // (CI's Linux runner, once, on #778).
        let open = || reg.open_tenants().iter().any(|t| t.name == name);
        let until = Instant::now() + Duration::from_secs(30);
        while open() {
            reg.close_idle(Duration::ZERO);
            assert!(Instant::now() < until, "tenant `{name}` was never closed");
            std::thread::yield_now();
        }
        let path = reg.path(name);
        let image = fennec_core::fs::beside(&path, "beside");
        std::fs::rename(&path, &image).unwrap();
        image
    }

    /// A create meets a tenant a power cut left half swapped after the node
    /// started -- an image put there since, or the tenant's lock held as
    /// its start looked -- as the tenant it is: the swap finished, its
    /// rows there, 409 "already exists", nothing of it put away. Where what
    /// is beside the name gone does not read whole, the create is refused
    /// with the open's words, the side file as it was, no file made. Taken
    /// by the create's open, the image answered as a new tenant with the
    /// old one's rows, its identity and hook secrets put away first.
    #[test]
    fn a_create_meets_a_tenant_a_cut_left_half_swapped_as_there() {
        let dir = scratch("create-half-swapped");
        let reg = Tenants::new(&dir).unwrap();
        let image = half_swapped(&reg, "acme");
        steps_taken();
        let Err(Refused(status, why)) = reg.create("acme").map(|_| ()) else {
            panic!("answered as a new tenant")
        };
        assert_eq!(
            (status, why.contains("already exists")),
            (409, true),
            "{why}"
        );
        assert!(!image.exists(), "the image left beside the name");
        assert!(steps_taken().is_empty(), "a file made");
        assert_eq!(count_in(&reg.get("acme").unwrap()), Value::Int(2));

        let image = half_swapped(&reg, "beta");
        let whole = std::fs::read(&image).unwrap();
        let part = fennec_core::fs::beside(&reg.path("beta"), "compacting");
        std::fs::write(&part, &whole[..whole.len() / 2]).unwrap();
        std::fs::remove_file(&image).unwrap();
        let Err(Refused(status, why)) = reg.create("beta").map(|_| ()) else {
            panic!("answered beside a part of an image")
        };
        assert_eq!(status, 500, "{why}");
        assert!(why.contains(&part.display().to_string()), "{why}");
        assert_eq!(std::fs::read(&part).unwrap(), &whole[..whole.len() / 2]);
        assert!(!reg.path("beta").exists(), "a file made beside a part");
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An install meets a tenant a power cut left half swapped as a create
    /// meets it: a swap's whole image is the tenant there -- finished, its
    /// rows there, 409 "already exists", the install's image never written
    /// -- and what an open refuses, a part or two images that read whole,
    /// refuses the install in the open's words (500), each side file byte
    /// for byte, no file made; a node's start after keeps them too. Checked
    /// by the name alone, the install put its file there and the tenant's
    /// next open removed what the refusal had kept for a person.
    #[test]
    fn an_install_meets_a_tenant_a_cut_left_half_swapped() {
        let dir = scratch("install-half-swapped");
        let reg = Tenants::new(&dir).unwrap();
        let src = reg.create("src").unwrap();
        run(&src, "create collection n (i int)");
        run(&src, "put n {i: 7}");
        drop(src);
        let installed = reg.export("src").unwrap();

        let image = half_swapped(&reg, "acme");
        steps_taken();
        let Err(Refused(status, why)) = reg.import("acme", &installed) else {
            panic!("installed over a whole image")
        };
        assert_eq!(
            (status, why.contains("already exists")),
            (409, true),
            "{why}"
        );
        assert!(!image.exists(), "the image left beside the name");
        assert!(steps_taken().is_empty(), "the install's image written");
        assert_eq!(count_in(&reg.get("acme").unwrap()), Value::Int(2));

        let whole = {
            let at = half_swapped(&reg, "beta");
            let whole = std::fs::read(&at).unwrap();
            std::fs::remove_file(&at).unwrap();
            whole
        };
        let part = whole[..whole.len() / 2].to_vec();
        let cases = [
            ("part", vec![("compacting", part)]),
            (
                "two",
                vec![("beside", whole.clone()), ("compacting", whole)],
            ),
        ];
        let kept = |reg: &Tenants| {
            for (name, left) in &cases {
                let path = reg.path(name);
                for (side, bytes) in left {
                    let at = fennec_core::fs::beside(&path, side);
                    assert_eq!(&std::fs::read(&at).unwrap(), bytes, "{name}: .{side}");
                }
                assert!(!path.exists(), "{name}: a file made");
                assert!(reg.get(name).is_err(), "{name}: a tenant");
            }
        };
        for (name, left) in &cases {
            let path = reg.path(name);
            for (side, bytes) in left {
                std::fs::write(fennec_core::fs::beside(&path, side), bytes).unwrap();
            }
            let Err(Refused(status, why)) = reg.import(name, &installed) else {
                panic!("{name}: installed beside what an open refuses")
            };
            assert_eq!(status, 500, "{name}: {why}");
            for (side, _) in left {
                let at = fennec_core::fs::beside(&path, side);
                assert!(why.contains(&at.display().to_string()), "{name}: {why}");
            }
            assert!(
                !fennec_core::fs::beside(&path, "importing").exists(),
                "{name}: the install's image left"
            );
        }
        kept(&reg);
        drop(reg);
        // A node's start after: the refusal said again, what it kept kept.
        let reg = Tenants::new(&dir).unwrap();
        kept(&reg);
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A failover onto a node holding what a cut left beside a copy's
    /// name: the promotion meets it as the copy's open would. A copy's
    /// whole image -- a follower's `.taking`, put there since the node
    /// started -- is finished and promoted, its rows there; two images
    /// that read whole refuse the promotion in the open's words (500),
    /// which the failing-over router logs as the tenant's, leaving it where
    /// it was placed -- its newest copy, the old primary's file, untouched
    /// -- the files byte for byte, nothing made. Before, "no tenant" (404)
    /// said nothing of what lay beside the name.
    #[test]
    fn a_promotion_meets_a_copy_a_cut_left_half_swapped() {
        let dir = scratch("promote-half-swapped");
        let reg = replicating(&dir);
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        t.db.write().unwrap().checkpoint().unwrap();
        drop(t);
        reg.follow("t", Some("http://127.0.0.1:9")).unwrap();
        if let Some(f) = reg
            .get("t")
            .unwrap()
            .repl
            .as_ref()
            .and_then(|r| r.follower())
        {
            f.halt();
        }
        let image = std::fs::read(dir.join("t.fennec")).unwrap();
        let follows = std::fs::read(dir.join("t.follows")).unwrap();
        let forced = Expected {
            force: true,
            ..Expected::default()
        };
        for two in [false, true] {
            let node = scratch(&format!("promote-half-swapped-{two}"));
            std::fs::create_dir_all(&node).unwrap();
            std::fs::write(node.join("t.follows"), &follows).unwrap();
            let reg = replicating(&node);
            let path = reg.path("t");
            let sides: &[&str] = match two {
                false => &["taking"],
                true => &["beside", "taking"],
            };
            for side in sides {
                std::fs::write(fennec_core::fs::beside(&path, side), &image).unwrap();
            }
            let promoted = reg.promote_as("t", &forced);
            if let Ok(t) = reg.get("t") {
                if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
                    f.halt();
                }
            }
            match two {
                false => {
                    promoted.unwrap_or_else(|Refused(s, why)| panic!("{s}: {why}"));
                    let t = reg.get("t").unwrap();
                    assert!(!t.read().history().following, "promoted");
                    assert_eq!(count_in(&t), Value::Int(1));
                    assert!(!fennec_core::fs::beside(&path, "taking").exists());
                }
                true => {
                    let Err(Refused(status, why)) = promoted else {
                        panic!("promoted beside two images")
                    };
                    assert_eq!(status, 500, "{why}");
                    for side in sides {
                        let at = fennec_core::fs::beside(&path, side);
                        assert!(why.contains(&at.display().to_string()), "{why}");
                        assert_eq!(std::fs::read(&at).unwrap(), image, ".{side}");
                    }
                    assert!(!path.exists(), "a file made");
                }
            }
            drop(reg);
            let _ = std::fs::remove_dir_all(node);
        }
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A promotion of a name this node never held -- a router's failover
    /// asks every node it knows -- answers 404 "no tenant" and leaves the
    /// node's directory as it found it, byte for byte. Its look beside the
    /// name gone took the tenant's lock to look (#782), and the lock file
    /// that made stayed, the node's line in it: one `<name>.fennec.lock` a
    /// name asked. A lock file there before it leaves as it was: a deleted
    /// tenant's, which the delete keeps, and one another holds with nothing
    /// at its name yet -- a shell's open the moment before it makes its
    /// file. Removed, a process that opened it before the removal and
    /// locked it after would hold a lock no later opener sees.
    #[test]
    fn a_promotion_of_a_name_never_held_leaves_no_lock_file() {
        let dir = scratch("promote-never-held");
        let reg = replicating(&dir);
        drop(reg.create("deleted").unwrap());
        reg.delete("deleted").unwrap();
        let held = fennec_abi::lock::hold(reg.path("held")).unwrap();
        let listed = || {
            let mut l: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    let bytes = std::fs::read(e.path()).unwrap();
                    (e.file_name(), String::from_utf8_lossy(&bytes).into_owned())
                })
                .collect();
            l.sort();
            l
        };
        let before = listed();
        for lock in ["deleted.fennec.lock", "held.fennec.lock"] {
            assert!(before.iter().any(|(n, _)| n == lock), "{lock} not there");
        }
        for name in ["ghost", "deleted", "held"] {
            let Err(Refused(status, why)) = reg.promote(name) else {
                panic!("`{name}` promoted")
            };
            assert_eq!(status, 404, "`{name}`: {why}");
            assert_eq!(listed(), before, "what a promotion of `{name}` left");
        }
        drop(held);
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An open that took a swap's image in made no file: where the sync a
    /// made file owes would have failed, the tenant opens, every write of
    /// the image there, nothing taken back. Asked of the open itself, as a
    /// create's look and its open are two steps a hand may come between.
    /// Judged by the `stat` before the open alone, the failed sync removed
    /// the image renamed in, every write of it gone.
    #[test]
    fn an_open_that_took_an_image_in_takes_nothing_back() {
        let dir = scratch("taken-in-kept");
        let reg = Tenants::new(&dir).unwrap();
        half_swapped(&reg, "acme");
        steps_taken();
        FAILS.with(|f| f.set(Some("file synced")));
        let opened = reg.open_file("acme", &reg.path("acme"));
        FAILS.with(|f| f.set(None));
        let t = opened.unwrap_or_else(|Refused(_, why)| panic!("{why}"));
        assert_eq!(count_in(&t), Value::Int(2));
        assert!(steps_taken().is_empty(), "a file made, or taken back");
        drop(t);
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A create or an install whose file the disk would not make durable
    /// is answered 500 and leaves no file: kept, it was a tenant no router
    /// placed and none could take back by its identity, met by every later
    /// create and install as there (409). The create's file is removed
    /// once its database let the lock go, under the lock taken again, so
    /// the name is free: made again, the tenant is there. Each fsync failed
    /// where it is made ([`FAILS`]), a node with replicas too.
    #[test]
    fn a_tenants_file_the_disk_would_not_keep_is_taken_back() {
        for replicated in [false, true] {
            let dir = scratch(&format!("taken-back-{replicated}"));
            let reg = Tenants::new(&dir).unwrap();
            let reg = match replicated {
                false => reg,
                true => reg.with_replication(Replicated {
                    token: "repl".into(),
                    buffer: 1 << 20,
                    upstream: None,
                    sync_on_write: true,
                }),
            };
            let image = {
                run(
                    &reg.create("source").unwrap(),
                    "create collection n (i int)",
                );
                reg.export("source").unwrap()
            };
            for (at, failing) in [("file synced", "made"), ("directory synced", "named")] {
                let what = format!("a create whose {at} failed, replicated {replicated}");
                steps_taken();
                FAILS.with(|f| f.set(Some(at)));
                let refused = reg.create(failing).map(|_| ());
                FAILS.with(|f| f.set(None));
                let Err(Refused(status, why)) = refused else {
                    panic!("{what}: answered");
                };
                assert_eq!(status, 500, "{what}: {why}");
                assert!(steps_taken().ends_with(&["taken back"]), "{what}");
                assert!(!reg.path(failing).exists(), "{what}: the file stayed");
                let identity = dir.join(format!("{failing}.instance"));
                assert!(!identity.exists(), "{what}: its identity stayed");
                assert!(reg.get(failing).is_err(), "{what}: the registry kept it");
                // The name free and its lock let go: made again, it is there.
                run(&reg.create(failing).unwrap(), "create collection n (i int)");
                assert_eq!(
                    steps_taken(),
                    ["file synced", "directory synced"],
                    "{what}: made again"
                );
            }
            let what = format!("an install whose directory sync failed, replicated {replicated}");
            FAILS.with(|f| f.set(Some("directory synced")));
            let refused = reg.import("installed", &image);
            FAILS.with(|f| f.set(None));
            assert!(
                matches!(refused, Err(Refused(500, _))),
                "{what}: {refused:?}"
            );
            assert_eq!(
                steps_taken(),
                ["image synced", "log forgotten", "renamed", "taken back"],
                "{what}"
            );
            assert!(!reg.path("installed").exists(), "{what}: the file stayed");
            reg.import("installed", &image).unwrap();
            run(&reg.get("installed").unwrap(), "put n {i: 1}");
            drop(reg);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn a_missing_tenant_leaves_nothing_in_the_registry() {
        let dir = scratch("missing");
        let reg = Tenants::new(&dir).unwrap();
        for i in 0..100 {
            let Err(Refused(status, _)) = reg.get(&format!("nope{i}")) else {
                panic!("a tenant that is not on disk opened");
            };
            assert_eq!(status, 404);
        }
        assert!(reg.registry().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// An open that takes long -- a large file without its graph -- holds
    /// up no other tenant: an open one is handed out while the slow open is
    /// held at a gate in its setup, for as long as the test keeps it there.
    /// The open slept 400 ms and the other tenant's `get` was bounded at
    /// 100 ms, which measured the machine as much as the registry: the
    /// sleep before it gave the slow open 50 ms to begin, and a get
    /// throttled for longer than that failed with no open in its way.
    #[test]
    fn a_slow_open_does_not_stall_other_tenants() {
        #[derive(Default)]
        struct Gate {
            armed: bool,
            entered: bool,
            released: bool,
        }
        let gate = Arc::new((Mutex::new(Gate::default()), std::sync::Condvar::new()));
        let dir = scratch("slow");
        let g = Arc::clone(&gate);
        let reg = Arc::new(Tenants::new(&dir).unwrap().with_setup(move |_| {
            let (m, cv) = &*g;
            let mut s = m.lock().unwrap();
            if s.armed {
                s.entered = true;
                cv.notify_all();
                while !s.released {
                    s = cv.wait(s).unwrap();
                }
            }
            Ok(())
        }));
        reg.create("fast").unwrap();
        reg.create("slow").unwrap();
        assert_eq!(reg.close_idle(Duration::ZERO), 1 + 1);
        drop(reg.get("fast").unwrap());

        // The next open is held in its setup until released.
        gate.0.lock().unwrap().armed = true;
        let opener = Arc::clone(&reg);
        let slow = std::thread::spawn(move || opener.get("slow").map(|_| ()));
        {
            let (m, cv) = &*gate;
            let (_s, waited) = cv
                .wait_timeout_while(m.lock().unwrap(), Duration::from_secs(30), |s| !s.entered)
                .unwrap();
            assert!(!waited.timed_out(), "the slow open never reached its setup");
        }
        // Asked on a thread of its own: a get that waited for the held
        // open would wait for good, and is seen not answering instead.
        let (tx, rx) = std::sync::mpsc::channel();
        let asker = Arc::clone(&reg);
        std::thread::spawn(move || {
            let _ = tx.send(asker.get("fast").map(|_| ()));
        });
        let fast = rx.recv_timeout(Duration::from_secs(30));
        // Let go only now, whatever the answer: a failure leaves no thread
        // held behind it.
        {
            let (m, cv) = &*gate;
            m.lock().unwrap().released = true;
            cv.notify_all();
        }
        assert!(
            matches!(fast, Ok(Ok(()))),
            "an open tenant waited for another one's open: {fast:?}"
        );
        slow.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn closing_and_reopening_under_load_loses_nothing() {
        // Writers and a closer racing: a second instance of the file would
        // show up as lost or duplicated documents. A tenant some writer
        // holds is not idle, and four writers back to back left the closer
        // no moment with none of them holding it -- under load it closed
        // nothing at all -- so the writers also stop together now and then,
        // and the tenant is closed there before all four open it again at
        // once. The closer races them beside that, whenever it gets a turn.
        const ROUNDS: usize = 4;
        let dir = scratch("race");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        run(
            &reg.create("t").unwrap(),
            "create collection n (w int, i int)",
        );

        let stop = Arc::new(AtomicBool::new(false));
        let closer = {
            let (reg, stop) = (Arc::clone(&reg), Arc::clone(&stop));
            std::thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    reg.close_idle(Duration::ZERO);
                }
            })
        };
        let parked = Arc::new(std::sync::Barrier::new(4));
        let writers: Vec<_> = (0..4)
            .map(|w| {
                let (reg, parked) = (Arc::clone(&reg), Arc::clone(&parked));
                std::thread::spawn(move || {
                    for round in 0..ROUNDS {
                        for i in 0..50 {
                            let t = reg.get("t").unwrap();
                            run(&t, &format!("put n {{w: {w}, i: {}}}", round * 50 + i));
                        }
                        // None of the four holds the tenant now: it closes,
                        // here or in the closer, whose look may hold it a
                        // moment longer.
                        if parked.wait().is_leader() {
                            while !reg.with_slot("t", |held| {
                                reg.close(held);
                                matches!(held, Held::Closed)
                            }) {}
                        }
                        parked.wait();
                    }
                })
            })
            .collect();
        for w in writers {
            w.join().unwrap();
        }
        stop.store(true, Ordering::SeqCst);
        closer.join().unwrap();

        reg.close_idle(Duration::ZERO);
        let db = fennec_core::fs::open(dir.join("t.fennec")).unwrap();
        let stmt = fennec_ql::parse_one("get n count").unwrap();
        let Ok(Response::Rows(rs)) = db.query(&stmt, &[]) else {
            panic!("count")
        };
        assert_eq!(rs.rows[0].values[0], Value::Int(800));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tenant's run as its node settles it at each open
    /// (`Tenants::settle_run`): an idle close's drop ends its file with a
    /// close's mark, so the reopen keeps its history; a file a crash left,
    /// a write past its last mark, forks it where it came back, so a
    /// change stream resumed past that change is seeded again.
    #[test]
    fn a_tenant_forks_its_history_only_where_its_file_did_not_stop_clean() {
        let dir = scratch("run");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        run(&reg.create("t").unwrap(), "create collection n (i int)");
        run(&reg.get("t").unwrap(), "put n {i: 1}");
        reg.close_idle(Duration::ZERO);
        let t = reg.get("t").unwrap();
        assert!(
            t.db.read().unwrap().history().lineage.is_empty(),
            "an idle close and a reopen forked"
        );
        drop(t);
        reg.close_idle(Duration::ZERO);
        // Killed after a write: no close's mark after it.
        {
            let mut db = fennec_core::fs::open(dir.join("t.fennec")).unwrap();
            db.execute(&fennec_ql::parse_one("put n {i: 2}").unwrap())
                .unwrap();
            db.write_out().unwrap();
            std::mem::forget(db);
        }
        let t = reg.get("t").unwrap();
        let g = t.db.read().unwrap();
        assert_eq!(
            g.history().lineage,
            vec![(g.history().current(), g.change_seq())],
            "a file a crash left kept its history"
        );
        drop(g);
        drop(t);
        reg.close_idle(Duration::ZERO);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tenant's file a crash left, made to follow -- a rejoining node's,
    /// a standby copy -- follows the lineage as its file held it, not the
    /// history its open forked where the file did not stop clean
    /// (`Database::history_found`): a fork no primary holds, which would
    /// have cost the copy a whole image.
    #[test]
    fn a_file_a_crash_left_follows_the_lineage_it_held() {
        let dir = scratch("follow-unclean");
        let reg = replicating(&dir);
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        let held = t.db.read().unwrap().history().lineage.clone();
        drop(t);
        reg.close_idle(Duration::ZERO);
        // Killed after a write: no close's mark after it.
        {
            let mut db = fennec_core::fs::open(dir.join("t.fennec")).unwrap();
            db.execute(&fennec_ql::parse_one("put n {i: 2}").unwrap())
                .unwrap();
            db.write_out().unwrap();
            std::mem::forget(db);
        }
        reg.follow("t", Some("http://127.0.0.1:9")).unwrap();
        let t = reg.get("t").unwrap();
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        let h = t.db.read().unwrap().history().clone();
        assert!(h.following, "{h:?}");
        assert_eq!(h.lineage, held, "the copy follows a fork its open made");
        drop(t);
        reg.close_idle(Duration::ZERO);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A replicated tenant's bytes on disk count the times kept beside its
    /// file, by the blocks they hold.
    #[cfg(all(unix, target_pointer_width = "64"))]
    #[test]
    fn a_tenants_disk_counts_the_times_beside_it() {
        let dir = scratch("disk-times");
        let reg = replicating(&dir);
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        let times = std::fs::metadata(dir.join("t.fennec.times")).unwrap();
        let held = std::os::unix::fs::MetadataExt::blocks(&times) * 512;
        assert!(held > 0 && held < times.len(), "{held} of {}", times.len());
        let files: u64 = ["t.fennec", "t.fennec.sync"]
            .iter()
            .filter_map(|f| std::fs::metadata(dir.join(f)).ok())
            .map(|m| m.len())
            .sum();
        assert_eq!(reg.disk("t"), files + held);
        drop(t);
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_closed_tenant_with_a_sync_log_has_no_place_read() {
        let dir = scratch("peek");
        let reg = Tenants::new(&dir).unwrap().with_replication(Replicated {
            token: "r".into(),
            buffer: 1 << 20,
            upstream: None,
            sync_on_write: true,
        });
        run(&reg.create("t").unwrap(), "create collection n (i int)");
        assert_eq!(reg.close_idle(Duration::ZERO), 1);
        let (seq, _) = reg.peek("t").unwrap().expect("a closed tenant read");
        assert_eq!(seq, 1);
        // A log a power loss left beside it: its durable writes are in the
        // log, not yet in the file, so the file's change says nothing.
        std::fs::write(
            fennec_core::fs::beside(&dir.join("t.fennec"), "sync"),
            b"FENECSYN durable writes the file lacks",
        )
        .unwrap();
        assert!(reg.peek("t").unwrap().is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    pub(super) fn replicating(dir: &Path) -> Tenants {
        Tenants::new(dir).unwrap().with_replication(Replicated {
            token: "r".into(),
            buffer: 1 << 20,
            upstream: None,
            sync_on_write: true,
        })
    }

    /// A tenant closed with a graph keeps it by appending it
    /// (`Database::keep_graphs`) where a checkpoint rewrote its file as an
    /// image: the file still holds its first write as a record of its tail,
    /// which a copy or an archive behind the close is sent from there, and
    /// the open after restores the graph with nothing to link.
    #[test]
    fn a_tenant_closed_with_a_graph_keeps_the_records_of_its_file() {
        let dir = scratch("graph-close");
        let reg = replicating(&dir);
        let t = reg.create("t").unwrap();
        run(&t, "create collection d (v vector<4> @hnsw(cosine))");
        for i in 0..20 {
            run(&t, &format!("put d {{v: [{i}, 1, 0.5, {}]}}", i % 3));
        }
        drop(t);
        // Waited for, as `half_swapped` does: a linking slice or a warm-up
        // holds the database a few milliseconds past a write.
        let until = Instant::now() + Duration::from_secs(30);
        while reg.open_tenants().iter().any(|t| t.name == "t") {
            reg.close_idle(Duration::ZERO);
            assert!(Instant::now() < until, "the tenant was never closed");
            std::thread::yield_now();
        }
        let bytes = std::fs::read(reg.path("t")).unwrap();
        assert!(
            fennec_core::engine::tail_find(&bytes, 1).unwrap().is_some(),
            "the close rewrote the file: its first write is no record of it"
        );
        let t = reg.get("t").unwrap();
        assert_eq!(t.db.read().unwrap().unlinked(), 0);
        drop(t);
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tenant whose database something beside the queries holds -- a
    /// compact or a warm-up for its whole run, as `link::compact` and
    /// `warm` hold it -- is not closed when idle: closed, the database
    /// outlived it with the file's lock, and each request's open waited
    /// `RELEASE_WAIT` for it, then answered 500. Answered from the instance
    /// still open, and closed once let go.
    #[test]
    fn a_tenant_whose_database_is_in_use_is_not_closed() {
        let dir = scratch("in-use");
        let reg = Tenants::new(&dir).unwrap();
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        let compacting = Arc::clone(&t.db);
        drop(t);
        assert_eq!(reg.close_idle(Duration::ZERO), 0);
        let again = reg.get("t").unwrap();
        assert!(Arc::ptr_eq(&again.db, &compacting), "opened again");
        drop(again);
        drop(compacting);
        assert_eq!(reg.close_idle(Duration::ZERO), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A follow lets the tenant go and opens its file again, while a thread
    /// beside the queries -- a linking slice, the graph keeper's append, a
    /// compact -- still holds the database, and with it the file's lock:
    /// the open waits for it, held here at a gate until the open is seen
    /// waiting (`lock::waiting_for`), and goes on once it lets go, rather
    /// than answer 500 or open a second database over the file. Nothing of
    /// the file changes before then: put away as the tenant went, its
    /// identity was gone for as long as the wait, a node killed meanwhile
    /// leaving a file of none, and beside the swap a compact makes there.
    #[test]
    fn a_reopen_waits_for_what_still_holds_the_database() {
        let dir = scratch("reopen");
        let reg = Arc::new(replicating(&dir));
        let (t, _) = reg.create_as("t", Some(0xa1)).unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        let (open_gate, gate) = std::sync::mpsc::channel::<()>();
        let holder = {
            let db = Arc::clone(&t.db);
            std::thread::spawn(move || {
                gate.recv().unwrap();
                let compact = fennec_ql::parse_one("compact").unwrap();
                db.write().unwrap().execute(&compact).unwrap();
                drop(db);
            })
        };
        drop(t);
        let follow = {
            let reg = Arc::clone(&reg);
            let (url, new) = (Some("http://127.0.0.1:9"), Some(0xb2));
            std::thread::spawn(move || {
                let named: Option<&[u64]> = Some(&[0xa1]);
                reg.follow_as("t", url, None, new, named, false)
            })
        };
        let path = dir.join("t.fennec");
        while !fennec_abi::lock::waiting_for(&path) {
            if follow.is_finished() {
                panic!("not waited for: {:?}", follow.join().unwrap());
            }
            std::thread::yield_now();
        }
        let killed = killed(&dir, "reopen-killed");
        assert_eq!(replicating(&killed).instance("t"), Some(0xa1), "killed");
        open_gate.send(()).unwrap();
        holder.join().unwrap();
        assert_eq!(follow.join().unwrap().unwrap(), Some(0xb2));
        assert_eq!(reg.instance("t"), Some(0xb2));
        let _ = std::fs::remove_dir_all(killed);
        let t = reg.get("t").unwrap();
        assert!(t.read().history().following);
        let stmt = fennec_ql::parse_one("get n count").unwrap();
        let Ok(Response::Rows(rs)) = t.read().query(&stmt, &[]) else {
            panic!("count")
        };
        assert_eq!(rs.rows[0].values[0], Value::Int(1));
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// `dir` as a node killed now leaves it: the same files by a second name
    /// each, since a copy is another file to an identity, but for the locks,
    /// which go with their process.
    pub(super) fn killed(dir: &Path, tag: &str) -> PathBuf {
        let left = scratch(tag);
        std::fs::create_dir_all(&left).unwrap();
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            if !e.path().to_string_lossy().ends_with(".lock") {
                std::fs::hard_link(e.path(), left.join(e.file_name())).unwrap();
            }
        }
        left
    }

    /// A file told to follow carries, killed anywhere on the way, the
    /// identity it had or the one the follow gives it -- both of which the
    /// router proposing it noted, a follow over it naming either -- and one
    /// just made the one proposed: a file made (a `PUT`), the same made to
    /// follow, that copy told to follow another node, and told so again,
    /// each asked of a node started over the files as they are at each step.
    /// Put away first and given once the file was open again, the copy of a
    /// node killed in the follow's fsyncs carried none, and was an
    /// operator's to remove (14 of 14 follows cut, and 3 of 3 `PUT`s). The
    /// one step without, between two renames, is an old primary's, or a
    /// file's just made.
    #[test]
    fn a_file_keeps_an_identity_wherever_its_follow_is_killed() {
        let dir = scratch("follow-cut");
        let reg = replicating(&dir);
        type Cut = Vec<(&'static str, Option<u64>)>;
        // What `what` answers, and what the file carries at each step.
        let cut = |what: &dyn Fn() -> Option<u64>| -> (Option<u64>, Cut) {
            let steps: std::rc::Rc<std::cell::RefCell<Cut>> = Default::default();
            let (from, noted) = (dir.clone(), std::rc::Rc::clone(&steps));
            let note = move |step| {
                let left = killed(&from, "follow-cut-killed");
                let carried = replicating(&left).instance("t");
                noted.borrow_mut().push((step, carried));
                let _ = std::fs::remove_dir_all(left);
            };
            AT.with(|at| *at.borrow_mut() = Some(Box::new(note)));
            let answered = what();
            AT.with(|at| *at.borrow_mut() = None);
            (answered, steps.take())
        };
        let follow = |port: u16, had: u64, new: u64| {
            let url = format!("http://127.0.0.1:{port}");
            reg.follow_as("t", Some(&url), None, Some(new), Some(&[had]), false)
                .unwrap()
        };
        let (made, first, second, third) = (0xa1, 0xb2, 0xc3, 0xd4);
        let put = || reg.create_as("t", Some(made)).unwrap().1;
        let steps = [
            ("file synced", Some(made)),
            ("directory synced", Some(made)),
        ];
        assert_eq!(cut(&put), (Some(made), steps.to_vec()));
        let steps = [
            ("follows written", Some(made)),
            ("identity turned", None),
            ("follows renamed", Some(first)),
            ("made to follow", Some(first)),
        ];
        let told = cut(&|| follow(9, made, first));
        assert_eq!(told, (Some(first), steps.to_vec()));
        for (port, had, new) in [(10, first, second), (10, second, third)] {
            let steps = [
                ("follows written", Some(had)),
                ("identity turned", Some(new)),
                ("follows renamed", Some(new)),
            ];
            let told = cut(&|| follow(port, had, new));
            assert_eq!(told, (Some(new), steps.to_vec()), "a copy's, at {port}");
        }
        for (_, follower) in reg.followers() {
            follower.halt();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A follow that fails leaves the file the identity it had where it had
    /// changed nothing, so the router's next try is over the same file, and
    /// none once the file was told to follow and did not open: what keeps it
    /// from opening is an operator's to see, never a reclaim's to take.
    #[test]
    fn a_follow_that_fails_leaves_the_identity_it_found_or_none() {
        let dir = scratch("follow-fails");
        let reg = replicating(&dir);
        for (step, left) in [("follows written", Some(0xa1)), ("made to follow", None)] {
            let name = step.replace(' ', "-");
            drop(reg.create_as(&name, Some(0xa1)).unwrap());
            FAILS.with(|f| f.set(Some(step)));
            let url = Some("http://127.0.0.1:9");
            let told = reg.follow_as(&name, url, None, Some(0xb2), Some(&[0xa1]), false);
            FAILS.with(|f| f.set(None));
            assert!(
                matches!(&told, Err(Kept::Refused(Refused(500, _)))),
                "{step}: {told:?}"
            );
            assert_eq!(reg.instance(&name), left, "{step}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A take-back waits for whatever still holds the database before it
    /// judges the file's identity again: a compact between its note of an
    /// image and its rename had the note dropped by the take-back's close,
    /// and the file the rename then left was no one's.
    #[test]
    fn a_take_back_judges_the_file_once_a_swap_beside_it_ended() {
        let dir = scratch("take-back-swap");
        let reg = Arc::new(replicating(&dir));
        let (t, _) = reg.create_as("t", Some(0xa1)).unwrap();
        run(&t, "create collection n (i int)");
        let (db, bound) = (Arc::clone(&t.db), Arc::clone(&t.bound));
        db.write().unwrap().sync().unwrap();
        drop(t);
        let path = reg.path("t");
        let image = fennec_core::fs::beside(&path, "beside");
        std::fs::copy(&path, &image).unwrap();
        instance::swapping(&mut bound.lock().unwrap(), &path, &image);
        let taking = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.reclaim("t", &[0xa1]))
        };
        while !fennec_abi::lock::waiting_for(&path) {
            if taking.is_finished() {
                panic!("not waited for: {:?}", taking.join().unwrap());
            }
            std::thread::yield_now();
        }
        let noted = std::fs::read_to_string(dir.join("t.instance")).unwrap();
        assert_eq!(noted.lines().count(), 2, "the swap's note dropped: {noted}");
        std::fs::rename(&image, &path).unwrap();
        drop(db);
        assert!(matches!(taking.join().unwrap(), Ok(true)));
        assert!(!path.exists() && !dir.join("t.instance").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A hook set while an image is about to be renamed over the tenant's
    /// file is the file's on either side of the rename: the set names the
    /// image the swap was told of though it told no set of it, there being
    /// none, and the swap waits for a change under way. Bound to the file
    /// as it stood alone, a node killed after the rename lost the set its
    /// `PUT` had answered for.
    #[test]
    fn a_hook_set_beside_a_swap_is_the_files_after_it() {
        let dir = scratch("hook-swap");
        let reg = Tenants::new(&dir).unwrap();
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        t.db.write().unwrap().sync().unwrap();
        let path = reg.path("t");
        let image = fennec_core::fs::beside(&path, "beside");
        std::fs::copy(&path, &image).unwrap();
        instance::swapping(&mut t.bound(), &path, &image);
        let put = |hook: &str| {
            let body = br#"{"scheme":"stripe","secrets":["whsec_beside_a_swap_of_its_own"]}"#;
            reg.with_hooks("t", true, &mut |s, open| {
                assert!(t.bound.try_lock().is_err(), "a swap waits for it");
                s.put_hook("t", hook, body, open).map(|v| v.to_string())
            })
            .unwrap();
            reg.hooks().version("t")
        };
        let set = put("stripe");
        let started = || {
            let sidecar = dir.join("t.hooks");
            let was = std::fs::read(&sidecar).unwrap();
            let held = crate::tenant_hooks::Store::open(&dir).unwrap().version("t");
            std::fs::write(&sidecar, was).unwrap();
            held
        };
        assert_eq!(started(), set, "killed before the rename");
        std::fs::rename(&image, &path).unwrap();
        assert_eq!(started(), set, "killed after it");
        // One set after it names the file it left alone.
        let set = put("orders");
        let text = std::fs::read_to_string(dir.join("t.hooks")).unwrap();
        assert_eq!(text.lines().next().unwrap().split(' ').count(), 4, "{text}");
        assert_eq!(started(), set);
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A follow is answered once the file says it follows. A node killed
    /// right after -- its copy waiting on the primary's image over a slow
    /// link, nothing written since -- opens it again as a replica's file.
    /// Left in the sink's buffer, the record making it one went with the
    /// process: the restart opened the old primary's file as a primary's,
    /// with no follower and nothing in the log, and the copy the router
    /// counted on never caught up (`make chaos`'s catch-up fault, five runs
    /// on 2026-11-13: docs/design/replication.md).
    #[test]
    fn a_follow_answered_has_its_file_say_it_follows() {
        let dir = scratch("follow-kill");
        let reg = replicating(&dir);
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        drop(t);
        reg.follow("t", Some("http://127.0.0.1:9")).unwrap();
        // What a kill leaves: the file as the system holds it -- what this
        // process wrote, not what it kept to write -- and the record beside.
        let killed = scratch("follow-killed");
        std::fs::create_dir_all(&killed).unwrap();
        for f in ["t.fennec", "t.follows"] {
            std::fs::copy(dir.join(f), killed.join(f)).unwrap();
        }
        let restarted = replicating(&killed);
        let following = restarted.get("t").unwrap().read().history().following;
        for r in [&reg, &restarted] {
            let t = r.get("t").unwrap();
            if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
                f.halt();
            }
        }
        assert!(
            following,
            "the restart opened the old primary's file as a primary's"
        );
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(killed);
    }

    /// A deleted tenant's file -- a move's source's too, deleted after the
    /// flip -- is let go of in steps once its database is gone
    /// (`fennec_core::fs::remove_in_steps`): removed whole, on a disk
    /// mounted with `discard` it held every other tenant's reads and
    /// fsyncs behind its discards. Asked through a watch on the file made
    /// while it still has its name (`fennec_core::fs::ReleaseWatch`), never
    /// by its inode number, which is the next file's once it is closed: a
    /// delete that hands nothing over fails at once.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_deleted_tenants_file_is_let_go_of_in_steps() {
        fennec_core::fs::release_in(Some(256 << 10), Some(Duration::from_millis(1)));
        let dir = scratch("delete-steps");
        let reg = Tenants::new(&dir).unwrap();
        let t = reg.create("t").unwrap();
        run(&t, "create collection c (body text)");
        let row = format!("{{body: \"{}\"}}", "b".repeat(1000));
        let rows = vec![row; 100].join(", ");
        for _ in 0..20 {
            run(&t, &format!("put c [{rows}]"));
        }
        drop(t);
        let file = std::fs::metadata(dir.join("t.fennec")).unwrap();
        let watch = fennec_core::fs::ReleaseWatch::of(&file);
        reg.delete("t").unwrap();
        // A build without debug assertions keeps no watch.
        let Some(w) = watch else {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        };
        // Off the list (overlayfs, tmpfs), removed as it was: never taken.
        let steps = fennec_core::fs::release_steps_on(&std::fs::File::open(&dir).unwrap());
        assert_eq!(w.handed(), steps, "handed over to be let go of in steps");
        if !steps {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let end = Instant::now() + Duration::from_secs(60);
        while w.released().is_none() {
            assert!(Instant::now() < end, "handed over, never let go of");
            std::thread::sleep(Duration::from_millis(1));
        }
        let (steps, _) = w.released().unwrap();
        assert!(steps > 4, "{steps} steps");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A delete is a departure only on a node that replicates its tenants,
    /// where an archiver can ask when one went: elsewhere the names were
    /// kept for nothing.
    #[test]
    fn departures_are_kept_where_an_archiver_can_ask() {
        let dir = scratch("departed");
        let reg = replicating(&dir);
        drop(reg.create("t").unwrap());
        reg.delete("t").unwrap();
        assert!(reg.departed("t").is_some());
        let plain = Tenants::new(dir.join("plain")).unwrap();
        drop(plain.create("t").unwrap());
        plain.delete("t").unwrap();
        assert!(plain.departed("t").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A delete whose file could not be removed is no departure: noted as
    /// one, the archive said the tenant went and came back 62 ms later, and
    /// a restore to a moment between left out a tenant that never left.
    /// Failed on a Unix by the directory's mode 0555; on Windows, where a
    /// directory's read-only attribute keeps no file in it, by a handle on
    /// the file that does not share its deletion -- an indexer's, a backup
    /// agent's.
    #[test]
    fn a_delete_that_fails_is_no_departure() {
        let dir = scratch("delete-fails");
        let reg = replicating(&dir);
        drop(reg.create("t").unwrap());
        #[cfg(unix)]
        let mode = |m| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m))
        };
        #[cfg(unix)]
        mode(0o555).unwrap();
        // FILE_SHARE_READ | FILE_SHARE_WRITE: the tenant's own handles
        // write, and a removal asks a share of deletion.
        #[cfg(windows)]
        let held = std::os::windows::fs::OpenOptionsExt::share_mode(
            std::fs::OpenOptions::new().read(true),
            1 | 2,
        )
        .open(dir.join("t.fennec"))
        .unwrap();
        let deleted = reg.delete("t");
        #[cfg(unix)]
        mode(0o755).unwrap();
        #[cfg(windows)]
        {
            drop(held);
            assert!(deleted.is_err(), "removed under a handle not sharing it");
        }
        // Run as root, the directory refuses nothing: no failure to hold.
        if deleted.is_err() {
            assert!(dir.join("t.fennec").exists());
            assert_eq!(reg.departed("t"), None);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn names_are_file_safe() {
        assert!(check_name("acme").is_ok());
        assert!(check_name("a-b_9").is_ok());
        assert!(check_name("").is_err());
        assert!(check_name("..").is_err());
        assert!(check_name("a/b").is_err());
        assert!(check_name("Acme").is_err());
        assert!(check_name(&"a".repeat(MAX_NAME + 1)).is_err());
    }

    /// A device's name is refused as a tenant's on every system, the rule
    /// in any case and with any extension, as Windows reads one; a name
    /// that only begins or ends like one is a tenant's. A region and a zone
    /// name no file, and keep the shape alone.
    #[test]
    fn a_device_s_name_is_no_tenant_s() {
        let mut devices = vec!["con", "prn", "aux", "nul"];
        let numbered: Vec<String> = ["com", "lpt"]
            .iter()
            .flat_map(|p| (1..=9).map(move |n| format!("{p}{n}")))
            .collect();
        devices.extend(numbered.iter().map(String::as_str));
        assert_eq!(devices.len(), 22);
        // A bit each, which the log says each device once by.
        let bits = devices.iter().fold(0u32, |all, d| {
            let bit = device(d);
            assert!(bit.count_ones() == 1 && all & bit == 0, "{d}");
            all | bit
        });
        assert_eq!(bits.count_ones(), 22);
        for d in &devices {
            let refused = check_name(d).unwrap_err();
            assert_eq!(refused.0, 400);
            assert!(
                refused.1.contains("a device's name on Windows"),
                "{}",
                refused.1
            );
            assert!(shaped(d), "{d}");
            for spelled in [
                d.to_uppercase(),
                format!("{d}.fennec"),
                format!("{d}.tar.gz"),
            ] {
                assert!(a_device(&spelled), "{spelled}");
                assert!(check_name(&spelled).is_err(), "{spelled}");
            }
        }
        for tenant in [
            "console",
            "conf",
            "co",
            "nul-1",
            "auxiliary",
            "prn_",
            "com",
            "com0",
            "com10",
            "lpt0",
            "lpt10",
            "lptx",
            "acom1",
            "con1",
            "xnul",
        ] {
            assert!(!a_device(tenant), "{tenant}");
            assert!(check_name(tenant).is_ok(), "{tenant}");
        }
        assert!(!a_device("") && !a_device("."));
        for not in [
            "co",
            "con1.x",
            "co.n",
            "comx",
            "com1x",
            "xcon",
            "c",
            "nul\u{0}x",
        ] {
            assert!(!a_device(not), "{not:?}");
        }
        assert!(a_device("con.") && a_device("NUL.tar.gz") && a_device("Lpt9"));
        // Ended as Windows ends a name: at a NUL, and a space trimmed.
        assert!(a_device("con\u{0}") && a_device("Aux ") && a_device("prn\u{0}.x"));
    }

    /// A tenant a node on a Unix took before the rule -- `con.fennec` --
    /// is passed over by the listings, said, and refused as a request's;
    /// the tenants beside it are listed still. Made on a Unix alone: a
    /// Windows before 11 opens the console for it.
    #[cfg(unix)]
    #[test]
    fn a_device_s_file_from_before_the_rule_is_passed_over() {
        let dir = scratch("device-file");
        let reg = Tenants::new(&dir).unwrap();
        drop(reg.create("acme").unwrap());
        std::fs::write(dir.join("con.fennec"), b"").unwrap();
        for _ in 0..2 {
            assert_eq!(reg.names(), ["acme"]);
        }
        assert!(listed("acme", &dir, "acme.fennec"));
        assert!(!listed("con", &dir, "con.fennec") && !listed("con", &dir, "con.hooks"));
        assert!(!listed("Acme", &dir, "Acme.fennec"));
        assert_eq!(reg.get("con").map(|_| ()).unwrap_err().0, 400);
        assert!(dir.join("con.fennec").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What Windows makes of a device's name, printed for the design to
    /// say (docs/design/windows.md, 7b): the full path a name in a node's
    /// directory and the name alone are read as -- `\\.\CON` where the
    /// system takes it for the device -- and whether an open of the first
    /// made a file. The refusal does not rest on it: it holds on every
    /// system so a directory restores on any Windows, and a name alone is
    /// the device on every one, `nul` asserted so.
    // `GetFullPathNameW`: what Windows makes of a name.
    #[allow(unsafe_code)]
    #[cfg(windows)]
    #[test]
    fn what_windows_makes_of_a_device_s_name() {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFullPathNameW(name: *const u16, len: u32, buf: *mut u16, part: *mut u16) -> u32;
        }
        let full = |name: &std::ffi::OsStr| {
            use std::os::windows::ffi::OsStrExt;
            let wide: Vec<u16> = name.encode_wide().chain([0]).collect();
            let mut buf = vec![0u16; 1024];
            // SAFETY: a NUL-ended name and a buffer of 1 024 units.
            let n = unsafe {
                GetFullPathNameW(wide.as_ptr(), 1024, buf.as_mut_ptr(), std::ptr::null_mut())
            };
            String::from_utf16_lossy(&buf[..n as usize])
        };
        let dir = scratch("devices");
        std::fs::create_dir_all(&dir).unwrap();
        let names: Vec<String> = ["con", "prn", "aux", "nul"]
            .iter()
            .map(|s| s.to_string())
            .chain(
                ["com", "lpt"]
                    .iter()
                    .flat_map(|p| (1..=9).map(move |n| format!("{p}{n}"))),
            )
            .collect();
        let listed = |name: &str| {
            std::fs::read_dir(&dir)
                .unwrap()
                .any(|e| e.unwrap().file_name().eq_ignore_ascii_case(name))
        };
        let mut said = Vec::new();
        for name in &names {
            for form in [name.clone(), format!("{name}.fennec")] {
                let at = dir.join(&form);
                let opened = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(&at);
                let file = listed(&form);
                said.push(format!(
                    "{form}: in a directory {} -- {}; alone {}",
                    full(at.as_os_str()),
                    match (&opened, file) {
                        (_, true) => "a file".to_string(),
                        (Ok(_), false) => "opened, no file".to_string(),
                        (Err(e), false) => format!("refused, no file ({e})"),
                    },
                    full(form.as_ref()),
                ));
                drop(opened);
                if file {
                    std::fs::remove_file(&at).unwrap();
                }
            }
        }
        println!("a device's name on this Windows:\n{}", said.join("\n"));
        assert!(
            full("nul".as_ref()).eq_ignore_ascii_case(r"\\.\nul"),
            "{said:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A registry of `--sync <ms>`'s kind: no write synced as it is
    /// answered, each tenant's feed marking what an fsync covered -- what
    /// `/_changes` hands over as on disk.
    fn synced_later(dir: &Path) -> Tenants {
        Tenants::new(dir).unwrap().with_replication(Replicated {
            token: "r".into(),
            buffer: 1 << 20,
            upstream: None,
            sync_on_write: false,
        })
    }

    /// Whether every write `t` took is on disk, as its feed says.
    fn on_disk(t: &Tenant) -> bool {
        let feed = t.repl.as_ref().and_then(|r| r.feed()).unwrap();
        feed.durable() >= feed.seq()
    }

    /// Waits for `what` to hold, up to 30 s: what must happen, bounded.
    fn until(what: &str, ok: &dyn Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        while !ok() {
            assert!(Instant::now() < end, "never {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// `--sync <ms>` syncs each of a node's tenants on a thread of its own
    /// (`Tenants::sync_each`): one whose fsync is slow -- held here between
    /// its flush and its fsync, as a disk slow for it alone would hold it --
    /// keeps none of the others' writes off the disk. Synced one after
    /// another, as the node's pass synced them, each waited for every sync
    /// before it, and the power-cut rig handed a write over 772 ms after
    /// its answer (run 43696612848). A tick passes the held one over, its
    /// sync under way, and its writes are down once it is let go.
    #[test]
    fn a_tenant_slow_to_sync_holds_none_of_the_others() {
        let dir = scratch("slow-sync");
        let reg = synced_later(&dir);
        // Names of this test's own: the hold is the process's.
        let names = [
            "slow-sync-held",
            "slow-sync-a",
            "slow-sync-b",
            "slow-sync-c",
        ];
        let ts: Vec<_> = names.iter().map(|n| reg.create(n).unwrap()).collect();
        for t in &ts {
            run(t, "create collection n (i int)");
        }
        reg.sync_dirty();
        assert!(ts.iter().all(|t| on_disk(t)));
        let held = &ts[0];
        let others = &ts[1..];
        let before = Arc::strong_count(held);
        syncs::held::hold(names[0]);
        run(held, "put n {i: 0}");
        reg.sync_each();
        assert!(
            syncs::held::waiting(names[0], Duration::from_secs(30)),
            "the held tenant's sync never came to its fsync"
        );
        for t in others {
            run(t, "put n {i: 1}");
        }
        reg.sync_each();
        until("the others' writes on disk beside a sync held", &|| {
            others.iter().all(|t| on_disk(t))
        });
        assert!(!on_disk(held), "the held tenant's write was on disk");
        // Written again while its sync runs, it is passed over: one sync of
        // it under way, its thread's hold on it alone.
        run(held, "put n {i: 2}");
        reg.sync_each();
        assert_eq!(Arc::strong_count(held), before + 1);
        syncs::held::release(names[0]);
        until("the held tenant's writes on disk once let go", &|| {
            reg.sync_each();
            on_disk(held)
        });
        drop(ts);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tenant whose write lock a writer holds -- a spill landing, a long
    /// block -- holds none of the others' syncs either: the tick hands it
    /// over unlooked at, and its thread waits for the lock. The pass looked
    /// at each tenant under its read lock, and waited a writer out before
    /// it looked at the next.
    #[test]
    fn a_tenant_whose_writer_holds_its_lock_holds_none_of_the_others() {
        let dir = scratch("held-lock");
        let reg = synced_later(&dir);
        let ts: Vec<_> = ["busy", "a", "b"]
            .iter()
            .map(|n| reg.create(n).unwrap())
            .collect();
        for t in &ts {
            run(t, "create collection n (i int)");
        }
        reg.sync_dirty();
        for t in &ts {
            run(t, "put n {i: 1}");
        }
        let (busy, others) = (&ts[0], &ts[1..]);
        let writing = busy.db.write().unwrap();
        reg.sync_each();
        until("the others' writes on disk beside a writer's lock", &|| {
            others.iter().all(|t| on_disk(t))
        });
        assert!(!on_disk(busy), "synced under a writer's lock");
        drop(writing);
        until(
            "the busy tenant's write on disk once its lock was let go",
            &|| on_disk(busy),
        );
        drop(ts);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A request on its way to `name`, holding its slot as every request
    /// naming a tenant does (`with_slot`, `get`'s look) until it is let go
    /// ([`Holding::let_go`]): answered once the slot is held.
    fn a_request_holding(reg: &Arc<Tenants>, name: &str) -> Holding {
        let (holding, held) = std::sync::mpsc::channel();
        let (go_on, told) = std::sync::mpsc::channel::<()>();
        let (reg, name) = (Arc::clone(reg), name.to_string());
        let request = std::thread::spawn(move || {
            reg.with_slot(&name, |_| {
                holding.send(()).unwrap();
                let _ = told.recv();
            })
        });
        held.recv().unwrap();
        Holding { go_on, request }
    }

    struct Holding {
        go_on: std::sync::mpsc::Sender<()>,
        request: std::thread::JoinHandle<()>,
    }

    impl Holding {
        /// The request goes on, and its slot is let go as it returns.
        fn let_go(self) {
            drop(self.go_on);
            self.request.join().unwrap();
        }
    }

    /// A tick passed over a tenant whose slot a request held as it looked
    /// -- for a moment, on the request's way in -- with its writes waiting:
    /// the power-cut rig's node synced a tenant a tick or two late at one
    /// tenant tick in 300 (runs 47666721717 to 47669632683), a write
    /// handed over 829 ms after its answer. The slot held across a tick,
    /// the tick answers it busy and hands the others over; looked at again
    /// while still held it stays busy, the look waiting for no one, and
    /// once let go the tenant is handed over.
    #[test]
    fn a_tenant_whose_slot_a_request_holds_at_the_tick_is_looked_at_again() {
        let dir = scratch("busy-slot");
        let reg = Arc::new(synced_later(&dir));
        let ts: Vec<_> = ["busy-slot-held", "busy-slot-free"]
            .iter()
            .map(|n| reg.create(n).unwrap())
            .collect();
        for t in &ts {
            run(t, "create collection n (i int)");
        }
        reg.sync_dirty();
        for t in &ts {
            run(t, "put n {i: 1}");
        }
        let (held, free) = (&ts[0], &ts[1]);
        let request = a_request_holding(&reg, &held.name);
        let busy = reg.sync_each();
        assert_eq!(busy.len(), 1, "the tick found no slot busy");
        until("the free tenant's write on disk", &|| on_disk(free));
        assert!(
            !held.syncing.load(Ordering::SeqCst) && !on_disk(held),
            "handed over under a request's hold"
        );
        let busy = reg.look_again(busy);
        assert_eq!(busy.len(), 1, "a slot still held looked at as free");
        request.let_go();
        let busy = reg.look_again(busy);
        assert!(busy.is_empty(), "a slot let go still busy");
        until(
            "the held tenant's write on disk once looked at again",
            &|| on_disk(held),
        );
        drop(ts);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The syncer's thread looks again within the tick's interval: a
    /// tenant whose slot a request held across the tick, let go just after
    /// it, is on disk long before the next tick, which is the property --
    /// passed over, it waited for that tick, two seconds on. Bounded by it
    /// with a second to spare.
    #[test]
    fn the_syncer_looks_again_at_a_busy_slot_before_its_next_tick() {
        let every = Duration::from_secs(2);
        let dir = scratch("busy-slot-tick");
        let reg = Arc::new(synced_later(&dir));
        let ts: Vec<_> = ["busy-tick-held", "busy-tick-free"]
            .iter()
            .map(|n| reg.create(n).unwrap())
            .collect();
        for t in &ts {
            run(t, "create collection n (i int)");
        }
        reg.sync_dirty();
        for t in &ts {
            run(t, "put n {i: 1}");
        }
        let (held, free) = (&ts[0], &ts[1]);
        let request = a_request_holding(&reg, &held.name);
        reg.sync_every(every, no_stop).unwrap();
        // The first tick: it found the held slot busy, then marked the free
        // tenant before its fsync. Waiting for the fsync -- up to half a
        // second on the rig's runner disk -- let go late, at the looks'
        // longest waits, the bound left to the held tenant's own sync.
        until("the tick", &|| {
            free.syncing.load(Ordering::SeqCst) || on_disk(free)
        });
        assert!(!on_disk(held), "synced under a request's hold");
        let let_go = Instant::now();
        request.let_go();
        until("the held tenant's write on disk", &|| on_disk(held));
        let took = let_go.elapsed();
        assert!(
            took < every / 2,
            "on disk {took:?} after its slot was let go: at the next tick"
        );
        assert_eq!(reg.shutdown(), ts.len());
        drop(ts);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A slot whose lock a request's panic poisoned still serves its tenant,
    /// `with_slot` taking the lock as it stands, and every look takes it so
    /// (`Slot::look`): passed over as busy, as main's tick passed it, its
    /// tenant's writes were synced by no tick again, nor was it counted open.
    #[test]
    fn a_tenant_whose_slot_a_panic_poisoned_is_synced_at_the_tick() {
        let dir = scratch("poisoned-slot");
        let reg = Arc::new(synced_later(&dir));
        let t = reg.create("poisoned-slot").unwrap();
        run(&t, "create collection n (i int)");
        reg.sync_dirty();
        let r = Arc::clone(&reg);
        let request = std::thread::spawn(move || {
            r.with_slot("poisoned-slot", |_| {
                panic!("a request's panic under its slot")
            })
        });
        assert!(request.join().is_err(), "the request did not panic");
        assert!(reg.all_slots().iter().all(|s| s.held.is_poisoned()));
        let served = reg.get("poisoned-slot").unwrap();
        assert!(Arc::ptr_eq(&served, &t), "a poisoned slot served another");
        drop(served);
        run(&t, "put n {i: 1}");
        assert!(reg.sync_each().is_empty(), "a poisoned slot answered busy");
        until("the poisoned slot's tenant on disk", &|| on_disk(&t));
        assert_eq!(
            reg.stats().open.len(),
            1,
            "a poisoned slot's tenant not open"
        );
        drop(t);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A delete waits under the tenant's slot for a request still running
    /// on it (`release`, up to `RELEASE_WAIT`), and so do a follow and a
    /// router's take-back of a file: every look the syncer took meanwhile
    /// found the slot busy, and the writes the tenant acknowledged before
    /// the delete reached the disk only once it ended -- five seconds and
    /// an interval on, where it gave up and left the tenant open. The
    /// syncer at 10 ms, the test's hold on the tenant the request running,
    /// a delete waiting behind it: the write is on disk while the delete
    /// still waits, and so is one the request writes meanwhile; let go,
    /// the delete goes on and the tenant is gone.
    #[test]
    fn a_tenant_whose_slot_a_delete_holds_is_synced_while_it_waits() {
        let dir = scratch("delete-waits");
        let reg = Arc::new(synced_later(&dir));
        let name = "delete-waits";
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        reg.sync_dirty();
        run(&t, "put n {i: 1}");
        assert!(!on_disk(&t), "the write was on disk before any sync");
        let r = Arc::clone(&reg);
        let deleting = std::thread::spawn(move || r.delete(name));
        until("the delete under the tenant's slot", &|| {
            reg.all_slots().iter().all(|s| s.held.try_lock().is_err())
        });
        reg.sync_every(Duration::from_millis(10), no_stop).unwrap();
        let asked = Instant::now();
        let synced_while_it_waits = |what: &str| {
            until(what, &|| {
                // Read before the delete is: on disk with the delete still
                // waiting after, it was on disk while it waited.
                let down = on_disk(&t);
                assert!(
                    !deleting.is_finished(),
                    "the delete ended {:?} on, its tenant's write not on disk before",
                    asked.elapsed()
                );
                down
            })
        };
        synced_while_it_waits("the write on disk while the delete waits");
        run(&t, "put n {i: 2}");
        synced_while_it_waits("a write the request made meanwhile on disk");
        drop(t);
        assert!(
            deleting.join().unwrap().is_ok(),
            "the delete was refused once let go"
        );
        assert!(!reg.on_disk(name), "the deleted tenant's file is there");
        assert_eq!(reg.shutdown(), 0);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Whether a tenant of `reg`'s is lent to the syncs ([`Tenants::lend`]).
    fn lent(reg: &Tenants) -> bool {
        reg.syncs.loans() > 0
    }

    /// The pass in turn (`sync_dirty`), Windows' shutdown's before its
    /// waits, syncs the tenant a delete lends while it waits under its
    /// slot: passed over, the tenant's acknowledged writes waited for the
    /// final sync, which a process the system ends first never makes.
    #[test]
    fn the_pass_in_turn_syncs_a_tenant_a_delete_waits_under() {
        let dir = scratch("pass-delete-waits");
        let reg = Arc::new(synced_later(&dir));
        let name = "pass-delete-waits";
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        reg.sync_dirty();
        run(&t, "put n {i: 1}");
        let r = Arc::clone(&reg);
        let deleting = std::thread::spawn(move || r.delete(name));
        until("the delete lending its tenant", &|| lent(&reg));
        reg.sync_dirty();
        let down = on_disk(&t);
        assert!(!deleting.is_finished(), "the delete ended");
        assert!(down, "the pass passed over the tenant a delete waits under");
        drop(t);
        assert!(deleting.join().unwrap().is_ok(), "the delete was refused");
        assert!(!lent(&reg), "the loan outlived the delete");
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The directory the pass in turn passes after its first look
    /// (`Tenants::sync_dirty`), for a test to hold it there.
    fn after_the_first_look(reg: &Tenants) -> String {
        reg.dir.to_string_lossy().into_owned()
    }

    /// The pass in turn looks again at a slot a request held as it looked,
    /// as a tick does: passed over, its tenant's writes waited for the
    /// final sync. It counts the waits between its looks, not the time
    /// since it began: counted so, a pass whose syncs took 250 ms -- one
    /// slow fsync, or a few tenants' -- looked again at none. The slot held
    /// across the pass's first look, the pass held after it for `IN_TURN`
    /// as such syncs hold it -- the condition, not a wait for what must
    /// happen -- and the slot let go meanwhile.
    #[test]
    fn the_pass_in_turn_looks_again_at_a_slot_a_request_holds() {
        let dir = scratch("pass-busy-slot");
        let reg = Arc::new(synced_later(&dir));
        let name = "pass-busy-slot";
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        reg.sync_dirty();
        run(&t, "put n {i: 1}");
        let request = a_request_holding(&reg, name);
        let looked = after_the_first_look(&reg);
        syncs::held::hold(&looked);
        let r = Arc::clone(&reg);
        let pass = std::thread::spawn(move || r.sync_dirty());
        assert!(
            syncs::held::waiting(&looked, Duration::from_secs(30)),
            "never the pass past its first look"
        );
        assert!(
            !on_disk(&t),
            "the pass synced a tenant a request's slot held"
        );
        request.let_go();
        std::thread::sleep(syncs::IN_TURN);
        syncs::held::release(&looked);
        pass.join().unwrap();
        assert!(on_disk(&t), "the pass did not look again at a slot let go");
        drop(t);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A release withdraws its loan before it last counts the tenant's
    /// holders (`Tenants::release`): a look landing between its count of
    /// one holder and the withdrawal takes the tenant lent, and the release
    /// waits out that sync as it waits out a request. Returning at that
    /// count, it let the slot drop the tenant with the sync holding it: the
    /// close no longer the last `Arc`'s, the tenant's drop ran on the
    /// sync's thread while the delete went on. The release held between its
    /// count and the withdrawal, a pass takes the tenant lent and is held
    /// in its sync; let go, the release counts the holders again once the
    /// sync has ended, its slot holding the tenant still, and only then
    /// goes on.
    #[test]
    fn a_release_waits_out_a_sync_that_took_its_tenant_after_its_count() {
        let dir = scratch("release-counted");
        let reg = Arc::new(synced_later(&dir));
        let name = "release-counted";
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        let tenant = Arc::downgrade(&t);
        drop(t);
        let counted = format!("{name}#counted");
        syncs::held::hold(&counted);
        let r = Arc::clone(&reg);
        let deleting = std::thread::spawn(move || r.delete(name));
        assert!(
            syncs::held::waiting(&counted, Duration::from_secs(30)),
            "never the release counting one holder"
        );
        syncs::held::hold(name);
        let r = Arc::clone(&reg);
        let pass = std::thread::spawn(move || r.sync_dirty());
        assert!(
            syncs::held::waiting(name, Duration::from_secs(30)),
            "never the pass syncing the tenant lent"
        );
        // On, past the withdrawal, then held again at its next count of one.
        syncs::held::release(&counted);
        until("the loan withdrawn", &|| !lent(&reg));
        syncs::held::hold(&counted);
        syncs::held::release(name);
        pass.join().unwrap();
        until(
            "the release counting one holder again, or the delete done",
            &|| syncs::held::waiting(&counted, Duration::ZERO) || deleting.is_finished(),
        );
        assert!(
            !deleting.is_finished(),
            "the release let its tenant go with a sync holding it"
        );
        assert_eq!(tenant.strong_count(), 1, "the slot let its tenant go");
        syncs::held::release(&counted);
        assert!(deleting.join().unwrap().is_ok(), "the delete was refused");
        assert!(!reg.on_disk(name), "the deleted tenant's file is there");
        assert_eq!(tenant.strong_count(), 0, "the deleted tenant is held");
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shutdown keeps every slot free as it looks before it waits for
    /// one busy, and syncs a tenant lent to it while it waits for that one
    /// (`Tenants::held_at_the_end`), its syncs ended. Waited for in turn, a
    /// delete waiting out a request under one slot held every tenant after
    /// it for the release's five seconds, their acknowledged writes off the
    /// disk, and the held tenant's too. Three tenants, the held one the
    /// first in the shutdown's order -- the registry's, a hash map's, which
    /// nothing changes from the pick to the shutdown's look -- a write to
    /// each, the test's hold on the held tenant the request running and a
    /// delete waiting behind it, the shutdown's sync of the tenant lent
    /// held: every other tenant is on disk then, and the held one once that
    /// sync is let go, the delete waiting still. A held one named before
    /// the map had an order, tenants made until one came after it, was
    /// left last through all 64 about one run in 620 (run 49192244300).
    #[test]
    fn a_shutdown_keeps_the_free_slots_first_and_syncs_a_tenant_a_delete_waits_under() {
        let dir = scratch("shutdown-delete-waits");
        let reg = Arc::new(synced_later(&dir));
        let mut others: Vec<_> = (0..3)
            .map(|i| {
                let o = reg.create(&format!("shutdown-delete-waits-{i}")).unwrap();
                run(&o, "create collection n (i int)");
                o
            })
            .collect();
        // Every other tenant after the held one, where a shutdown waiting
        // for each slot in turn leaves them unsynced.
        let first = Arc::clone(&reg.all_slots()[0]);
        let at = others
            .iter()
            .position(|o| Arc::ptr_eq(&reg.registry()[&o.name], &first))
            .unwrap();
        let t = others.remove(at);
        let name = t.name.clone();
        for o in &others {
            run(o, "put n {i: 1}");
        }
        run(&t, "put n {i: 1}");
        let (r, n) = (Arc::clone(&reg), name.clone());
        let deleting = std::thread::spawn(move || r.delete(&n));
        until("the delete lending its tenant", &|| lent(&reg));
        assert!(
            Arc::ptr_eq(&reg.all_slots()[0], &first),
            "the held tenant no longer first in the shutdown's order"
        );
        syncs::held::hold(&name);
        let r = Arc::clone(&reg);
        let shutting = std::thread::spawn(move || r.shutdown());
        until(
            "the shutdown syncing the tenant lent, or the delete done",
            &|| syncs::held::waiting(&name, Duration::ZERO) || deleting.is_finished(),
        );
        assert!(
            !deleting.is_finished(),
            "the shutdown waited the delete out, the tenant lent never synced"
        );
        for o in &others {
            assert!(on_disk(o), "`{}` waited for the slot a delete held", o.name);
        }
        syncs::held::release(&name);
        until("the held tenant's write on disk", &|| {
            let down = on_disk(&t);
            assert!(!deleting.is_finished(), "the delete ended first");
            down
        });
        drop(t);
        assert!(deleting.join().unwrap().is_ok(), "the delete was refused");
        assert_eq!(shutting.join().unwrap(), others.len());
        drop(others);
        drop(reg);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The lines a registry dropped after its shutdown said, in this
    /// process ([`dropped_after_shutdown`]).
    pub(super) static DROPPED_AFTER_SHUTDOWN: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// How many times `line` was said.
    fn said(line: &str) -> usize {
        let said = DROPPED_AFTER_SHUTDOWN.lock().unwrap();
        said.iter().filter(|l| *l == line).count()
    }

    fn no_stop() {}

    /// A registry dropped after its shutdown lets its tenants go as the
    /// shutdown left them, and says so once. Each tenant's drop took the
    /// write lock to sync, which the shutdown keeps to the exit, and waited
    /// for good: 5 runs of 5 with the node's syncer running, the compacter
    /// and the sweeper parked behind it. A sync handed over by a tick in
    /// flight is refused -- its thread parked at the lock -- and every
    /// thread beside the queries passes the databases over.
    #[test]
    fn a_registry_dropped_after_its_shutdown_lets_its_tenants_go_as_it_left_them() {
        let dir = scratch("dropped-after-shutdown");
        let reg = Arc::new(synced_later(&dir));
        reg.sync_every(Duration::from_millis(1), no_stop).unwrap();
        let ts: Vec<_> = ["after-shutdown-a", "after-shutdown-b"]
            .iter()
            .map(|n| reg.create(n).unwrap())
            .collect();
        for t in &ts {
            run(t, "create collection n (i int)");
            run(t, "put n {i: 1}");
        }
        assert_eq!(reg.shutdown(), ts.len());
        for t in &ts {
            assert!(on_disk(t), "`{}` unsynced by its shutdown", t.name);
            let db = Arc::downgrade(&t.db);
            assert!(crate::held::beside(&db).is_none(), "`{}` worked on", t.name);
            let before = Arc::strong_count(t);
            reg.syncs.hand(Arc::clone(t));
            assert_eq!(
                Arc::strong_count(t),
                before,
                "`{}` handed to a sync",
                t.name
            );
        }
        let gone: Vec<_> = ts.iter().map(Arc::downgrade).collect();
        drop(ts);
        let (done, dropped) = std::sync::mpsc::channel();
        let dropping = std::thread::spawn(move || {
            drop(reg);
            let _ = done.send(());
        });
        assert!(
            dropped.recv_timeout(Duration::from_secs(60)).is_ok(),
            "the registry's drop never returned"
        );
        dropping.join().unwrap();
        // The syncer's look may hold the registry a moment more, and drop it.
        let line = dropped_after_shutdown(&dir);
        until("the registry dropped", &|| said(&line) > 0);
        until("its tenants let go", &|| {
            gone.iter().all(|t| t.upgrade().is_none())
        });
        assert_eq!(said(&line), 1, "not said once");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A registry dropped with no shutdown before it is as it was: each
    /// tenant's drop syncs what it holds, and nothing is said.
    #[test]
    fn a_registry_dropped_without_a_shutdown_syncs_each_tenant() {
        let dir = scratch("dropped-unshut");
        let reg = synced_later(&dir);
        let t = reg.create("dropped-unshut").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        let feed = Arc::clone(t.repl.as_ref().and_then(|r| r.feed()).unwrap());
        assert!(t.db.read().unwrap().is_dirty() && !on_disk(&t));
        let gone = Arc::downgrade(&t);
        drop(t);
        drop(reg);
        assert!(gone.upgrade().is_none(), "the tenant outlived its registry");
        assert!(
            feed.durable() >= feed.seq(),
            "the tenant's drop synced nothing"
        );
        assert_eq!(said(&dropped_after_shutdown(&dir)), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The registries, by their directories, whose tenants the process's
    /// compacter and graph keeper never keep (`Tenants::open`).
    static APART: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

    /// Keeps the tenants `reg` opens from here on from the process's
    /// compacter, whose pass every 5 s rebuilds the worn graph of each
    /// database it keeps (`link::rebuild`) -- in a test process, every
    /// tenant any test opened. A test running its own rebuild of a worn
    /// graph raced that pass: landing between the writes that wore the
    /// graph and the read lock the test holds the rebuild under way with,
    /// it rebuilt the graph whole, and the test found no tombstone left to
    /// rebuild. The shutdown's test waits on two tenants' syncs there,
    /// longer on Windows than the pass's 102 ms rebuild (run 46132736819);
    /// on a Mac, 8 ms against 180, it never failed in 318 runs, but with
    /// that wait 300 ms longer, beside five busy loops, 49 runs of 264 --
    /// none of 263 kept apart.
    fn keep_apart(reg: &Tenants) {
        let mut apart = APART.lock().unwrap_or_else(|e| e.into_inner());
        if !apart.contains(&reg.dir) {
            apart.push(reg.dir.clone());
        }
    }

    /// Whether the tenants opened in `dir` are kept apart ([`keep_apart`]).
    pub(super) fn kept_apart(dir: &Path) -> bool {
        let apart = APART.lock().unwrap_or_else(|e| e.into_inner());
        apart.iter().any(|d| d == dir)
    }

    /// `name` of `reg`, given the identity `id` where one is named
    /// (`create_as`): a `docs` graph worn at a floor of 10, its 300 rows
    /// written three times, a statement each -- 600 tombstones beside 300
    /// live nodes -- which only the test rebuilds or compacts: `reg`'s
    /// tenants are kept apart from the process's compacter
    /// ([`keep_apart`]), before this one opens.
    fn worn_tenant(reg: &Tenants, name: &str, id: Option<u64>) -> Arc<Tenant> {
        keep_apart(reg);
        let (t, _) = reg.create_as(name, id).unwrap();
        wear(&mut t.db.write().unwrap());
        t
    }

    /// [`worn_tenant`]'s collection and writes, made in `db`.
    fn wear(db: &mut Database) {
        let docs = "create collection docs (v vector<8> @hnsw(cosine))";
        db.execute(&fennec_ql::parse_one(docs).unwrap()).unwrap();
        db.set_worn_floor(10);
        for gen in 0..3 {
            let rows: Vec<String> = (1..=300)
                .map(|id| {
                    // A hash of the row, its write and the place: no two
                    // vectors alike, none another's alias.
                    let v: Vec<String> = (0..8u64)
                        .map(|k| {
                            let x = ((id as u64) << 32 | (gen as u64) << 8 | k)
                                .wrapping_mul(0x9E37_79B9_7F4A_7C15);
                            ((x >> 40) % 10_000).to_string()
                        })
                        .collect();
                    format!("{{id: {id}, v: [{}]}}", v.join(", "))
                })
                .collect();
            let put = format!("put docs [{}]", rows.join(", "));
            db.execute(&fennec_ql::parse_one(&put).unwrap()).unwrap();
        }
        assert!(db.rebuild_due());
    }

    /// A rebuild of `t`'s worn graph under way beside it, and `stop` --
    /// what lets the tenant go -- run on a thread of its own once it is:
    /// the rebuild gives up, places no graph and lets the database go,
    /// rather than hold it and its file's lock through the build. The read
    /// lock is held from before the rebuild until the stop is said, so the
    /// rebuild, which takes the write lock only to place its graph, is
    /// under way and has placed none when it is told. Whether a let-go told
    /// it (`held::let_go`) -- a shutdown's lock kept to the exit
    /// (`held::kept_to_exit`) tells it too, later -- and `stop`'s thread.
    ///
    /// `stop` begins once the rebuild has come to its place -- built, and
    /// waiting for the write lock -- the order a slow Windows runner met
    /// (run 50498927387): a writer waiting holds back every reader after it
    /// on each platform's lock, so a stop that asked the database's lock
    /// before its let-go waited behind the rebuild, which waited behind
    /// the read lock held here, for good, and the rebuild placed its graph
    /// once this gave up. Begun mid-build, as it was, it told the rebuild
    /// in time on every run but a few.
    fn stopping_a_rebuild<R: Send + 'static>(
        t: Arc<Tenant>,
        stop: impl FnOnce() -> R + Send + 'static,
    ) -> (bool, std::thread::JoinHandle<R>) {
        stopping_beside(
            t,
            |db| crate::link::rebuild("worn", db, crate::held::mark()),
            true,
            stop,
        )
    }

    /// [`stopping_a_rebuild`] of what `run` runs beside the database: a
    /// rebuild, or the compacter's compact in its graph phase; `stop` begun
    /// once `run` waits to place what it built where `placing` says so, as
    /// soon as it is under way otherwise.
    fn stopping_beside<R: Send + 'static>(
        t: Arc<Tenant>,
        run: fn(&Arc<RwLock<Database>>),
        placing: bool,
        stop: impl FnOnce() -> R + Send + 'static,
    ) -> (bool, std::thread::JoinHandle<R>) {
        let graph = |db: &Database| {
            let ix = &db.collection("docs").unwrap().vectors["v"];
            (ix.len(), ix.dead(), ix.serialize_graph())
        };
        let db = Arc::clone(&t.db);
        drop(t);
        let before = graph(&db.read().unwrap());
        assert_eq!((before.0, before.1), (300, 600));
        let held = db.read().unwrap();
        let rebuilding = {
            let db = Arc::clone(&db);
            std::thread::spawn(move || {
                run(&db);
                let after = graph(&db.read().unwrap());
                after
            })
        };
        until("rebuilt beside", &|| held.maintaining());
        if placing {
            // The read lock held here, no writer holds it: a reader is
            // turned away only behind one waiting, the rebuild placing its
            // graph, which takes the write lock for nothing else.
            until("came to place its graph", &|| db.try_read().is_err());
        }
        let stopping = std::thread::spawn(stop);
        until("told the rebuild to stop", &|| crate::held::stops(&db));
        let let_go = crate::held::beside(&Arc::downgrade(&db)).is_some();
        drop(held);
        drop(db);
        let after = rebuilding.join().unwrap();
        assert_eq!(after, before, "the rebuild placed a graph");
        (let_go, stopping)
    }

    /// A delete while a rebuild of a worn graph runs beside the tenant's
    /// database stops it rather than wait it out: the rebuild places no
    /// graph, lets the database go, and the delete -- and a create of the
    /// name after it -- go on. Let run, the rebuild held the database, and
    /// its file's lock, through the whole build, and the delete waited
    /// `RELEASE_WAIT` for the lock and answered 500.
    #[test]
    fn a_delete_stops_a_rebuild_under_way_rather_than_wait_it_out() {
        let dir = scratch("worn-delete");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        let t = worn_tenant(&reg, "worn", None);
        let deleting = {
            let reg = Arc::clone(&reg);
            move || reg.delete("worn")
        };
        let (let_go, deleting) = stopping_a_rebuild(t, deleting);
        assert!(let_go);
        deleting.join().unwrap().expect("deleted");
        assert!(!dir.join("worn.fennec").exists());
        reg.create("worn").expect("made again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The node's compacter's compact (`link::compact`), in its graph phase
    /// -- every graph with a tombstone rebuilt, the worn one here -- stops
    /// at a delete as a rebuild does: it places no graph, writes no file
    /// and lets the database go. Asked a stop that never says so, it went
    /// on to place the rebuilt graph and rewrite the file, and the delete
    /// waited it out, a build of up to a minute.
    #[test]
    fn a_delete_stops_the_compacters_compact_in_its_graph_phase() {
        let dir = scratch("worn-compact");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        let t = worn_tenant(&reg, "worn", None);
        let dead = t.db.read().unwrap().garbage().dead();
        assert!(dead > 0);
        let deleting = {
            let reg = Arc::clone(&reg);
            move || reg.delete("worn")
        };
        let (let_go, deleting) = stopping_beside(t, compacting, true, deleting);
        assert!(let_go);
        deleting.join().unwrap().expect("deleted");
        assert!(!dir.join("worn.fennec").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The compacter's compact of `db` (`link::compact`), due whatever is
    /// dead, as a quota's policy is, and given up in its graph phase:
    /// nothing written, its dead records where they were.
    fn compacting(db: &Arc<RwLock<Database>>) {
        compacting_as("worn", db);
    }

    /// [`compacting`], named `what`: its looks held at `<what>#stop`.
    fn compacting_as(what: &str, db: &Arc<RwLock<Database>>) {
        let policy = fennec_core::engine::CompactPolicy {
            ratio: f64::MIN_POSITIVE,
            floor: 1,
            memory: false,
        };
        let memory = fennec_core::engine::Memory {
            room: None,
            faulting: false,
        };
        crate::link::compact(what, db, crate::held::mark(), &policy, memory);
        let dead = db.read().unwrap().garbage().dead();
        assert!(dead > 0, "the file was compacted");
    }

    /// A follow stops the compacter's compact in its graph phase as a
    /// delete does, the compact waiting to place what it built, and the
    /// file is opened again, following. Looked at under the read lock before
    /// its let-go, the follow waited behind the place, which waited behind
    /// the read lock held here, until the test gave up.
    #[test]
    fn a_follow_stops_the_compacters_compact_in_its_graph_phase() {
        let dir = scratch("worn-follow-compact");
        let reg = Arc::new(replicating(&dir));
        let t = worn_tenant(&reg, "worn", None);
        let following = {
            let reg = Arc::clone(&reg);
            move || reg.follow("worn", Some("http://127.0.0.1:9"))
        };
        let (let_go, following) = stopping_beside(t, compacting, true, following);
        assert!(let_go);
        following.join().unwrap().expect("following");
        let t = reg.get("worn").unwrap();
        assert!(t.read().history().following);
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The compacter picking a tenant's database up after an idle close
    /// looked at its holders (`Tenant::db_in_use`) -- a compact here, in its
    /// graph phase and waiting to place what it built -- is told to stop by
    /// the close's let-go, and the close, looking again before the tenant
    /// goes, keeps it open while the compacter holds it, its let-go taken
    /// back; the next close closes it. Closed past it, the compact placed
    /// its graph and rewrote the closed tenant's file, holding its lock,
    /// and the next open waited `RELEASE_WAIT` for it and answered 500
    /// (5.01 s, before the let-go).
    #[test]
    fn an_idle_close_stops_a_compact_begun_after_its_look() {
        let dir = scratch("close-compact");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        // A name of its own: the hold below is the process's.
        let name = "close-compact";
        let t = worn_tenant(&reg, name, None);
        let graph = |db: &Database| {
            let ix = &db.collection("docs").unwrap().vectors["v"];
            (ix.len(), ix.dead())
        };
        assert_eq!(graph(&t.read()), (300, 600));
        let weak = Arc::downgrade(&t.db);
        drop(t);
        let looked = format!("{name}#looked");
        syncs::held::hold(&looked);
        let closing = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.close_idle(Duration::ZERO))
        };
        assert!(
            syncs::held::waiting(&looked, Duration::from_secs(30)),
            "never the close looking at the tenant's holders"
        );
        // The compacter's pickup after the look (`held::beside`), and its
        // compact under way, kept from placing its graph by the read lock
        // held here; its database held, after the compact gave up, as long
        // as the compacter's look holds it.
        let db = weak.upgrade().expect("closed before its let-go");
        let held = db.read().unwrap();
        let compact = {
            let db = Arc::clone(&db);
            std::thread::spawn(move || {
                compacting(&db);
                db
            })
        };
        until("compacted beside", &|| held.maintaining());
        until("came to place its graph", &|| db.try_read().is_err());
        syncs::held::release(&looked);
        until("told the compact to stop", &|| crate::held::stops(&db));
        drop(held);
        let kept = compact.join().unwrap();
        assert_eq!(closing.join().unwrap(), 0, "closed past the compact");
        assert!(!crate::held::stops(&db), "a close refused left its let-go");
        assert_eq!(graph(&kept.read().unwrap()), (300, 600), "a graph placed");
        drop((kept, db));
        assert_eq!(reg.close_idle(Duration::ZERO), 1);
        reg.get(name).expect("opened again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// [`an_idle_close_stops_a_compact_begun_after_its_look`] with the
    /// compact's next look after the close's take-back: the compact, begun
    /// after the close's look, is held between two of its looks while the
    /// close lets go, finds it at its second look and takes its let-go back.
    /// The order Windows' lock gave that test (job 156008874281): its
    /// unlock wakes a waiting reader with the writer, the close's read and
    /// then its checkpoint's write took the lock ahead of the compact
    /// waiting to place, and the compact looked once the close had taken
    /// its let-go back. Read as it stood at the look, the let-go was gone:
    /// the compact placed its graph and rewrote the file, the tenant held
    /// open to its end.
    #[test]
    fn an_idle_close_stops_a_compact_that_looks_after_its_take_back() {
        let dir = scratch("close-late");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        // A name of its own: the holds below are the process's.
        let name = "close-late";
        let t = worn_tenant(&reg, name, None);
        let graph = |db: &Database| {
            let ix = &db.collection("docs").unwrap().vectors["v"];
            (ix.len(), ix.dead())
        };
        assert_eq!(graph(&t.read()), (300, 600));
        let weak = Arc::downgrade(&t.db);
        drop(t);
        let (looked, stop) = (format!("{name}#looked"), format!("{name}#stop"));
        syncs::held::hold(&looked);
        let closing = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.close_idle(Duration::ZERO))
        };
        assert!(
            syncs::held::waiting(&looked, Duration::from_secs(30)),
            "never the close looking at the tenant's holders"
        );
        let db = weak.upgrade().expect("closed before its let-go");
        syncs::held::hold(&stop);
        let compact = {
            let db = Arc::clone(&db);
            std::thread::spawn(move || {
                compacting_as(name, &db);
                db
            })
        };
        assert!(
            syncs::held::waiting(&stop, Duration::from_secs(30)),
            "never the compact looking at its stop"
        );
        syncs::held::release(&looked);
        assert_eq!(closing.join().unwrap(), 0, "closed past the compact");
        assert!(!crate::held::stops(&db), "a close refused left its let-go");
        syncs::held::release(&stop);
        let kept = compact.join().unwrap();
        assert_eq!(graph(&kept.read().unwrap()), (300, 600), "a graph placed");
        drop((kept, db));
        assert_eq!(reg.close_idle(Duration::ZERO), 1);
        reg.get(name).expect("opened again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A follow under way as the node shuts down -- its release has let the
    /// tenant go and counted no holder but its own -- ends, and the copy it
    /// opens is kept to the exit with the node's other tenants: the
    /// shutdown, passing over the slot the follow holds, waits for it once
    /// it has kept the free ones (`held_at_the_end`), and keeps the copy
    /// the follow left in it, synced and its write lock held. Not waited
    /// for, the copy's follower went on writing the file past the
    /// shutdown's last sync.
    #[test]
    fn a_shutdown_keeps_the_copy_a_follow_under_way_opens() {
        let dir = scratch("follow-shutdown");
        let reg = Arc::new(replicating(&dir));
        // A name of its own: the hold below is the process's.
        let name = "follow-shutdown";
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        drop(t);
        let other = reg.create("other").unwrap();
        let counted = format!("{name}#counted");
        syncs::held::hold(&counted);
        let following = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.follow(name, Some("http://127.0.0.1:9")))
        };
        assert!(
            syncs::held::waiting(&counted, Duration::from_secs(30)),
            "never the follow's release counting one holder"
        );
        let shutting = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.shutdown())
        };
        until("the shutdown keeping the free slots", &|| {
            other.kept_to_exit.load(Ordering::Acquire)
        });
        assert!(!shutting.is_finished(), "the shutdown passed the follow by");
        syncs::held::release(&counted);
        following.join().unwrap().expect("followed");
        assert_eq!(shutting.join().unwrap(), 2, "the follow's copy kept");
        drop(other);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A close refused once it has let the database go takes its let-go
    /// back whatever refused it -- a copy a failover may promote, its
    /// follower halted, and a tenant whose stream has not sent what its
    /// disk holds -- as one refused by a holder at its second look does
    /// (`an_idle_close_stops_a_compact_begun_after_its_look`). Left said,
    /// each rebuild of the tenant's worn graphs, and each compact's graph
    /// phase, gave up at its first step for as long as the tenant stayed
    /// open, looked at again at every close.
    #[test]
    fn a_close_refused_after_its_let_go_takes_it_back() {
        let dir = scratch("close-refused");
        let reg = replicating(&dir);
        // A copy a failover may promote, nothing following for it.
        let t = reg.create("copy").unwrap();
        run(&t, "create collection n (i int)");
        drop(t);
        reg.follow("copy", Some("http://127.0.0.1:9")).unwrap();
        let t = reg.get("copy").unwrap();
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        let copy = Arc::downgrade(&t.db);
        drop(t);
        // A tenant whose stream has sent none of its writes.
        let t = reg.create("fed").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        let feed = Arc::clone(t.repl.as_ref().and_then(|r| r.feed()).unwrap());
        // On disk, and none of it sent.
        sync_now(&t);
        feed.sending(1, 0);
        assert!(feed.unsent());
        let fed = Arc::downgrade(&t.db);
        drop(t);
        assert_eq!(reg.close_idle(Duration::ZERO), 0, "closed past a refusal");
        for (what, db) in [("a promotable copy", copy), ("a feed unsent", fed)] {
            let db = db.upgrade().expect("closed");
            assert!(
                !crate::held::stops(&db),
                "a close refused for {what} left its let-go"
            );
        }
        feed.stopped(1);
        assert_eq!(reg.close_idle(Duration::ZERO), 1, "kept once sent");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A promotion that took the tenant before a follow of the node its
    /// copy follows already took the slot, let through while that follow
    /// is under way, waits for the follow's steer (`Tenant::steering`) and
    /// is judged and run after it: the copy ends a primary, its follower
    /// halted and its `.follows` gone. Run beside the follow -- the
    /// promotion works outside the slot -- its fork landed between the
    /// follow's look at what the copy follows and its follower started
    /// again: a primary with its follower running and its `.follows`
    /// recorded, which the next restart made follow its old primary again.
    #[test]
    fn a_promotion_crossing_a_follow_waits_for_it_and_wins_whole() {
        let dir = scratch("promote-follow");
        let reg = Arc::new(replicating(&dir));
        // A name of its own: the holds below are the process's.
        let name = "promote-follow";
        let url = Some("http://127.0.0.1:9");
        let t = reg.create(name).unwrap();
        run(&t, "create collection n (i int)");
        drop(t);
        reg.follow(name, url).unwrap();
        let promoting = format!("{name}#promoting");
        let again = format!("{name}#again");
        let steer = format!("{name}#steer");
        syncs::held::hold(&promoting);
        let promotion = {
            let reg = Arc::clone(&reg);
            let forced = Expected {
                force: true,
                ..Expected::default()
            };
            std::thread::spawn(move || reg.promote_as(name, &forced))
        };
        assert!(
            syncs::held::waiting(&promoting, Duration::from_secs(30)),
            "never the promotion taking the tenant"
        );
        syncs::held::hold(&again);
        let following = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.follow(name, url))
        };
        assert!(
            syncs::held::waiting(&again, Duration::from_secs(30)),
            "never the follow finding the copy following that node"
        );
        // Let through, the promotion waits for the follow's steer -- or,
        // nothing to wait for, forks the copy under the follow and removes
        // its `.follows`, then waits for the slot to give it an identity.
        syncs::held::hold(&steer);
        syncs::held::release(&promoting);
        until("the promotion waiting for the follow, or promoted", &|| {
            syncs::held::waiting(&steer, Duration::ZERO) || !reg.follows_path(name).exists()
        });
        syncs::held::release(&steer);
        syncs::held::release(&again);
        following.join().unwrap().expect("followed");
        promotion.join().unwrap().expect("promoted");
        let t = reg.get(name).unwrap();
        let follower = t.repl.as_ref().and_then(|r| r.follower());
        let ends = (
            t.read().history().following,
            follower.is_some_and(|f| f.running()),
            reg.follows_path(name).exists(),
        );
        if let Some(f) = follower {
            f.halt();
        }
        assert_eq!(
            ends,
            (false, false, false),
            "the promotion, judged last, not whole: (following, its follower running, \
             its .follows kept)"
        );
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A follow -- a primary's file made a replica's -- stops a rebuild
    /// under way as a delete does, and the file is opened again, following:
    /// waited out, the open after the release waited `RELEASE_WAIT` for the
    /// file's lock and answered 500.
    #[test]
    fn a_follow_stops_a_rebuild_under_way_rather_than_wait_it_out() {
        let dir = scratch("worn-follow");
        let reg = Arc::new(replicating(&dir));
        let t = worn_tenant(&reg, "worn", None);
        let following = {
            let reg = Arc::clone(&reg);
            move || reg.follow("worn", Some("http://127.0.0.1:9"))
        };
        let (let_go, following) = stopping_a_rebuild(t, following);
        assert!(let_go);
        following.join().unwrap().expect("following");
        let t = reg.get("worn").unwrap();
        assert!(t.read().history().following);
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A follow that keeps its tenant open -- frozen, or following that
    /// node already -- takes back the let-go it says before it looks
    /// (`held::taken_back`): left said, each rebuild of the tenant's worn
    /// graphs, and each compact's graph phase, gave up at its first step
    /// for as long as the database lived.
    #[test]
    fn a_follow_that_keeps_its_tenant_open_takes_its_let_go_back() {
        let dir = scratch("follow-kept-open");
        let reg = replicating(&dir);
        let url = Some("http://127.0.0.1:9");
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        reg.freeze("t").unwrap();
        assert!(matches!(reg.follow("t", url), Err(Refused(409, _))));
        assert!(!crate::held::stops(&t.db), "let go by a follow refused");
        reg.thaw("t").unwrap();
        drop(t);
        reg.follow("t", url).unwrap();
        let t = reg.get("t").unwrap();
        reg.follow("t", url).unwrap();
        assert!(Arc::ptr_eq(&t, &reg.get("t").unwrap()), "opened again");
        assert!(
            !crate::held::stops(&t.db),
            "let go by a follow that kept it"
        );
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A freeze and a thaw a router names a move by are that move's alone:
    /// a thaw leaves another move's freeze standing, and a freeze landing
    /// after the thaw that ended its move is refused, a later move's taken.
    /// One naming none ends or makes any, as a node from before moves were
    /// named has them.
    #[test]
    fn a_freeze_and_a_thaw_are_their_moves() {
        let dir = scratch("freeze-named");
        let reg = Tenants::new(&dir).unwrap();
        reg.create("t").unwrap();
        let frozen = || reg.get("t").unwrap().is_frozen();
        let first = reg.freeze_as("t", Some(0xa1)).unwrap();
        assert!(first.is_some(), "the file's identity");
        assert!(reg.thaw_as("t", Some(0xb2)).unwrap());
        assert!(frozen(), "thawed by another move's thaw");
        assert!(!reg.thaw_as("t", Some(0xa1)).unwrap());
        assert!(!frozen());
        for ended in [0xa1, 0xb2] {
            let late = reg.freeze_as("t", Some(ended));
            assert!(matches!(late, Err(Refused(409, _))), "{late:?}");
            assert!(!frozen(), "a late freeze landed");
        }
        assert_eq!(reg.freeze_as("t", Some(0xc3)).unwrap(), first);
        assert!(frozen());
        reg.thaw("t").unwrap();
        assert!(!frozen(), "a thaw naming no move left one");
        reg.freeze("t").unwrap();
        assert!(reg.thaw_as("t", Some(0xd4)).unwrap());
        reg.thaw("t").unwrap();
        assert!(!frozen());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A frozen tenant follows where the follow names the identity its file
    /// carries -- a move's source failed over since, never thawed -- and
    /// takes no write between: refused, it was no copy again until its node
    /// restarted. One naming none, or another file's, is refused as before.
    #[test]
    fn a_frozen_file_follows_by_its_identity_alone() {
        let dir = scratch("frozen-follows");
        let reg = replicating(&dir);
        let url = Some("http://127.0.0.1:9");
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        drop(t);
        let id = reg.freeze_as("t", Some(0xa1)).unwrap().unwrap();
        assert!(matches!(reg.follow("t", url), Err(Refused(409, _))));
        let other = reg.follow_as("t", url, None, None, Some(&[id ^ 1]), false);
        assert!(matches!(other, Err(Kept::Other(Some(had))) if had == id));
        assert!(reg.get("t").unwrap().is_frozen());
        let named = reg.follow_as("t", url, None, Some(0xf0), Some(&[id]), false);
        assert!(matches!(named, Ok(Some(0xf0))));
        let t = reg.get("t").unwrap();
        assert!(t.read().history().following);
        assert!(!t.is_frozen(), "a copy taken off its freeze");
        if let Some(f) = t.repl.as_ref().and_then(|r| r.follower()) {
            f.halt();
        }
        drop(t);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A copy that refused a primary of another lineage, deleted by its
    /// refusal (`delete_refused`), stops a rebuild under way as a delete
    /// does, and the file goes. It read whether the copy still followed
    /// under the database's lock before it let the database go: the read
    /// waited behind the rebuild waiting to place its graph -- for good,
    /// the read lock held here -- and the rebuild, never told, placed it.
    /// A copy promoted meanwhile is kept, its let-go taken back.
    #[test]
    fn a_refused_copys_delete_stops_a_rebuild_under_way_rather_than_wait_it_out() {
        let dir = scratch("worn-refused");
        let reg = Arc::new(replicating(&dir));
        keep_apart(&reg);
        drop(reg.create("worn").unwrap());
        let ours = 0x5eed_0001;
        reg.follow_lineage("worn", Some("http://127.0.0.1:9"), Some(ours))
            .unwrap();
        let t = reg.get("worn").unwrap();
        let f = Arc::clone(t.repl.as_ref().and_then(|r| r.follower()).unwrap());
        // Halted first, so that no session of its own begins after the
        // refusal and clears it.
        f.halt();
        let hello = crate::replication::Message::Hello {
            image: false,
            seq: 0,
            durable: 0,
            time_ms: 1_000,
            lineage: vec![(u64::from(ours + 1) << 32, 0)],
        };
        let clocks = crate::replication::SystemClocks;
        assert!(f.took_hello(hello, 0, &clocks).is_err());
        assert!(f.refused());
        drop(f);
        let opened = t.opened;
        // Promoted, as a fork is: its graph worn by writes of its own, as
        // a copy's wears by its primary's -- the open of a file links its
        // vectors anew, tombstones none.
        let lineage = {
            let mut db = t.db.write().unwrap();
            let lineage = db.history().lineage.clone();
            db.fork(0x5eed_0002 << 32).unwrap();
            wear(&mut db);
            lineage
        };
        let kept = reg.delete_refused("worn", opened, ours);
        assert_eq!(kept.map_err(|e| e.1), Ok(false), "a promoted copy deleted");
        assert!(
            !crate::held::stops(&t.db),
            "let go by a delete that kept it"
        );
        t.db.write().unwrap().follow(lineage).unwrap();
        let deleting = {
            let reg = Arc::clone(&reg);
            move || reg.delete_refused("worn", opened, ours)
        };
        let (let_go, deleting) = stopping_a_rebuild(t, deleting);
        assert!(let_go);
        assert_eq!(deleting.join().unwrap().map_err(|e| e.1), Ok(true));
        assert!(!dir.join("worn.fennec").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take-back of a file a router left (`reclaim`) stops a rebuild
    /// under way as a delete does, and the file goes.
    #[test]
    fn a_take_back_stops_a_rebuild_under_way_rather_than_wait_it_out() {
        let dir = scratch("worn-take-back");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        let noted = 0x5eed_0ff1_ce00;
        let t = worn_tenant(&reg, "worn", Some(noted));
        let taking = {
            let reg = Arc::clone(&reg);
            move || reg.reclaim("worn", &[noted]).map_err(|e| format!("{e:?}"))
        };
        let (let_go, taking) = stopping_a_rebuild(t, taking);
        assert!(let_go);
        assert_eq!(taking.join().unwrap(), Ok(true), "taken back");
        assert!(!dir.join("worn.fennec").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shutdown stops a rebuild under way before it syncs a tenant:
    /// held here in its wait for the node's syncs to end -- another
    /// tenant's sync held between its flush and its fsync -- it has told
    /// the rebuild, by its let-go, not by the lock it keeps to the exit,
    /// which it takes after. Let run, a rebuild spent every core through
    /// the syncs and checkpoints, then waited for that lock for good.
    #[test]
    fn a_shutdown_stops_a_rebuild_under_way_before_its_syncs() {
        let dir = scratch("worn-shutdown");
        let reg = Arc::new(synced_later(&dir));
        // A name of this test's own: the hold is the process's.
        let other = "worn-shutdown-synced";
        let synced = reg.create(other).unwrap();
        run(&synced, "create collection n (i int)");
        let t = worn_tenant(&reg, "worn", None);
        reg.sync_dirty();
        syncs::held::hold(other);
        run(&synced, "put n {i: 1}");
        reg.sync_each();
        assert!(
            syncs::held::waiting(other, Duration::from_secs(30)),
            "the other tenant's sync never came to its fsync"
        );
        let shutting = {
            let reg = Arc::clone(&reg);
            move || reg.shutdown()
        };
        let (let_go, shutting) = stopping_a_rebuild(t, shutting);
        assert!(let_go, "told only by the lock kept to the exit");
        syncs::held::release(other);
        assert_eq!(shutting.join().unwrap(), 2);
        drop(synced);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tenant a scheduled run opened is closed after its run, where
    /// nothing beside the queries holds its database: this registry is
    /// kept apart from the process's compacter and graph keeper
    /// ([`keep_apart`]), and the sweeper first looks a minute after an
    /// open. `node_scheduled.rs`' tenants are not, and the compacter's look
    /// puts their close off (`db_in_use`): those tests wait for the close
    /// whoever makes it (`closed_unused`), and read this one no more.
    #[test]
    fn a_run_closes_the_tenant_it_opened() {
        fennec_ql::install();
        let dir = scratch("run-closes");
        let reg = Arc::new(Tenants::new(&dir).unwrap());
        keep_apart(&reg);
        let node = crate::schedule::Node::attach(&reg, false);
        node.learn();
        let now = || fennec_core::time::now_ms().unwrap();
        {
            let t = reg.create("acme").unwrap();
            let mut g = t.db.write().unwrap();
            g.set_clock(Some(now() - 2 * 3_600_000));
            for q in [
                "create collection ticks (slot timestamp)",
                "create statement tick every 1h as insert ticks {slot: slot()}",
            ] {
                g.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
            }
            g.set_clock(None);
        }
        assert_eq!(reg.close_idle(Duration::ZERO), 1);
        // Read after the close, which named the tenant to look at then.
        let runs = node.pass(now());
        assert_eq!(runs.len(), 1, "{runs:?}");
        assert_eq!(node.opens(), 1);
        assert!(reg.stats().open.is_empty(), "closed after its run");
        drop((node, reg));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
