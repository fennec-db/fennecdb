//! Every tenant of a node archived by one process, over one stream.
//!
//! `fennec archive --tenants <node> <root>` keeps an archive a tenant under
//! `<root>/<tenant>/`, each the archive `fennec archive` writes for one
//! database -- read by `fennec restore`, `fennec verify` and `fennec prune` as
//! it is, sealed with `--key-file` and given images and let go of with
//! `--image-every` and `--keep` each on its own. It speaks the node's stream
//! of every tenant ([`fennec_http::node_stream`]): one connection and one thread
//! on the node however many tenants it holds, where a tenant's own stream
//! each was a connection and a thread on both sides and held every tenant
//! open. A tenant made on the node is archived from its first image on, and
//! one that leaves it -- deleted, or moved to another node -- is no longer
//! followed: its archive stays as it is, and the node's word that it is gone
//! is kept beside it, and that it is back where it comes back (`presence`, a
//! line each, with its time), which a restore of every tenant reads: a node
//! restored to a moment holds the tenants it held then, not one deleted
//! before, nor a stale copy of one that lived on another node meanwhile.
//!
//! A tenant whose copy on the node no longer leads from its archive's place
//! -- restored there to an earlier moment, or another tenant made under the
//! name -- would land its writes among changes of the same numbers, or go on
//! from another tenant's last. Its archive so far is moved aside, to
//! `<root>/<tenant>.<history, hex>/`, and a new one begins with the node's
//! image: neither line of history is lost. A restore to a moment takes the
//! line that began last by then, so the old line answers for the time before
//! the new began; `verify`, `prune` and the images taken here see every
//! line. A single database's archive refuses such a primary instead
//! ([`crate::archive::Took::Diverged`]).
//!
//! A root follows one node: `<root>/archiving.node` holds the address
//! (its host and port) of the node its archiver followed, and an archiver
//! given another is refused before it connects ([`NodeArchive::bind_node`],
//! [`bucket::NodeMoved`]) -- another node's tenants of the names the root
//! holds would each move that archive aside and begin one of their own, two
//! nodes in one root -- unless told the node moved.
//!
//! ```text
//! <root>/archiving.lock          held while an archiver writes the root
//! <root>/archiving.node          the node's address the root follows
//! <root>/<tenant>/               a tenant's archive, as `fennec archive` writes one
//! <root>/<tenant>/began          when its first image was taken: prune keeps it
//! <root>/<tenant>/presence       `gone <ms>` and `back <ms>`, by the node's clock
//! <root>/<tenant>.<hex>/         a line moved aside, its history's id
//! ```
//!
//! Sealed, every file of a line names its tenant, `began` is held to what
//! its images say and `presence` is sealed too: a line copied over
//! another's, or either file edited, is refused by name ([`Line::archive`],
//! `Archive::held`), never read as another tenant's or a choice it did not
//! make.

pub mod bucket;

use crate::archive::{Archive, Incoming, Parent, Took, Writer};
use crate::seal::Key;
use fennec_core::history::History;
use fennec_http::replication::{self, kind_head, read_head, read_kind, u64_at, Upstream, MESSAGE};
use fennec_http::tenants::{a_device, shaped};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Where a root records the node it follows: [`NodeArchive::bind_node`].
pub const NODE_FILE: &str = "archiving.node";

/// What an archiver of the root holds as it writes there: `NodeArchive`'s
/// lock, of the name `archiving`.
pub(crate) const LOCK_FILE: &str = "archiving.lock";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// One line of a tenant's history archived under a root: `<root>/<tenant>/`,
/// the one followed, or `<root>/<tenant>.<history>/`, one moved aside.
#[derive(Debug, Clone)]
pub struct Line {
    pub tenant: String,
    pub dir: PathBuf,
    /// Its directory's name: the tenant's, or the tenant's and its history.
    pub label: String,
    pub current: bool,
}

/// Every line archived under a root, by tenant and then by name.
pub fn lines(root: &Path) -> io::Result<Vec<Line>> {
    let mut out = Vec::new();
    for e in fs::read_dir(root)? {
        let e = e?;
        if !e.file_type()?.is_dir() {
            continue;
        }
        let label = e.file_name().to_string_lossy().into_owned();
        let (tenant, current) = match label.split_once('.') {
            None => (label.clone(), true),
            Some((t, rest)) if !rest.is_empty() => (t.to_string(), false),
            Some(_) => continue,
        };
        if fennec_http::tenants::listed(&tenant, root, &label) {
            out.push(Line {
                tenant,
                dir: e.path(),
                label,
                current,
            });
        }
    }
    out.sort_by(|a, b| (&a.tenant, !a.current, &a.label).cmp(&(&b.tenant, !b.current, &b.label)));
    Ok(out)
}

/// [`lines`] of a root there is, as `verify`, `prune` and a restore of
/// every tenant read one: refused where nothing says a node was archived
/// there, neither a line nor the node the root follows ([`NODE_FILE`],
/// which a root of 0.2.0's holds none of). Read as a root of no tenants, a
/// disk not mounted, and one database's archive, passed a nightly `verify
/// --tenants` for good.
pub fn root_lines(root: &Path) -> io::Result<Vec<Line>> {
    let lines = lines(root)?;
    if lines.is_empty() && !root.join(NODE_FILE).exists() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no node's root there (no {NODE_FILE}): `fennec archive --tenants` makes one"),
        ));
    }
    Ok(lines)
}

/// Refuses a root begun in one database's archive, before anything of a
/// root is made there -- its lock file too, which that archive is refused
/// beside (`Archive::history`): its tenants' directories stood among the
/// images of a database none of them is. A root is told by the node it
/// follows ([`NODE_FILE`]) or by a line, and gone on with whatever stands
/// beside them.
fn no_databases(root: &Path) -> io::Result<()> {
    if root.join(NODE_FILE).exists() || !lines(root)?.is_empty() {
        return Ok(());
    }
    match crate::archive::one_databases_file(root)? {
        Some(file) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "{}: one database's archive (`{file}`): a node's root is a directory of its own",
                root.display()
            ),
        )),
        None => Ok(()),
    }
}

/// Holds a root to the key it is given, or to none, before anything is
/// written there or the node is dialled, as one database's archive is held
/// to its own (`Archive::alike`), and a bucket's root (`Line::open`). Gone
/// on with, a sealed root whose archiver lost its key had each tenant it
/// knew "left as it is" and every new one written in the clear; a plain one
/// given a key, or a sealed one given another, sealed the new ones apart
/// from the rest; and no one key verified the root after.
///
/// With no key, one line sealed refuses it. With one, a line that opens is
/// enough: a root is sealed whole or not at all, so the key is the root's,
/// and a line of it that does not open -- damaged, or written under what
/// this now refuses -- is its tenant's alone, left as it is and said as the
/// node is followed, the rest going on.
fn held_to_key(root: &Path, key: Option<&Key>) -> io::Result<()> {
    let refused = |why: String| {
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {why}", root.display()),
        ))
    };
    let mut unopened: Option<io::Error> = None;
    for line in lines(root)? {
        let archive = line.archive(key);
        if key.is_none() {
            // One that does not read is its tenant's, as above.
            if let Some(file) = archive.and_then(|a| a.sealed()).ok().flatten() {
                return refused(format!(
                    "a sealed root ({}): give the key it was sealed with (--key-file)",
                    file.display()
                ));
            }
            continue;
        }
        match archive.and_then(|a| a.opens()) {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) => {
                unopened.get_or_insert(e);
            }
        }
    }
    match unopened {
        Some(e) => refused(format!(
            "the key given opens none of the archives there, and a node's root is sealed whole \
             or not at all: {e}"
        )),
        None => Ok(()),
    }
}

/// The tenants archived under a root, by name: the lines followed.
pub fn tenant_dirs(root: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    Ok(lines(root)?
        .into_iter()
        .filter(|l| l.current)
        .map(|l| (l.tenant, l.dir))
        .collect())
}

impl Line {
    /// Its archive, every sealed file of which must name its tenant: a
    /// tenant's directory, or a line moved aside, copied over another's is
    /// refused by name, never restored as that tenant's or passed over as
    /// gone.
    pub fn archive(&self, key: Option<&Key>) -> io::Result<Archive> {
        Archive::of_tenant(&self.dir, key.cloned(), &self.tenant)
    }
}

/// When the node said the tenant `a` is the line of was gone from it -- ms
/// since the epoch -- if it did and has not held it again since
/// ([`Archive::presence`]).
pub fn gone_at(a: &Archive) -> io::Result<Option<u64>> {
    Ok(a.presence()?.last().filter(|e| e.0).map(|e| e.1))
}

/// Whether the node held the tenant `a` is the line of at `at`: `None`
/// where it did, the time it was gone from where it did not -- by the last
/// line noted by then. The lines are in the order the node said them;
/// their times are its clock's, which a clock set back leaves out of order,
/// so a line later than `at` stops nothing: read up to the first, a tenant
/// gone, back, gone and back again across a clock set back read as gone.
pub fn away_at(a: &Archive, at: u64) -> io::Result<Option<u64>> {
    Ok(a.presence()?
        .into_iter()
        .rfind(|e| e.1 <= at)
        .filter(|e| e.0)
        .map(|e| e.1))
}

/// A tenant's archive, and the lock the images taken beside the stream hold
/// while they read and write it, which moving it aside waits for.
struct Kept {
    archive: Archive,
    keeping: Mutex<()>,
    /// Moved aside: an image or a prune must not touch the directory its
    /// path now names, a new archive's.
    moved: AtomicBool,
}

/// Every tenant of a node, archived under one root.
pub struct NodeArchive {
    root: PathBuf,
    key: Option<Key>,
    tenants: Mutex<BTreeMap<String, Arc<Kept>>>,
    /// The root as the tenants' directories are made in it: synced once
    /// for every one made before the sync (`archive::Parent`).
    parent: Arc<Parent>,
    /// Two archivers writing one root would write each other's segments.
    _lock: fennec_abi::lock::FileLock,
}

/// What the node's stream sends, decoded: the directory's session and a
/// bucket's ([`bucket`]) read it alike.
pub(crate) enum NodeMessage {
    Node,
    Hello {
        name: String,
        seq: u64,
        /// The node's time as it said hello.
        at: u64,
        lineage: Vec<(u64, u64)>,
        /// The length of the image that follows on the stream unread,
        /// taken as it comes ([`Receiver::take_image`]) or passed over at
        /// the next message.
        image: Option<u64>,
    },
    Writes {
        name: String,
        first: u64,
        times: Vec<u64>,
        records: Vec<u8>,
    },
    Lineage {
        name: String,
        lineage: Vec<(u64, u64)>,
    },
    /// The tenant, and when it went by the node's clock; a node from
    /// before the time sends none.
    Gone(String, Option<u64>),
    Alive,
    End(String),
}

impl NodeArchive {
    /// The archives under `root`, made when missing, its files sealed with
    /// `key` or plain.
    pub fn new(root: impl AsRef<Path>, key: Option<Key>) -> io::Result<NodeArchive> {
        let root = root.as_ref().to_path_buf();
        let made = !root.is_dir();
        if !made {
            no_databases(&root)?;
        }
        fennec_core::fs::create_dir_private(&root)?;
        // Its name durable once, at the start: lost to a crash, every
        // tenant's archive went with it. A tenant's own directory is synced
        // into it before the tenant's first segment is written, once for
        // every tenant made before that sync (`archive::Parent`).
        if made {
            fennec_core::fs::sync_dir(&root).map_err(|e| io::Error::other(e.to_string()))?;
        }
        let held = fennec_abi::lock::hold(root.join("archiving"))
            .map_err(|e| io::Error::other(format!("{}: {e}", root.display())))?;
        held_to_key(&root, key.as_ref())?;
        let parent = Arc::default();
        let mut tenants = BTreeMap::new();
        for (name, dir) in tenant_dirs(&root)? {
            let kept = Kept::new(&dir, key.clone(), &name, &parent)?;
            tenants.insert(name, Arc::new(kept));
        }
        // A `presence` an archiver before this version left plain, sealed
        // before anything else is: once a line holds a file sealed in this
        // version, a plain one is refused (`Archive::seal_presence`). A
        // line that does not read is left for an operator, as the session
        // leaves its tenant, and says why where it is read.
        if key.is_some() {
            for line in lines(&root)? {
                match line.archive(key.as_ref()).and_then(|a| a.seal_presence()) {
                    Err(e) if e.kind() != io::ErrorKind::InvalidData => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(NodeArchive {
            root,
            key,
            tenants: Mutex::new(tenants),
            parent,
            _lock: held,
        })
    }

    /// Binds the root to the node at `url` -- its host and port, as a
    /// bucket's root names its node in each claim -- in
    /// `<root>/archiving.node`, a name no tenant's line takes (one moved
    /// aside is `<tenant>.<16 hex digits>`): written where the root names
    /// none, refused ([`bucket::NodeMoved`]) where it names another, unless
    /// `moved` says the node now answers at `url`. Written whole -- a new
    /// file synced, renamed over and its directory synced -- under the
    /// root's lock.
    pub fn bind_node(&self, url: &str, moved: bool, report: &dyn Fn(&str)) -> io::Result<()> {
        let path = self.root.join(NODE_FILE);
        let now = bucket::node_of(url);
        let was = match fs::read_to_string(&path) {
            Ok(t) => Some(t.trim_end_matches('\n').to_string()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(io::Error::new(e.kind(), format!("{}: {e}", path.display()))),
        };
        match was {
            Some(was) if was == now => return Ok(()),
            Some(was) if !moved => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    bucket::NodeMoved {
                        by: format!("the root ({})", path.display()),
                        was,
                        now,
                        ended: None,
                    },
                ))
            }
            Some(was) => report(&format!(
                "the root followed the node at {was}; it follows the node at {now} from here, told \
                 it moved"
            )),
            None => {}
        }
        // Made 0600, or with the mode an operator gave the file it
        // replaces (`create_like`), and renamed over it.
        let new = self.root.join(format!("{NODE_FILE}~"));
        let mut f = fennec_core::fs::create_like(&new, &path)?;
        io::Write::write_all(&mut f, format!("{now}\n").as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&new, &path)?;
        fennec_core::fs::sync_dir(&self.root).map_err(|e| io::Error::other(e.to_string()))
    }

    /// The tenants it holds an archive of.
    pub fn tenants(&self) -> Vec<String> {
        lock(&self.tenants).keys().cloned().collect()
    }

    fn kept(&self, name: &str) -> io::Result<Arc<Kept>> {
        let mut all = lock(&self.tenants);
        if let Some(k) = all.get(name) {
            return Ok(Arc::clone(k));
        }
        let k = Arc::new(Kept::new(
            &self.root.join(name),
            self.key.clone(),
            name,
            &self.parent,
        )?);
        all.insert(name.into(), Arc::clone(&k));
        Ok(k)
    }

    /// Follows the node behind `upstream` into the archives until `stop` is
    /// set, connecting again whenever the stream ends. `report` hears each
    /// thing worth telling an operator.
    pub fn follow(
        &self,
        upstream: &Upstream,
        stop: &AtomicBool,
        report: &dyn Fn(&str),
    ) -> io::Result<()> {
        let mut pause = Duration::from_millis(100);
        while !stop.load(Ordering::SeqCst) {
            match self.session(upstream, stop, report) {
                Ok(()) => pause = Duration::from_millis(100),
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
        upstream: &Upstream,
        stop: &AtomicBool,
        report: &dyn Fn(&str),
    ) -> io::Result<()> {
        // Where each archive stands, its file closed until it is written.
        let mut writers: HashMap<String, Writer> = HashMap::new();
        // Archives that do not read -- a file of another kind, one cut
        // inside: left as they are, for an operator, and the rest go on.
        let mut broken: BTreeSet<String> = BTreeSet::new();
        let mut body = String::new();
        let all: Vec<(String, Arc<Kept>)> = lock(&self.tenants)
            .iter()
            .map(|(n, k)| (n.clone(), Arc::clone(k)))
            .collect();
        for (name, kept) in all {
            match kept.archive.writer().and_then(|mut w| w.park().map(|_| w)) {
                Ok(w) => {
                    let (at, history) = w.place();
                    body.push_str(&format!(
                        "{name} {at} {history:016x} {}\n",
                        w.wants_image() as u8
                    ));
                    writers.insert(name, w);
                }
                Err(e) => {
                    report(&format!(
                        "tenant `{name}`: its archive does not read, left as it is: {e}"
                    ));
                    broken.insert(name);
                }
            }
        }
        let mut rx = open(upstream, &body)?;
        if !matches!(rx.receive()?, NodeMessage::Node) {
            return Err(io::Error::other("the node did not say hello"));
        }
        report(&format!(
            "following the node's {} archived tenants and every one it holds",
            writers.len()
        ));
        // Tenants with writes not yet synced: each is synced once its
        // oldest has waited the archive's sync interval, and its file closed.
        let mut dirty: BTreeSet<String> = BTreeSet::new();
        let (mut taken, mut told) = (0u64, Instant::now());
        loop {
            if stop.load(Ordering::SeqCst) {
                for name in &dirty {
                    if let Some(w) = writers.get_mut(name) {
                        w.park()?;
                    }
                }
                return Ok(());
            }
            match rx.receive()? {
                // A node from before the rule holding a tenant named like a
                // device: passed over, as a broken archive's tenant is.
                NodeMessage::Hello { name, .. } if a_device(&name) && !broken.contains(&name) => {
                    report(&format!(
                        "tenant `{name}`: a device's name on Windows, no tenant's on any system \
                         since: not archived; its node is from before the rule, and reaches it \
                         once renamed by hand (docs: sharding-reference.html)"
                    ));
                    broken.insert(name);
                }
                NodeMessage::Hello {
                    name,
                    seq,
                    at,
                    lineage,
                    image,
                } if !broken.contains(&name) => {
                    // An archive that does not read is left for an operator;
                    // a disk that refused a write is tried again, as a
                    // write's failure is, from where the archives stand.
                    let given = (seq, at, lineage);
                    let mut take = |out: &mut dyn io::Write| rx.take_image(out);
                    let incoming = image.map(|len| (len, &mut take as Incoming<'_>));
                    match self.hello(&mut writers, &name, given, incoming, report) {
                        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                            report(&format!("tenant `{name}`: {e}; left as it is"));
                            writers.remove(&name);
                            broken.insert(name);
                        }
                        r => r?,
                    }
                }
                NodeMessage::Writes {
                    name,
                    first,
                    times,
                    records,
                } if !broken.contains(&name) => {
                    let Some(w) = writers.get_mut(&name) else {
                        return Err(io::Error::other(format!(
                            "the node sent tenant `{name}`'s writes before its hello"
                        )));
                    };
                    // A record that fails its sum is its tenant's alone: the
                    // tenant passed over, as one whose archive does not read
                    // is, until the stream is made again, and the others go
                    // on -- ended here, the stream made again sent the same
                    // record, and no tenant of the node was archived. What
                    // the tenant took before it is kept.
                    match self.kept(&name)?.archive.take(w, first, &times, &records) {
                        Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                            report(&format!(
                                "tenant `{name}`: {e}; not archived until the node is followed \
                                 again"
                            ));
                            if let Some(mut w) = writers.remove(&name) {
                                w.park()?;
                            }
                            dirty.remove(&name);
                            broken.insert(name);
                        }
                        r => {
                            r?;
                            taken += w.taken();
                            dirty.insert(name);
                        }
                    }
                }
                NodeMessage::Lineage { name, lineage } if !broken.contains(&name) => {
                    if let Some(w) = writers.get_mut(&name) {
                        self.kept(&name)?.archive.lineage(w, lineage)?;
                    }
                }
                NodeMessage::Gone(name, at) => {
                    if let Some(mut w) = writers.remove(&name) {
                        w.park()?;
                    }
                    dirty.remove(&name);
                    if self.root.join(&name).is_dir() {
                        let noted = self.kept(&name).and_then(|k| match gone_at(&k.archive)? {
                            Some(_) => Ok(false),
                            None => k
                                .archive
                                .note(true, at.unwrap_or_else(now_ms))
                                .map(|_| true),
                        });
                        match noted {
                            Ok(true) => report(&format!(
                                "tenant `{name}` is no longer on the node: its archive is kept, \
                                 and no longer followed"
                            )),
                            Ok(false) => {}
                            // Its presence does not read -- another tenant's,
                            // or bytes changed -- and is left for an operator,
                            // as an archive that does not read is: the others
                            // go on.
                            Err(e) if e.kind() == io::ErrorKind::InvalidData => report(&format!(
                                "tenant `{name}` is no longer on the node, which its archive \
                                 does not note: {e}"
                            )),
                            Err(e) => return Err(e),
                        }
                    }
                }
                NodeMessage::Alive => {
                    for name in std::mem::take(&mut dirty) {
                        if let Some(w) = writers.get_mut(&name) {
                            w.park()?;
                        }
                    }
                }
                NodeMessage::End(why) => return Err(io::Error::other(why)),
                NodeMessage::Node => return Err(io::Error::other("the node said hello twice")),
                // A broken tenant's: passed over.
                _ => {}
            }
            let due: Vec<String> = dirty
                .iter()
                .filter(|n| writers.get(*n).is_some_and(|w| w.due()))
                .cloned()
                .collect();
            for name in due {
                if let Some(w) = writers.get_mut(&name) {
                    w.park()?;
                }
                dirty.remove(&name);
            }
            if told.elapsed() >= Duration::from_secs(10) {
                if taken > 0 {
                    report(&format!(
                        "{taken} writes archived across the node's tenants"
                    ));
                    taken = 0;
                }
                told = Instant::now();
            }
        }
    }

    /// A tenant's hello: its archive goes on from where it says, or takes
    /// the image it sends -- in an archive of its own where the image is of
    /// a history that does not lead from the one it has.
    fn hello(
        &self,
        writers: &mut HashMap<String, Writer>,
        name: &str,
        (seq, said, lineage): (u64, u64, Vec<(u64, u64)>),
        image: Option<(u64, Incoming<'_>)>,
        report: &dyn Fn(&str),
    ) -> io::Result<()> {
        let (len, mut image) = match image {
            Some((len, take)) => (Some(len), Some(take)),
            None => (None, None),
        };
        let kept = self.kept(name)?;
        if !writers.contains_key(name) {
            writers.insert(name.into(), kept.archive.writer()?);
        }
        let w = writers.get_mut(name).expect("inserted above");
        // Not taken where the archive diverged: taken below, by the new one.
        let took = kept
            .archive
            .hello_with(w, image.as_deref_mut(), seq, lineage.clone())?;
        let kept = match took {
            Took::Went => kept,
            Took::Diverged => {
                let (at, history) = w.place();
                let aside = self.move_aside(name, &kept, history)?;
                // The copy it held is gone, if the node did not say so --
                // an archiver away as the tenant was deleted and made again
                // hears of the new one alone: by the time the node said
                // hello to it at the latest, so a restore to a moment after
                // leaves the old one out.
                let aside_line = Archive::of_tenant(&aside, self.key.clone(), name)?;
                if gone_at(&aside_line)?.is_none() {
                    aside_line.note(true, said)?;
                }
                report(&format!(
                    "tenant `{name}`: the node's copy is at change {seq} on a history that \
                     does not lead from the archive's change {at} -- restored to an earlier \
                     moment, or another tenant of the name. The archive so far is kept as \
                     {}, and a new one begins",
                    aside.display()
                ));
                let fresh = self.kept(name)?;
                let mut w = fresh.archive.writer()?;
                if fresh.archive.hello_with(&mut w, image, seq, lineage)? != Took::Went {
                    return Err(io::Error::other("a new archive refused its first image"));
                }
                writers.insert(name.into(), w);
                fresh
            }
        };
        // Held again: followed, and back from where it was gone -- the time
        // away kept, so a restore to a moment in it leaves the tenant out.
        if gone_at(&kept.archive)?.is_some() {
            kept.archive.note(false, said)?;
        }
        if let Some(len) = len {
            report(&format!(
                "tenant `{name}`: image at change {seq} ({:.1} MB)",
                len as f64 / 1e6
            ));
        }
        drop(kept);
        Ok(())
    }

    /// Moves a tenant's archive aside, to `<root>/<tenant>.<history hex>`,
    /// and puts a new one in its place: where it went.
    fn move_aside(&self, name: &str, kept: &Arc<Kept>, history: u64) -> io::Result<PathBuf> {
        let _held = lock(&kept.keeping);
        kept.moved.store(true, Ordering::SeqCst);
        let dir = self.root.join(name);
        let mut aside = self.root.join(format!("{name}.{history:016x}"));
        let mut n = 1;
        while aside.exists() {
            n += 1;
            aside = self.root.join(format!("{name}.{history:016x}-{n}"));
        }
        // Not synced: lost to a crash, the line is back in its place, which
        // the next hello finds diverged again and moves aside again. The new
        // line's first segment syncs the root (`Archive::sync_dir`, the
        // directory made), or finds a sync of it begun since the directory
        // was made (`archive::Parent`), and with it this.
        fs::rename(&dir, &aside)?;
        let fresh = Arc::new(Kept::new(&dir, self.key.clone(), name, &self.parent)?);
        lock(&self.tenants).insert(name.into(), fresh);
        Ok(aside)
    }

    /// Beside `follow`: an image of each tenant's archive's end every
    /// `every` once a write came after its last, and what a restore within
    /// `keep` does not need let go after it, until `stop` is set -- what
    /// `fennec archive` does for its one database, a tenant at a time --
    /// each line an upgrade left sealed before version 3 given its image of
    /// version 3 first ([`Self::seal_ends`]).
    pub fn keep_up(
        &self,
        every: Duration,
        keep: Option<Duration>,
        stop: &AtomicBool,
        report: &dyn Fn(&str),
    ) -> io::Result<()> {
        self.seal_ends(stop, report);
        let mut last = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(200));
            if last.elapsed() < every {
                continue;
            }
            last = Instant::now();
            self.keep_once(keep, stop, report);
        }
        Ok(())
    }

    /// As [`Self::keep_up`] begins: each followed tenant's line sealed
    /// before version 3 given the image of its end sealed in version 3
    /// that it goes on from (`Archive::seal_end`), here beside the stream.
    /// Sealed at a tenant's first write after the upgrade, as it was, a
    /// line no write reached held no file of version 3, and an older image
    /// put in meanwhile -- another tenant's, another database's under the
    /// key -- under its end's change or a later one, at a later time, was
    /// what that image was assembled from at last, and read in every
    /// restore past it (1.0's third review of version 3). Once a line, at
    /// the upgrade: an assembly of its end each, a tenant at a time, of
    /// lines no write has since reached too, which the stream would
    /// otherwise have paid at their first writes; after, a line's identity
    /// it read anyway. A tenant written before its turn is sealed by its
    /// first write, on the stream, as before, or waits for this one's
    /// image of it. A line moved aside is not: it takes no write, and a
    /// restore to a moment reads it only before the line after it began,
    /// where an image timed now is never the base. A disk's refusal leaves
    /// the line to its first write or the next start; an end that does not
    /// restore, to an operator, as the stream leaves it.
    fn seal_ends(&self, stop: &AtomicBool, report: &dyn Fn(&str)) {
        if self.key.is_none() {
            return;
        }
        let all: Vec<(String, Arc<Kept>)> = lock(&self.tenants)
            .iter()
            .map(|(n, k)| (n.clone(), Arc::clone(k)))
            .collect();
        for (name, kept) in all {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let _held = lock(&kept.keeping);
            if kept.moved.load(Ordering::SeqCst) {
                continue;
            }
            match kept.archive.seal_end() {
                Ok(Some(at)) => report(&format!(
                    "tenant `{name}`: its line, sealed before version 3, goes on from an image \
                     of its end at change {at}, sealed in version 3 here"
                )),
                Ok(None) => {}
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    report(&format!("tenant `{name}`: {e}"))
                }
                Err(e) => report(&format!(
                    "tenant `{name}`: no image of its end sealed in version 3: {e}; sealed at \
                     its next write, or as the archiver starts again"
                )),
            }
        }
    }

    /// One pass of [`Self::keep_up`] over every tenant.
    pub fn keep_once(&self, keep: Option<Duration>, stop: &AtomicBool, report: &dyn Fn(&str)) {
        let all: Vec<(String, Arc<Kept>)> = lock(&self.tenants)
            .iter()
            .map(|(n, k)| (n.clone(), Arc::clone(k)))
            .collect();
        for (name, kept) in all {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let _held = lock(&kept.keeping);
            if kept.moved.load(Ordering::SeqCst) {
                continue;
            }
            if kept.archive.take_fresh() {
                match kept.archive.consolidate() {
                    Ok(Some(seq)) => report(&format!(
                        "tenant `{name}`: image at change {seq}, taken here"
                    )),
                    Ok(None) => {}
                    Err(e) => {
                        kept.archive.mark_fresh();
                        report(&format!("tenant `{name}`: no image taken: {e}"));
                    }
                }
            }
            if let Some(keep) = keep {
                match kept.archive.prune(keep.as_millis() as u64, now_ms()) {
                    Ok((0, 0)) => {}
                    Ok((i, s)) => report(&format!(
                        "tenant `{name}`: let go of {i} images and {s} segments"
                    )),
                    Err(e) => report(&format!("tenant `{name}`: nothing let go: {e}")),
                }
            }
        }
        // The lines moved aside take no writes, and are let go of as the
        // window says as well: left out, they were kept for good.
        let Some(keep) = keep else {
            return;
        };
        for line in lines(&self.root).unwrap_or_default() {
            if line.current || stop.load(Ordering::SeqCst) {
                continue;
            }
            let pruned = line
                .archive(self.key.as_ref())
                .and_then(|a| a.prune(keep.as_millis() as u64, now_ms()));
            match pruned {
                Ok((0, 0)) => {}
                Ok((i, s)) => report(&format!(
                    "{}: let go of {i} images and {s} segments",
                    line.label
                )),
                Err(e) => report(&format!("{}: nothing let go: {e}", line.label)),
            }
        }
    }
}

impl Kept {
    /// Tenant `name`'s line in `dir`: its sealed files name the tenant.
    fn new(dir: &Path, key: Option<Key>, name: &str, parent: &Arc<Parent>) -> io::Result<Kept> {
        Ok(Kept {
            archive: Archive::in_parent(dir, key, Some(name), parent)?,
            keeping: Mutex::new(()),
            moved: AtomicBool::new(false),
        })
    }
}

/// The node's stream, asked for from where the archives stand.
pub(crate) fn open(upstream: &Upstream, places: &str) -> io::Result<Receiver> {
    let mut s = replication::connect(&upstream.addr)?;
    s.set_read_timeout(Some(replication::SILENCE))?;
    s.set_write_timeout(Some(replication::SILENCE))?;
    let request = format!(
        "POST /_replication/tenants?sums=1 HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\n\
         Content-Type: text/plain\r\nContent-Length: {}\r\n\r\n",
        fennec_http::dial::authority(&upstream.addr),
        upstream.token.as_str(),
        places.len()
    );
    // Head and body in one write: over TLS, one plaintext.
    fennec_http::http::write_parts(&mut s, request.as_bytes(), places.as_bytes())?;
    let mut r = BufReader::with_capacity(MESSAGE + 64, s);
    let (status, length) = read_head(&mut r)?;
    replication::answered(&mut r, status, length, "node")?;
    Ok(Receiver { r, unread: 0 })
}

/// What a node sends of each kind of message on its stream of every
/// tenant, at the most: a primary's bound for the kind
/// ([`replication::LONGEST`], [`replication::SHORT`]) and a tenant's name
/// before it, 256 bytes at the most; `None` for a kind it never sends.
fn node_sends(tag: u8) -> Option<u64> {
    let named = 256;
    match tag {
        b'I' | b'W' => Some(replication::LONGEST + named),
        b'N' | b'H' | b'L' | b'G' | b'K' | b'E' => Some(replication::SHORT + named),
        _ => None,
    }
}

pub(crate) struct Receiver<R = BufReader<fennec_http::dial::Stream>> {
    r: R,
    /// The bytes of an image a hello announced that are still on the
    /// stream: passed over before the next message, where nothing took them
    /// -- a tenant passed over, or one whose image was refused part way.
    unread: u64,
}

/// A node's answer read off `r` as its archiver reads it -- the head, then
/// each message held to its kind's bound and decoded -- until one is
/// refused or the bytes end: how many messages it read, and what ended it.
/// The fuzzer's `stream` target (`crates/fennec-fuzz`) hands it what a
/// stand-in at a node's address could send.
#[doc(hidden)]
#[deny(clippy::arithmetic_side_effects)]
pub fn read_answer(r: &mut impl BufRead) -> (usize, io::Error) {
    let mut n = 0;
    match read_each(r, &mut n) {
        Err(e) => (n, e),
        Ok(never) => match never {},
    }
}

#[deny(clippy::arithmetic_side_effects)]
fn read_each(r: &mut impl BufRead, n: &mut usize) -> io::Result<std::convert::Infallible> {
    let (status, length) = read_head(r)?;
    replication::answered(r, status, length, "node")?;
    let mut rx = Receiver { r, unread: 0 };
    loop {
        rx.receive()?;
        // One a message read, its 9-byte head at least: 2^64 of them are
        // more bytes than a stream carries.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *n += 1;
        }
    }
}

impl<R: BufRead> Receiver<R> {
    /// The image the last hello announced, copied into `out` as it comes
    /// and checked as it streams (`replication::take_image`); what it left
    /// unread, refused part way, is passed over before the next message.
    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn take_image(&mut self, out: &mut dyn io::Write) -> io::Result<()> {
        let (taken, left) = replication::taken_of(&mut self.r, self.unread, out);
        self.unread = left;
        taken
    }

    #[deny(clippy::arithmetic_side_effects)]
    pub(crate) fn receive(&mut self) -> io::Result<NodeMessage> {
        let bad = || io::Error::other("the node sent a message it should not");
        if self.unread > 0 {
            let n = std::mem::take(&mut self.unread);
            replication::passed_over(&mut self.r, n)?;
        }
        let (tag, body) = read_kind(&mut self.r, node_sends)?;
        let named = |body: &[u8]| -> io::Result<(String, usize)> {
            let n = *body.first().ok_or_else(bad)? as usize;
            let name = body.get(1..1 + n).ok_or_else(bad)?;
            let name = std::str::from_utf8(name).map_err(|_| bad())?;
            // Shaped, no path's escape. A device's name -- a tenant of a
            // node from before the rule -- the loop passes over: refused
            // here, it ended the stream of every tenant.
            if !shaped(name) {
                return Err(bad());
            }
            Ok((name.to_string(), 1 + n))
        };
        Ok(match tag {
            b'N' => {
                if body.first() != Some(&replication::VERSION) {
                    return Err(io::Error::other("the node speaks another protocol"));
                }
                NodeMessage::Node
            }
            b'H' => {
                let (name, at) = named(&body)?;
                let h = &body[at..];
                if h.len() < 26 || h[0] != replication::VERSION {
                    return Err(io::Error::other("the node speaks another protocol"));
                }
                let lineage = History::decode(&h[26..])
                    .map_err(|e| io::Error::other(e.to_string()))?
                    .lineage;
                let seq = u64_at(h, 2);
                let at = u64_at(h, 18);
                let image = match h[1] {
                    // Its name read, its image left on the stream to be
                    // taken as it comes: read whole, a tenant's image was
                    // the tenant in the archiver's memory.
                    1 => {
                        let (tag, len) = kind_head(&mut self.r, node_sends)?;
                        let mut n = [0u8; 1];
                        io::Read::read_exact(&mut self.r, &mut n)?;
                        let mut prefix = vec![n[0]; 1 + n[0] as usize];
                        io::Read::read_exact(&mut self.r, &mut prefix[1..])?;
                        let (of, at) = named(&prefix)?;
                        let left = len.checked_sub(at as u64);
                        if tag != b'I' || of != name || left.is_none() {
                            return Err(io::Error::other("the node promised an image"));
                        }
                        self.unread = left.unwrap_or(0);
                        Some(self.unread)
                    }
                    _ => None,
                };
                NodeMessage::Hello {
                    name,
                    seq,
                    at,
                    lineage,
                    image,
                }
            }
            // The arm's one sum, its times' places: `i` is below `n`, and
            // `16 + 8 * n` the body holds, tested before them. Taken into a
            // `let`, the struct moved the function's stack slots.
            #[allow(clippy::arithmetic_side_effects)]
            b'W' => {
                let (name, at) = named(&body)?;
                let w = &body[at..];
                let n = w.get(8..16).ok_or_else(bad)?;
                let n = u64::from_le_bytes(n.try_into().unwrap()) as usize;
                let records_at = n
                    .checked_mul(8)
                    .and_then(|b| b.checked_add(16))
                    .ok_or_else(bad)?;
                if w.len() < records_at {
                    return Err(bad());
                }
                NodeMessage::Writes {
                    name,
                    first: u64_at(w, 0),
                    times: (0..n).map(|i| u64_at(w, 16 + 8 * i)).collect(),
                    records: w[records_at..].to_vec(),
                }
            }
            b'L' => {
                let (name, at) = named(&body)?;
                let lineage = History::decode(&body[at..])
                    .map_err(|e| io::Error::other(e.to_string()))?
                    .lineage;
                NodeMessage::Lineage { name, lineage }
            }
            b'G' => {
                let (name, at) = named(&body)?;
                // Past a name's length byte and the name: 256 at most.
                #[allow(clippy::arithmetic_side_effects)]
                let when = body.get(at..at + 8).map(|_| u64_at(&body, at));
                NodeMessage::Gone(name, when)
            }
            b'K' => NodeMessage::Alive,
            // Into a log line: cut and escaped, as a primary's are.
            b'E' => NodeMessage::End(replication::peer_words(&body)),
            _ => return Err(bad()),
        })
    }
}

/// The node behind `url`: `http://host:port`, nothing after it -- the
/// stream of every tenant hangs off the node, not a tenant.
pub fn node_upstream(url: &str, token: String) -> Result<Upstream, String> {
    Upstream::check_node(url).map_err(|_| {
        format!(
            "a node is http://host:port, not `{url}`: its tenants are archived over its own stream"
        )
    })?;
    Upstream::new(url, token)
}

/// What a restore of every tenant did with one.
#[derive(Debug)]
pub enum Restoring {
    /// Restored, to this change, from this line (its directory's name).
    Restored(u64, String),
    /// Passed over: the node said it was gone then, from this time.
    Gone(u64),
    /// Passed over: its archive began after the moment, so it was not
    /// archived then.
    NotYet,
    /// Refused: its archive began by then, but what it held of the moment
    /// was let go of (`--keep`); its oldest image kept is from this time.
    LetGo(u64),
    Failed(String),
}

/// Every tenant archived under `root` as it stood at `to` -- the end, or a
/// moment -- into `<out>/<tenant>.fennec`, a directory a node serves: the
/// tenants the node held then, each from the line of its history that began
/// last by then. A tenant the node said was gone then -- deleted, or living
/// on another node -- is passed over, and so is one archived only after it;
/// one whose moment the archive let go of is refused, never passed over. A
/// file there already is not written over. A change names one database's,
/// not a node's, and is refused.
pub fn restore_all(
    root: &Path,
    out: &Path,
    to: crate::archive::Target,
    key: Option<&Key>,
) -> io::Result<Vec<(String, Restoring)>> {
    use crate::archive::Target;
    if let Target::Change(_) = to {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a change names one database's: a node's tenants are restored to a moment",
        ));
    }
    // The root read before the output is made: a root not there left an
    // empty directory at the output's name.
    let read = root_lines(root)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", root.display())))?;
    let mut by_tenant: BTreeMap<String, Vec<Line>> = BTreeMap::new();
    for line in read {
        by_tenant.entry(line.tenant.clone()).or_default().push(line);
    }
    let made = !out.is_dir();
    fennec_core::fs::create_dir_private(out)?;
    // Its name durable too, as each file restored into it is
    // (`Archive::restore`): lost to a crash, it took them all along.
    if made {
        fennec_core::fs::sync_dir(out).map_err(|e| io::Error::other(e.to_string()))?;
    }
    let mut done = Vec::new();
    for (name, lines) in by_tenant {
        let file = out.join(format!("{name}.fennec"));
        let outcome = match to {
            Target::Time(at) => restore_at(&lines, &file, at, key),
            _ => match lines.iter().find(|l| l.current) {
                Some(l) => match l.archive(key).and_then(|a| gone_at(&a)) {
                    Ok(Some(t)) => Restoring::Gone(t),
                    Ok(None) => restore_line(l, &file, to, key),
                    Err(e) => Restoring::Failed(format!("{}: {e}", l.label)),
                },
                None => {
                    Restoring::Failed("no line of it is followed, only lines moved aside".into())
                }
            },
        };
        done.push((name, outcome));
    }
    Ok(done)
}

/// A tenant at moment `at`: the line that began last by then. When each
/// began and whether it was gone are read from its sealed files where it is
/// sealed ([`Archive::began`], [`Archive::presence`]): its plain files
/// edited would choose another line, or none.
fn restore_at(lines: &[Line], file: &Path, at: u64, key: Option<&Key>) -> Restoring {
    let mut chosen: Option<(u64, &Line)> = None;
    for line in lines {
        match line.archive(key).and_then(|a| a.began()) {
            Ok(Some(b)) if b <= at && chosen.is_none_or(|c| b > c.0) => chosen = Some((b, line)),
            Ok(_) => {}
            Err(e) => return Restoring::Failed(format!("{}: {e}", line.label)),
        }
    }
    let Some((_, line)) = chosen else {
        return Restoring::NotYet;
    };
    let away = line
        .archive(key)
        .and_then(|a| Ok((away_at(&a, at)?, a.first_image_time()?)));
    match away {
        Ok((Some(t), _)) => Restoring::Gone(t),
        Ok((None, Some(f))) if f > at => Restoring::LetGo(f),
        Ok(_) => restore_line(line, file, crate::archive::Target::Time(at), key),
        Err(e) => Restoring::Failed(format!("{}: {e}", line.label)),
    }
}

fn restore_line(
    line: &Line,
    file: &Path,
    to: crate::archive::Target,
    key: Option<&Key>,
) -> Restoring {
    let failed = |e: io::Error| Restoring::Failed(format!("{}: {e}", line.label));
    // What the line's archive refuses -- no image to start from, a moment
    // it does not hold, a segment that does not read, a write in none, an
    // image its key does not open (`Archive::plan`) -- is asked before the
    // file's lock where nothing is at its name, and so is a database at a
    // name the restore writes at (`archive::sides_free`): taken first, the
    // refusal left `<tenant>.fennec.lock` beside no file in the directory
    // restored into, and a lock file is never removed
    // (docs/design/engine.md#single-writer). Where something is there, the
    // lock comes first, as the look below asks under it.
    let at = fennec_core::fs::resolved(file);
    let plan = || {
        crate::archive::sides_free(&at, crate::archive::RESTORE_SIDES)?;
        let a = line.archive(key)?;
        Ok((a.plan(to)?, a))
    };
    let planned = match file.symlink_metadata().is_ok() || fennec_core::fs::anything_beside(&at) {
        true => None,
        false => match plan() {
            Ok(planned) => Some(planned),
            Err(e) => return failed(e),
        },
    };
    // Under the file's lock, asked and renamed in place, as a node installs
    // a tenant: a node serving `out` that made the name meanwhile, or a
    // shell over it, would have the file renamed from under it.
    let _held = match fennec_abi::lock::hold(file) {
        Ok(held) => held,
        Err(e) => return Restoring::Failed(format!("{}: {e}", file.display())),
    };
    let there = |file: &Path, how: &str| {
        Restoring::Failed(format!(
            "{how}{} is there already: restore into an empty directory",
            file.display()
        ))
    };
    if file.exists() {
        return there(file, "");
    }
    // A tenant a power cut left half swapped there is met as its open
    // meets it (`fennec_core::fs::finish_swap`): its image that reads whole
    // is the tenant there, finished and said; what the open refuses is
    // kept for a person, refused in its words. Restored over by the name,
    // the node's next start removed what a refusal kept.
    match fennec_core::fs::finish_swap(&fennec_core::fs::resolved(file)) {
        Ok(None) => {}
        Ok(Some(taken)) => return there(file, &format!("{}; ", taken.said(&file.display()))),
        Err(e) => return Restoring::Failed(e.to_string()),
    }
    let restored = match planned {
        Some((plan, a)) => a.restore_planned(file, plan),
        None => line.archive(key).and_then(|a| a.restore(file, to)),
    };
    match restored {
        Ok(r) => Restoring::Restored(r.seq, line.label.clone()),
        Err(e) => failed(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tenant gone and back twice, the node's clock set back between: the
    /// times out of order, the last line noted by a moment decides. Plain,
    /// and sealed: then nothing of it is in the clear, and it is read only
    /// as its tenant's.
    #[test]
    fn presence_is_read_past_a_clock_set_back() {
        let key = Key::from_hex(&"ab".repeat(32)).unwrap();
        for key in [None, Some(key)] {
            let dir = std::env::temp_dir().join(format!(
                "fennec-presence-{}-{}",
                std::process::id(),
                std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
            ));
            let a = Archive::of_tenant(&dir, key.clone(), "acme").unwrap();
            for (gone, at) in [(true, 100), (false, 300), (true, 250), (false, 260)] {
                a.note(gone, at).unwrap();
            }
            assert_eq!(away_at(&a, 50).unwrap(), None);
            assert_eq!(away_at(&a, 150).unwrap(), Some(100));
            assert_eq!(away_at(&a, 255).unwrap(), Some(250));
            // Back by then: read up to the first line past it, gone.
            assert_eq!(away_at(&a, 270).unwrap(), None);
            assert_eq!(away_at(&a, 400).unwrap(), None);
            assert_eq!(gone_at(&a).unwrap(), None);
            let stored = fs::read(dir.join("presence")).unwrap();
            assert_eq!(stored.windows(4).any(|w| w == b"gone"), key.is_none());
            if key.is_some() {
                let other = Archive::of_tenant(&dir, key.clone(), "xeno").unwrap();
                let e = other.presence().unwrap_err().to_string();
                assert!(
                    e.contains("tenant `acme`'s file, in the archive of tenant `xeno`"),
                    "{e}"
                );
            }
            let _ = fs::remove_dir_all(dir);
        }
    }

    /// An archive root holding a tenant named like a device, archived
    /// before the rule: its lines passed over, said, the rest listed. Made
    /// on a Unix alone, a Windows before 11 reading `con` as the console.
    #[cfg(unix)]
    #[test]
    fn a_device_s_archive_is_passed_over() {
        let root = std::env::temp_dir().join(format!(
            "fennec-archive-lines-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        for d in [
            "acme",
            "acme.00000000000000ff",
            "con",
            "con.00000000000000ff",
            "Bad",
        ] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let read: Vec<String> = lines(&root).unwrap().into_iter().map(|l| l.label).collect();
        assert_eq!(read, ["acme", "acme.00000000000000ff"]);
        let _ = fs::remove_dir_all(root);
    }

    /// A record of one tenant's that fails its checksum on its way passes
    /// over that tenant alone, said: the others are archived on in the same
    /// stream. Ending the stream instead had the node send the same record
    /// again on the next, and no tenant of the node was archived.
    #[test]
    fn a_record_that_fails_its_checksum_passes_over_its_tenant_alone() {
        use fennec_http::tenants::{Replicated, Tenant, Tenants};
        let d = std::env::temp_dir().join(format!(
            "fennec-node-archive-sum-{}-{}",
            std::process::id(),
            UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let tenants = Arc::new(Tenants::new(d.join("node")).unwrap().with_replication(
            Replicated {
                token: "repl".into(),
                buffer: 8 << 20,
                upstream: None,
                sync_on_write: true,
            },
        ));
        let cfg = fennec_http::Config {
            addr: "127.0.0.1:0".into(),
            sync_on_write: true,
            ..fennec_http::Config::default()
        };
        let server = fennec_http::Server::with_tenants(Arc::clone(&tenants), cfg);
        let listener = server.bind().unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let _ = server.serve_on(listener);
        });
        let exec = |t: &Tenant, sql: &str| {
            let durable = {
                let mut g = t.db.write().unwrap();
                g.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
                g.flush().unwrap()
            };
            if let Some(durable) = durable {
                durable().unwrap();
            }
        };
        let seq = |t: &Tenant| t.db.read().unwrap().change_seq();
        let made = |name: &str| {
            let t = tenants.create(name).unwrap();
            exec(&t, "create collection notes (n int)");
            exec(&t, "put notes {n: 1}");
            t
        };
        let (bad, good) = (made("bad"), made("good"));

        let root = d.join("root");
        let said: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let archiver = {
            let (root, stop, said) = (root.clone(), Arc::clone(&stop), Arc::clone(&said));
            std::thread::spawn(move || {
                let upstream = node_upstream(&url, "repl".into()).unwrap();
                NodeArchive::new(&root, None)?
                    .follow(&upstream, &stop, &|m| lock(&said).push(m.to_string()))
            })
        };
        let probe = d.join("probe.fennec");
        let until = |what: &str, mut cond: Box<dyn FnMut() -> bool + '_>| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while !cond() {
                assert!(Instant::now() < deadline, "{what}: {:?}", lock(&said));
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let restores_to = |name: &str| {
            let _ = fs::remove_file(&probe);
            Archive::new(root.join(name))
                .and_then(|a| a.restore(&probe, crate::archive::Target::End))
                .map_or(0, |r| r.seq)
        };
        for t in [&bad, &good] {
            let at = seq(t);
            until("archived", Box::new(|| restores_to(t.name()) >= at));
        }

        // A record of `bad`'s, its body changed on its way.
        let at = seq(&bad);
        let mut damaged = fennec_core::engine::record(1, 0, b"a schema, damaged");
        damaged[3] ^= 1;
        let feed = bad.repl.as_ref().and_then(|r| r.feed()).unwrap();
        feed.push_durable(at + 1, &damaged);
        until(
            "the damage said",
            Box::new(|| {
                lock(&said)
                    .iter()
                    .any(|m| m.contains("tenant `bad`") && m.contains("fails its checksum"))
            }),
        );
        for n in 2..4 {
            exec(&good, &format!("put notes {{n: {n}}}"));
            let now = seq(&good);
            until("good archived on", Box::new(|| restores_to("good") >= now));
        }
        stop.store(true, Ordering::SeqCst);
        archiver.join().unwrap().unwrap();
        let said = lock(&said).clone();
        assert!(
            !said.iter().any(|m| m.contains("connecting again")),
            "the stream went on: {said:?}"
        );
        assert_eq!(restores_to("bad"), at);
        let _ = fs::remove_dir_all(&d);
    }
}
