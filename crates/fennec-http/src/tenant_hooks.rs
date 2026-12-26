//! A tenant node's webhook secrets (`docs/design/named-statements.md`,
//! *Where the secret lives*): each tenant's hooks in `<tenant>.hooks`
//! beside its file, kept in the node's memory beside the registry -- never
//! in the tenant's database, an archive, a log, a trace or an answer but
//! `hook-secrets`' -- so an event to `/t/<tenant>/_hooks/<name>` is
//! verified before the tenant is looked up, and a forged one opens none.
//!
//! **Bound to its file, as `.instance` is.** The sidecar's first line names
//! the file it was written for -- its device, inode and birth time
//! ([`crate::instance::binding`]) -- held to its inode, to its birth time
//! only where the node that wrote it and the one reading it both read one
//! (0.2.0's Linux binary, musl, reads none), and on a Unix never to its
//! device, which a restart may number anew ([`crate::instance::same`]);
//! and every way of fennec's that makes,
//! removes or replaces a tenant's file puts it away first, synced: a
//! create, an install, a follow, a delete, a reclaim, `fennec restore`,
//! `backup --force` and `unseal` ([`Store::put_away`], [`put_away_beside`]).
//! One naming another file is never adopted: read as the node starts, or
//! held in memory as the tenant opens -- a file a restore put in its place
//! under a running node, whose memory no `fennec restore` reaches -- it is
//! out of memory, its sidecar set aside and logged ([`Store::opened`],
//! [`Store::set_aside`]), and an event verified before that open against
//! the set no longer held is the one 401 ([`Store::is_current`]). So a set
//! a deleted tenant left -- a failed remove, a crash between two removals,
//! a binary from before -- never arms a later tenant of its name; and set
//! aside, never removed, a set a binding judged wrongly keeps its secrets
//! for its operator, of which no router keeps a copy -- its line asking
//! that they be set again from it only onto a file that is the tenant's
//! own, which the node cannot tell from another owner's. Each image the
//! node's own renames put in the file's place -- a `compact`'s, a
//! checkpoint's, one a follower took of its primary -- is named beside the
//! file before the rename, as `.instance` names it, synced
//! ([`Store::swapping`]), so a node dying at any moment of one leaves a set
//! naming the file there; and the file before is named no more from the
//! tick after a compact, a follower's hello, which comes once its image is
//! in place, the tenant's close or the next start ([`Store::rebind`]). A
//! promotion keeps the set; a follow drops it, and the router sends it
//! again once the copy follows.
//!
//! **Set by the node's admin token alone.** `PUT
//! /_admin/tenants/<t>/hooks/<name>` (`{scheme, secrets, keep, tolerance,
//! key, max_body}`) and `DELETE` change one hook, refused (400) as a hooks
//! file's line is at a server's start -- an empty or malformed secret above
//! all -- naming the field, never its value, and refused (409) while the
//! tenant is frozen, a move under way; `GET /_admin/tenants/<t>/hooks`
//! lists names, schemes, bounds and when each was set, never a secret nor
//! anything computed from one. `GET /_admin/tenants/<t>/hook-secrets`
//! answers the set whole with its version, the one answer holding a
//! secret, for the router to copy onto a copy lacking it, and `PUT` there
//! installs one whole. A set's version is minted at random at each change
//! and carried by a copy: two copies holding one version hold one set. A
//! tenant holds [`MOST_HOOKS`] hooks at most, its set written out
//! [`MOST_BYTES`] at most, so a set always fits the head a move across
//! regions carries it in.
//!
//! The sidecar: `1 <device> <inode> <birth ns>` and, where a swap wrote it,
//! ` next <device> <inode> <birth ns>` on that line, which 0.2.0 reads the
//! first three numbers of; `version <16 hex>`, then the set as
//! `hook-secrets` answers it, which [`Store::install`]'s reader reads. A
//! later layout raises the number, which this one reads as no
//! set. One that does not read -- that layout, a file cut short or changed
//! by hand, a rule another binary reads otherwise -- one naming another
//! file than the tenant's or none, and one whose tenant's file could not be
//! looked at, is set aside as `<t>.hooks.unread`, never removed nor written
//! over ([`Store::set_aside`]): no router keeps a secret, so it may be the
//! only copy. A `github` hook 0.2.0 saved with `key delivery` reads, kept
//! as it was and its events refused ([`hooks::Hook::delivery`]), its
//! listings saying it is not armed ([`Store::armed`]).

use crate::crypto::{wipe_text, HmacKey, Secret};
use crate::hooks::{self, Check, Hook, Scheme, CEILING};
use crate::http::Request;
use crate::instance::{self, Binding, Bound};
use crate::tenants::Refused;
use fennec_core::prelude::Value;
use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};

/// The sidecar's layout.
const LAYOUT: &str = "1";

/// What its first line says before the image a swap was about to rename
/// over the file it names ([`Store::swapping`]).
const NEXT: &str = "next";

/// What a sidecar names: the file it was written for, and the image a swap
/// was about to rename over that file, the same tenant's once it had.
type Named = (Binding, Option<Binding>);

fn names((bound, next): Named, file: Binding) -> bool {
    instance::same(bound, file) || next.is_some_and(|n| instance::same(n, file))
}

/// The hooks a tenant holds at most.
pub const MOST_HOOKS: usize = 64;

/// The bytes a tenant's set takes at most as `hook-secrets` answers it: in
/// base64 a third more, 43 KiB, under the 64 KiB head a move across
/// regions carries it in (`Fennec-Hook-Secrets`) beside its others. A
/// secret's length has no bound of its own -- GitHub's is its user's
/// choice -- so the set's is the one held.
pub const MOST_BYTES: usize = 32 << 10;

/// A JSON body's fields as a hooks file's options: the field, and the
/// option word it is.
const OPTIONS: [(&str, &str); 4] = [
    ("keep", "keep"),
    ("tolerance", "tolerance"),
    ("key", "key"),
    ("max_body", "max-body"),
];

/// A set holding no hook, as `hook-secrets` answers it.
const NO_SET: &str = "{\"version\":null,\"hooks\":{}}";

/// A node's tenants' hooks, kept beside its registry.
pub struct Store {
    dir: PathBuf,
    /// The process's own key for a secret that is not there: a tenant
    /// missing, a hook missing, a second secret ([`hooks::verified`]).
    stand_in: [HmacKey; 2],
    /// The widest ceiling of any hook this node held since it started,
    /// [`CEILING`] at least: every event's HMACs run over its body up to
    /// it, whatever tenant and hook its path names.
    widest: AtomicUsize,
    /// The node's `--max-body`, which a hook's own ceiling stays under.
    max_body: AtomicUsize,
    sets: RwLock<HashMap<String, Entry>>,
    /// Held across every change of a set -- its sidecar written or unlinked
    /// and synced, then its entry swapped -- so two never interleave
    /// ([`Store::changing`]). The map's write lock is taken for the swap
    /// alone, after the sync: a read of the sets -- an event's `verify`, a
    /// listing's `armed`, every tenant's -- never waits on one tenant's
    /// fsync, which it did while the map's lock was held across it. A swap
    /// waits for it with its tenant's database and [`Bound`] locked
    /// ([`Store::swapping`]): nothing that holds it asks for either.
    writing: Mutex<()>,
}

/// [`Store::writing`] held: what a change of a set takes before it reads
/// the entry it changes.
type Changing<'a> = MutexGuard<'a, ()>;

/// Why a sidecar is not taken as the tenant's, each set aside, never
/// removed ([`Store::set_aside`]), and said apart in its log line.
#[derive(Clone, Copy)]
enum Unread {
    /// It does not read, or the tenant's file could not be looked at:
    /// nothing says it is not the tenant's set.
    Unread(&'static str),
    /// It names another file than the tenant's, or none: the tenant's own
    /// file restored or copied by hand -- or another owner's file of the
    /// name, made after the tenant went, into which the set's secrets, set
    /// again, would verify the first owner's deliveries. The node cannot
    /// tell which; its log line asks the operator to ([`ASKED`]).
    Bound(&'static str),
}

/// What the line setting aside a set naming another file, or none, asks of
/// its operator, who alone can tell the tenant's own file from another
/// owner's: set again onto another's, the set arms the very tenant its
/// binding refused. Until such a set was set aside rather than unlinked, a
/// set aside was only ever the tenant's, and the runbook's "set the hooks
/// again from it" asked nothing more.
const ASKED: &str = "set them again from it only if the file there is the tenant's own, \
                     restored or copied, and remove it if the file is another owner's";

struct Entry {
    set: Arc<Set>,
    /// What the sidecar names.
    bound: Named,
    /// The open of the tenant's file that found it bound to that file, or
    /// that set it while open ([`Store::opened`]): only that open's own
    /// renames carry it ([`Store::swapping`]). 0 for none.
    held: u64,
    /// Whether the log says its sidecar could not be written to name what
    /// `bound` does: said once, however many ticks try ([`Store::rebind`]).
    said: bool,
}

/// A tenant's hooks, as one version.
pub struct Set {
    version: u64,
    hooks: Vec<Hook>,
    kept: Vec<Kept>,
}

/// A hook as its tenant's set keeps it: what its `PUT` gave, to write the
/// sidecar and the export from.
#[derive(Clone)]
struct Kept {
    /// When it was set, in milliseconds.
    set_ms: i64,
    /// Its secrets as its sender shows them, wiped as a set that held
    /// them is let go.
    secrets: Vec<Secret>,
    /// Its options as given: the option word and its value, one word.
    opts: Vec<(&'static str, String)>,
}

/// An event that verified against a tenant's set: what `route_tenant`
/// hands the take, the set held whatever a `PUT` makes of it meanwhile.
pub struct Verified {
    set: Arc<Set>,
    at: usize,
    /// `hook.at`, in milliseconds.
    pub at_ms: Option<i64>,
}

impl Verified {
    pub fn hook(&self) -> &Hook {
        &self.set.hooks[self.at]
    }
}

impl Store {
    /// The node's store over `dir`, each `<tenant>.hooks` there read and
    /// held to the file it names: one naming another, or none, or that does
    /// not read, set aside, logged, never removed ([`Self::set_aside`]); a
    /// sidecar a crash left half written removed, a device's name passed
    /// over, said. Refused where the system's randomness cannot be read: a
    /// stand-in key is never the clock's.
    pub fn open(dir: &Path) -> io::Result<Store> {
        let key = hooks::stand_in().map_err(io::Error::other)?;
        let store = Store {
            dir: dir.to_path_buf(),
            stand_in: [key.clone(), key],
            widest: AtomicUsize::new(CEILING),
            max_body: AtomicUsize::new(usize::MAX),
            sets: RwLock::new(HashMap::new()),
            writing: Mutex::new(()),
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Ok(store);
        };
        for e in entries.flatten() {
            let file = e.file_name();
            let Some(file) = file.to_str() else {
                continue;
            };
            // Cut short by a crash before its rename: secrets no set holds,
            // which nothing would take away after.
            if let Some(name) = file.strip_suffix(".hooks.writing") {
                if crate::tenants::listed(name, dir, file) {
                    let _ = std::fs::remove_file(e.path());
                }
                continue;
            }
            let Some(name) = file.strip_suffix(".hooks") else {
                continue;
            };
            if !crate::tenants::listed(name, dir, file) {
                continue;
            }
            match store.read(name) {
                Ok(entry) => {
                    store.widen(&entry.set);
                    refusing(name, &entry.set);
                    store.write_map().insert(name.to_string(), entry);
                    // One a kill left naming a swap's two files, its
                    // tenant's alone from here ([`Self::read`]).
                    store.rebind(name, 0);
                }
                Err(why) => store.set_aside(&store.changing(), name, why),
            }
        }
        if !store.read_map().is_empty() {
            hooks::serving();
        }
        Ok(store)
    }

    /// Holds a hook's own ceiling under the node's `--max-body`.
    pub fn set_max_body(&self, max_body: usize) {
        self.max_body.store(max_body, Ordering::Relaxed);
    }

    fn read_map(&self) -> std::sync::RwLockReadGuard<'_, HashMap<String, Entry>> {
        self.sets.read().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether tenant `name` holds a set.
    pub(crate) fn holds(&self, name: &str) -> bool {
        self.read_map().contains_key(name)
    }

    /// For the swap of an entry alone, under [`Self::changing`], never
    /// across a write or a sync of a sidecar.
    fn write_map(&self) -> std::sync::RwLockWriteGuard<'_, HashMap<String, Entry>> {
        self.sets.write().unwrap_or_else(|e| e.into_inner())
    }

    /// Taken before a change of a set reads the entry it changes, and held
    /// through its sidecar's sync and its swap in memory.
    fn changing(&self) -> Changing<'_> {
        self.writing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.hooks"))
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.fennec"))
    }

    fn widen(&self, set: &Set) {
        for h in &set.hooks {
            self.widest.fetch_max(h.ceiling, Ordering::Relaxed);
        }
    }

    /// The event `req` sent to `tenant`'s hook `hook`, verified at `now_ms`
    /// against the set in memory, or the first check it failed: the same
    /// work whatever is missing -- the tenant, its set, the hook -- and no
    /// tenant opened.
    pub fn verify(
        &self,
        tenant: &str,
        hook: &str,
        req: &Request,
        now_ms: i64,
    ) -> Result<Verified, Check> {
        let set = self.read_map().get(tenant).map(|e| Arc::clone(&e.set));
        let at = set
            .as_ref()
            .and_then(|s| s.hooks.iter().position(|h| h.name == hook));
        let found = set.as_ref().zip(at).map(|(s, i)| &s.hooks[i]);
        let widest = self.widest.load(Ordering::Relaxed);
        let at_ms = hooks::verified(found, &self.stand_in, widest, req, now_ms)?;
        match (set, at) {
            (Some(set), Some(at)) => Ok(Verified { set, at, at_ms }),
            _ => Err(Check::Hook),
        }
    }

    /// Whether `v`, verified before its tenant was looked up, verified
    /// against the set `tenant` holds now: not where the tenant's open put
    /// that set away -- one naming another file than the one opened -- nor
    /// where a change replaced it since, either of which is the one 401.
    pub fn is_current(&self, tenant: &str, v: &Verified) -> bool {
        (self.read_map().get(tenant)).is_some_and(|e| Arc::ptr_eq(&e.set, &v.set))
    }

    /// Whether `tenant`'s set holds hook `hook`, and if so whether it was
    /// kept with `key delivery` ([`Hook::delivery`]).
    fn held(&self, tenant: &str, hook: &str) -> Option<bool> {
        let map = self.read_map();
        let set = &map.get(tenant)?.set;
        set.hooks
            .iter()
            .find(|h| h.name == hook)
            .map(|h| h.delivery)
    }

    /// Whether `tenant`'s hook `hook` takes an event that verifies: its set
    /// holds the hook, not kept with `key delivery` -- what the listings'
    /// `armed` says, and the log as a tenant opens. A hook so kept holds a
    /// secret but every event of it that verifies is refused (409): asking
    /// only whether the set names it listed such a hook armed.
    pub fn armed(&self, tenant: &str, hook: &str) -> bool {
        self.held(tenant, hook) == Some(false)
    }

    /// The sidecar read and held to the file it names, or why not.
    fn read(&self, name: &str) -> Result<Entry, Unread> {
        // Every secret of the set, wiped as it is let go, whichever way
        // the read ends.
        let text: Secret = std::fs::read_to_string(self.path(name))
            .map_err(|_| Unread::Unread("could not be read"))?
            .into();
        let mut lines = text.splitn(3, '\n');
        let mut first = lines.next().unwrap_or("").split(' ');
        if first.next() != Some(LAYOUT) {
            return Err(Unread::Unread("are of a layout this node does not read"));
        }
        let Some(bound) = instance::words(&mut first) else {
            return Err(Unread::Unread("name no file it can read"));
        };
        let next = first.next().filter(|w| *w == NEXT);
        let next = next.and_then(|_| instance::words(&mut first));
        // A set naming another file than the one at the tenant's place, or
        // none, is no longer the tenant's as far as this node can tell; an
        // error but `NotFound` -- a directory on the way the node may not
        // search, a file where a directory should be, a link that loops, an
        // I/O error that passes -- says nothing of whose it is. Each is set
        // aside, never removed: no router keeps a secret, and a judgment
        // gone wrong -- a device a restart numbered anew, compared until
        // #730's review found it -- unlinked the only copy. On Windows the
        // binding is read through an open asking no access, which no other
        // handle's sharing refuses (`fennec_abi::lock::file_id`).
        let now = match instance::binding(&self.file(name)) {
            Ok(now) if names((bound, next), now) => now,
            Ok(_) => return Err(Unread::Bound("name another file than the tenant's")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Unread::Bound("lie beside no file of the tenant"))
            }
            Err(_) => return Err(Unread::Unread("name a file the node could not look at")),
        };
        // The version line is a reader's: the set holds its own.
        let set = lines.nth(1).unwrap_or("");
        match self.set_of(set.as_bytes(), usize::MAX) {
            Ok(Some(set)) => Ok(Entry {
                set: Arc::new(set),
                // Of a swap's two files, the one it left is the tenant's:
                // the next [`Self::rebind`] names it alone.
                bound: (bound, next.map(|_| now)),
                held: 0,
                said: false,
            }),
            Ok(None) => Err(Unread::Unread("hold no hook")),
            Err(_) => Err(Unread::Unread("hold a set that does not read")),
        }
    }

    /// The sidecar's text for a set of `version`, `json` as exported, bound
    /// to `bound`: every secret of the set, wiped as it is let go, made in
    /// one block with room for all of it -- a `format!`'s grew, each block
    /// it left freed with what it held.
    fn text((bound, next): Named, version: u64, json: &str) -> Secret {
        use std::fmt::Write;
        // The head: six numbers of 39 digits at the most (Windows
        // bindings'), the version's 16 and the words between.
        let mut text = String::with_capacity(LAYOUT.len() + 288 + json.len());
        let _ = write!(text, "{LAYOUT} {} {} {}", bound.0, bound.1, bound.2);
        if let Some(n) = next {
            let _ = write!(text, " {NEXT} {} {} {}", n.0, n.1, n.2);
        }
        let _ = write!(text, "\nversion {version:016x}\n");
        text.push_str(json);
        text.push('\n');
        text.into()
    }

    /// Writes `name`'s sidecar beside and renames it into place, synced: a
    /// set a router was told is held must survive a power loss, and an
    /// image named before a rename of the node's own that one kept must be
    /// too, or the next start sets the set aside. Readable by the node's
    /// user alone.
    fn write(&self, name: &str, text: &str) -> io::Result<()> {
        let path = self.path(name);
        let tmp = self.writing(name);
        let written = (|| {
            // Made `0600` by its open, never through a link put at its
            // name, and given the mode an operator set on the sidecar, as
            // every file keeps its mode (`fennec_core::fs::create_like`).
            #[cfg(unix)]
            let mut f = fennec_core::fs::create_like(&tmp, &path)?;
            #[cfg(windows)]
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode_private()
                .open(&tmp)?;
            #[cfg(windows)]
            crate::owner_only::restrict(&f)?;
            std::io::Write::write_all(&mut f, text.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, &path)?;
            fennec_core::fs::sync_dir(&path).map_err(|e| io::Error::other(e.to_string()))
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }

    fn writing(&self, name: &str) -> PathBuf {
        self.dir.join(format!("{name}.hooks.writing"))
    }

    /// Unlinks `name`'s sidecar, the directory synced where there was one,
    /// and one a crash left half written.
    fn unlink(&self, name: &str) -> io::Result<()> {
        remove(&self.writing(name))?;
        remove(&self.path(name))
    }

    /// Sets `name`'s sidecar aside, out of memory, where it is not taken as
    /// the tenant's: it does not read -- cut short or changed by hand, of a
    /// later layout after a downgrade, refused by a rule another binary
    /// reads otherwise -- or it names another file than the tenant's, or
    /// none, as the node starts or the tenant opens ([`Self::opened`],
    /// [`Self::settle`]). Renamed to `<name>.hooks.unread` (`.unread.2` and
    /// on where one is there), synced, and said where. Never removed nor
    /// left for a `PUT` to write over: it may hold the only copy of a
    /// secret, which no router keeps -- 0.2.0's `key delivery` read so, and
    /// every set of a node a restart gave another device number, were their
    /// tenants' every secret removed. Nothing reads a file set aside, so it
    /// arms nothing, as one unlinked would: no later file of the name is
    /// armed by it. Its operator reads it, sets the hooks again and removes
    /// it -- one naming another file or none set again only onto a file
    /// that is the tenant's own, which its line asks ([`ASKED`]). One that
    /// cannot be renamed is left where it is, unread, and said: a `PUT`
    /// then writes over it; one no longer there -- a restore put it away
    /// before the open met its set in memory -- is said so.
    fn set_aside(&self, _: &Changing<'_>, name: &str, why: Unread) {
        let (why, asked) = match why {
            Unread::Unread(why) => (why, String::new()),
            Unread::Bound(why) => (why, format!("; {ASKED}")),
        };
        let path = self.path(name);
        let moved = (1..=1000)
            .map(|n| match n {
                1 => self.dir.join(format!("{name}.hooks.unread")),
                n => self.dir.join(format!("{name}.hooks.unread.{n}")),
            })
            .find(|p| !p.exists())
            .ok_or_else(|| io::Error::other("a thousand are set aside already"))
            .and_then(|aside| {
                std::fs::rename(&path, &aside)?;
                fennec_core::fs::sync_dir(&aside).map_err(|e| io::Error::other(e.to_string()))?;
                Ok(aside)
            });
        match moved {
            Ok(aside) => crate::log!(
                "tenant `{name}`'s hook secrets {why}: set aside as {}, which nothing reads, \
                 and its hooks answer 401 until they are set again{asked}",
                aside.display()
            ),
            Err(e) if e.kind() == io::ErrorKind::NotFound => crate::log!(
                "tenant `{name}`'s hook secrets {why}: none on disk, put away from memory, and \
                 its hooks answer 401 until they are set again"
            ),
            Err(e) => crate::log!(
                "tenant `{name}`'s hook secrets {why}, and could not be set aside: {e}; left \
                 unread, and its hooks answer 401 until they are set again{asked}"
            ),
        }
        self.write_map().remove(name);
    }

    /// Puts `name`'s set away, synced, before its file is made, removed or
    /// replaced -- a create, an install, a follow, a delete, a reclaim --
    /// and out of memory: a later file at the place is armed by no set
    /// another left. Asked under the tenant's slot. A node holding no set
    /// for it pays a lock, an unlink that finds nothing and a map's look.
    pub(crate) fn put_away(&self, name: &str) -> io::Result<()> {
        let _changing = self.changing();
        self.unlink(name)?;
        self.write_map().remove(name);
        Ok(())
    }

    /// Tenant `name`'s file opened, open `open` of it, found as `at` before
    /// anything here could rename it: the set is that open's where it names
    /// that file, and out of memory otherwise, its sidecar set aside -- one
    /// a file put in its place left, `fennec restore`, `backup --force` or
    /// `unseal` under the running node, or a hand, whose memory no such
    /// tool reaches. Asked under the tenant's slot. A tenant holding no set
    /// pays a map's look.
    pub(crate) fn opened(&self, name: &str, at: Option<Binding>, open: u64) {
        if !self.holds(name) {
            return;
        }
        let changing = self.changing();
        {
            let mut map = self.write_map();
            let Some(e) = map.get_mut(name) else {
                return;
            };
            if at.is_some_and(|at| names(e.bound, at)) {
                e.held = open;
                return;
            }
        }
        self.set_aside(
            &changing,
            name,
            Unread::Bound("name another file than the one opened"),
        );
    }

    /// Before a change or a read of `name`'s set through the admin routes,
    /// under its slot, `open` the tenant's open (0 where it is closed): a
    /// set naming another file than the one there -- a restore over the
    /// closed tenant, a hand -- is set aside first, never changed, exported
    /// or carried onto the file that took its place.
    pub(crate) fn settle(&self, name: &str, open: u64) {
        let Some((bound, held)) = self.read_map().get(name).map(|e| (e.bound, e.held)) else {
            return;
        };
        let mine = match open {
            0 => instance::binding(&self.file(name)).is_ok_and(|now| names(bound, now)),
            open => held == open,
        };
        if !mine {
            self.set_aside(
                &self.changing(),
                name,
                Unread::Bound("name another file than the tenant's"),
            );
        }
    }

    /// Before the sink of `file`, the tenant's `held`'s open holds, renames
    /// an image over it -- a compact's, a checkpoint's, one a follower took
    /// -- its set made to name both, `held` as [`instance::swapping`] just
    /// left it ([`fennec_core::engine::Sink::on_swap`]): the file a kill or
    /// a power loss leaves there is one of the two. Carried at the tick or
    /// the hello after alone, a node killed in between found a set naming
    /// the file before, and answered every event of the tenant's senders 401
    /// until an operator set it again. Synced before the rename, under the
    /// database's lock: no router keeps a secret, so what a lost identity
    /// costs, a file reported, is not what this one does. A set the open
    /// did not find bound to its file, or set, is not named; a tenant
    /// holding none pays a map's look.
    pub(crate) fn swapping(&self, file: &Path, held: &Bound) {
        let name = file.file_stem().and_then(|n| n.to_str()).unwrap_or("");
        if !self.holds(name) {
            return;
        }
        let _changing = self.changing();
        let set = {
            let mut map = self.write_map();
            let e = map.get_mut(name).filter(|e| e.held == held.open);
            let (Some(e), Some(file)) = (e, held.file) else {
                return;
            };
            // In memory whatever the write does: the ticks write it then.
            e.bound = (file, held.next);
            (Arc::clone(&e.set), e.bound)
        };
        if let Err(e) = self.bind(name, &set.0, set.1) {
            if let Some(e) = self.write_map().get_mut(name) {
                e.said = true;
            }
            crate::log!(
                "tenant `{name}`'s hook secrets were not bound to its file's next image, and a \
                 node killed before a tick has bound them sets them aside: {e}"
            );
        }
    }

    /// Writes `name`'s sidecar again, `set` as it is, naming `bound`.
    fn bind(&self, name: &str, set: &Set, bound: Named) -> io::Result<()> {
        let json: Secret = exported(set).into();
        self.write(name, &Self::text(bound, set.version, &json))
    }

    /// `name`'s set made to name its file alone again once the image it
    /// was told of ([`Self::swapping`]) has taken the file's place: at a
    /// close, a shutdown, a follower's hello and each tick after
    /// ([`Self::rebind_swapped`]), each for `open`, the open of the file
    /// whose renames these are, and as a node starts over what a kill left
    /// (0). The file before is gone, and its inode a later file's to be
    /// given, which where no birth time is read the set would name. An image
    /// not in its place yet, or never, and a file put there by hand leave
    /// the set as it is; so does a write that fails, said once, which the
    /// next tick tries again. Synced, and a tenant holding no set pays a
    /// map's look.
    pub(crate) fn rebind(&self, name: &str, open: u64) {
        if !self.holds(name) {
            return;
        }
        // Every change takes it before it reads its entry: the entry read
        // here is the one swapped after the sync.
        let _changing = self.changing();
        let entry = (self.read_map().get(name))
            .filter(|e| e.held == open)
            .map(|e| (Arc::clone(&e.set), e.bound));
        let Some((set, (_, Some(next)))) = entry else {
            return;
        };
        let now = match instance::binding(&self.file(name)) {
            Ok(now) if instance::same(next, now) => now,
            _ => return,
        };
        let written = self.bind(name, &set, (now, None));
        let mut said = false;
        if let Some(e) = self.write_map().get_mut(name) {
            said = std::mem::replace(&mut e.said, written.is_err());
            if written.is_ok() {
                e.bound = (now, None);
            }
        }
        match written {
            Ok(()) if said => {
                crate::log!("tenant `{name}`'s hook secrets are bound to its file again")
            }
            Err(e) if !said => crate::log!(
                "tenant `{name}`'s hook secrets were not bound to its file again, tried at each \
                 tick: {e}"
            ),
            _ => {}
        }
    }

    /// [`Self::rebind`] for every set still naming a swap's two files, its
    /// tenant open or closed since: the node's tick. Asked of the set and
    /// not of the compacts' count, which a tick took as carried whatever the
    /// write did: a set that could not be written before its image's rename,
    /// nor at the one tick after, named a file gone until the tenant's next
    /// compact or its close, and a kill in between lost it.
    pub(crate) fn rebind_swapped(&self) {
        let swapped: Vec<(String, u64)> = (self.read_map().iter())
            .filter(|(_, e)| e.bound.1.is_some())
            .map(|(name, e)| (name.clone(), e.held))
            .collect();
        for (name, open) in swapped {
            self.rebind(&name, open);
        }
    }

    /// Replaces `name`'s set with `set` -- none, every hook taken away --
    /// bound to its file, durably: the sidecar first, then memory. Asked
    /// under the tenant's slot, its file there, `held` what its open knows
    /// the file as, locked: an image a swap was told of is named too.
    fn replace(&self, name: &str, set: Option<Set>, held: &Bound) -> Result<Option<u64>, Refused> {
        let failed = |e: io::Error| {
            Refused(
                500,
                format!("tenant `{name}`'s hook secrets could not be written: {e}"),
            )
        };
        let Some(set) = set else {
            let _changing = self.changing();
            self.unlink(name).map_err(failed)?;
            self.write_map().remove(name);
            return Ok(None);
        };
        if set.hooks.len() > MOST_HOOKS {
            return Err(Refused(
                400,
                format!("a tenant holds {MOST_HOOKS} hooks at most"),
            ));
        }
        // Every secret of the set, as its sidecar holds them: wiped as it is
        // let go, written or refused.
        let json: Secret = exported(&set).into();
        if json.len() > MOST_BYTES {
            return Err(Refused(
                400,
                format!(
                    "a tenant's hook secrets take {} KiB at most, written out as hook-secrets \
                     answers them",
                    MOST_BYTES >> 10
                ),
            ));
        }
        let there = instance::binding(&self.file(name)).map_err(failed)?;
        // A file put in the place of the one the open holds, by hand, is
        // another's: bound to it, the whole set armed it from the next start.
        let file = (held.file)
            .filter(|f| !names((*f, held.next), there))
            .unwrap_or(there);
        let bound = (file, held.next.filter(|n| !instance::same(*n, file)));
        let _changing = self.changing();
        self.write(name, &Self::text(bound, set.version, &json))
            .map_err(failed)?;
        self.widen(&set);
        hooks::serving();
        let version = set.version;
        self.write_map().insert(
            name.to_string(),
            Entry {
                set: Arc::new(set),
                bound,
                held: held.open,
                said: false,
            },
        );
        Ok(Some(version))
    }

    fn current(&self, name: &str) -> Option<Arc<Set>> {
        self.read_map().get(name).map(|e| Arc::clone(&e.set))
    }

    /// `name`'s set but its hook `hook`: the hooks and what each kept.
    fn others(&self, name: &str, hook: &str) -> (Vec<Hook>, Vec<Kept>) {
        let (mut hooks, mut kept) = (Vec::new(), Vec::new());
        if let Some(old) = self.current(name) {
            for (h, k) in old.hooks.iter().zip(&old.kept) {
                if h.name != hook {
                    hooks.push(h.clone());
                    kept.push(k.clone());
                }
            }
        }
        (hooks, kept)
    }

    /// `PUT /_admin/tenants/<t>/hooks/<hook>`: the hook set from `body` in
    /// place of the one of its name, the set's new version answered.
    pub(crate) fn put_hook(
        &self,
        name: &str,
        hook: &str,
        body: &[u8],
        held: &Bound,
    ) -> Result<u64, Refused> {
        let given = self.given(hook, &object(body)?.0, false)?;
        let (mut hooks, mut kept) = self.others(name, hook);
        let max_body = self.max_body.load(Ordering::Relaxed);
        let (h, k) = self.made(hook, given, &hooks, now_ms(), max_body, false)?;
        let short = h.short;
        hooks.push(h);
        kept.push(k);
        let set = Set {
            version: fresh_version(),
            hooks,
            kept,
        };
        let version = self.replace(name, Some(set), held)?;
        if short {
            said_short(name, hook);
        }
        Ok(version.unwrap_or(0))
    }

    /// `DELETE /_admin/tenants/<t>/hooks/<hook>`: the set's version after,
    /// `None` where no hook is left.
    pub(crate) fn drop_hook(
        &self,
        name: &str,
        hook: &str,
        held: &Bound,
    ) -> Result<Option<u64>, Refused> {
        // A hook kept with `key delivery` is not armed, but is held: taken
        // away as any is.
        if self.held(name, hook).is_none() {
            return Err(Refused(
                404,
                format!("tenant `{name}` holds no secret for hook `{hook}`"),
            ));
        }
        let (hooks, kept) = self.others(name, hook);
        let set = (!hooks.is_empty()).then(|| Set {
            version: fresh_version(),
            hooks,
            kept,
        });
        self.replace(name, set, held)
    }

    /// `PUT /_admin/tenants/<t>/hook-secrets`: a set installed whole, its
    /// version kept -- what the router copies onto a copy lacking it.
    pub(crate) fn install(
        &self,
        name: &str,
        body: &[u8],
        held: &Bound,
    ) -> Result<Option<u64>, Refused> {
        let set = self.set_of(body, self.max_body.load(Ordering::Relaxed))?;
        let short: Vec<String> = (set.iter().flat_map(|s| &s.hooks))
            .filter(|h| h.short)
            .map(|h| h.name.clone())
            .collect();
        let version = self.replace(name, set, held)?;
        for hook in &short {
            said_short(name, hook);
        }
        if let Some(set) = self.current(name) {
            refusing(name, &set);
        }
        Ok(version)
    }

    /// A set as `hook-secrets` answers it, each hook refused as a hook's
    /// `PUT` is but for a `key delivery` 0.2.0 kept, which reads, its hook
    /// marked ([`Hook::delivery`]) and written back as kept, so a node
    /// starting on it, a copy and a move keep the set whole; each hook's
    /// ceiling held under `max_body`: `None` where it holds no hook. The
    /// one reader of a set, a sidecar's too.
    fn set_of(&self, body: &[u8], max_body: usize) -> Result<Option<Set>, Refused> {
        let mut version = None;
        let mut listed = None;
        let parsed = object(body)?;
        for (k, v) in &parsed.0 {
            match (k.as_str(), v) {
                ("version", Value::Null) => {}
                ("version", Value::Text(t)) => {
                    version = Some(
                        u64::from_str_radix(t, 16)
                            .ok()
                            .filter(|v| *v != 0 && t.len() == 16)
                            .ok_or_else(|| Refused(400, "`version` is 16 hex digits".into()))?,
                    )
                }
                ("hooks", Value::Object(m)) => listed = Some(m),
                ("tenant", _) => {}
                (k, _) => {
                    return Err(Refused(
                        400,
                        format!("a set of hook secrets holds `version` and `hooks`, not `{k}`"),
                    ))
                }
            }
        }
        let mut hooks: Vec<Hook> = Vec::new();
        let mut kept = Vec::new();
        for (hook, v) in listed.into_iter().flatten() {
            let Value::Object(fields) = v else {
                return Err(Refused(400, format!("hook `{hook}`: an object")));
            };
            let given = self.given(hook, fields, true)?;
            let set_ms = given.set_ms.unwrap_or_else(now_ms);
            let (h, k) = self.made(hook, given, &hooks, set_ms, max_body, true)?;
            hooks.push(h);
            kept.push(k);
        }
        if hooks.is_empty() {
            return Ok(None);
        }
        let version =
            version.ok_or_else(|| Refused(400, "a set of hooks names its `version`".into()))?;
        Ok(Some(Set {
            version,
            hooks,
            kept,
        }))
    }

    /// The hook `given` makes, beside `before`: refused as a hooks file's
    /// line is at a server's start, naming the hook and the field -- the
    /// line's own reader judging it, each secret named by its place. `kept`:
    /// a set a node kept, whose `key delivery` reads ([`Hook::delivery`]).
    fn made(
        &self,
        hook: &str,
        given: Given,
        before: &[Hook],
        set_ms: i64,
        max_body: usize,
        kept: bool,
    ) -> Result<(Hook, Kept), Refused> {
        let mut words = vec![hook, given.scheme.name(), "0", "1"];
        words.truncate(2 + given.secrets.len());
        for (word, v) in &given.opts {
            words.extend([*word, v.as_str()]);
        }
        let secret = |w: &str| {
            (w.parse::<usize>().ok())
                .and_then(|i| given.secrets.get(i))
                .map(|s| s.as_bytes().to_vec())
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))
        };
        let h = hooks::hook_of(&words, before, &secret, max_body, &self.stand_in[0], kept)
            .map_err(|why| Refused(400, format!("hook `{hook}`: {why}")))?;
        let k = Kept {
            set_ms,
            secrets: given.secrets,
            opts: given.opts,
        };
        Ok((h, k))
    }

    /// A hook's fields read: its scheme, its secrets, its options and, in a
    /// set installed whole, when it was set. Each value is the field's, of
    /// the field's kind, one word; anything else refused naming the field,
    /// never its value.
    fn given(&self, hook: &str, fields: &[(String, Value)], whole: bool) -> Result<Given, Refused> {
        let refused = |why: String| Refused(400, format!("hook `{hook}`: {why}"));
        let (mut scheme, mut secrets, mut opts, mut set_ms) = (None, None, Vec::new(), None);
        for (k, v) in fields {
            match (k.as_str(), v) {
                ("scheme", Value::Text(s)) => {
                    scheme = Some(Scheme::read(s).ok_or_else(|| {
                        refused("`scheme` is `stripe`, `github` or `standard`".into())
                    })?)
                }
                ("secrets", Value::List(items)) => {
                    let texts: Option<Vec<Secret>> = items
                        .iter()
                        .map(|i| match i {
                            Value::Text(t) => Some(Secret::from(t.as_str())),
                            _ => None,
                        })
                        .collect();
                    secrets = Some(texts.ok_or_else(|| {
                        refused("`secrets` is a list of texts, as their sender shows them".into())
                    })?);
                }
                ("set", Value::Int(ms)) if whole => set_ms = Some(*ms),
                (field, Value::Null) if OPTIONS.iter().any(|(f, _)| *f == field) => {}
                (field, Value::Text(t)) if OPTIONS.iter().any(|(f, _)| *f == field) => {
                    let word = OPTIONS.iter().find(|(f, _)| *f == field).expect("listed").1;
                    if t.is_empty() || t.contains(char::is_whitespace) {
                        return Err(refused(format!(
                            "`{field}` is one word: 30d, 5m, body, 64k"
                        )));
                    }
                    opts.push((word, t.to_string()));
                }
                (field, _) => {
                    return Err(refused(format!(
                        "a hook is `scheme`, `secrets`, `keep`, `tolerance`, `key` and \
                         `max_body`, each a text but `secrets`, a list: not `{field}` as sent"
                    )))
                }
            }
        }
        let scheme = scheme.ok_or_else(|| refused("name its `scheme`".into()))?;
        let secrets = secrets.unwrap_or_default();
        if !(1..=2).contains(&secrets.len()) {
            return Err(refused(
                "`secrets` holds one secret, or two while one rolls".into(),
            ));
        }
        Ok(Given {
            scheme,
            secrets,
            opts,
            set_ms,
        })
    }

    /// `GET /_admin/tenants/<t>/hooks`: every hook's name, scheme, bounds
    /// and when it was set -- never a secret, nor anything computed from
    /// one, a fingerprint of a secret its user chose being a test of every
    /// guess.
    pub(crate) fn listing(&self, name: &str) -> String {
        let set = self.current(name);
        let mut out = String::from("{\"tenant\":");
        fennec_core::json::escape_into(&mut out, name);
        out.push_str(",\"version\":");
        push_version(&mut out, set.as_ref().map(|s| s.version));
        out.push_str(",\"hooks\":[");
        if let Some(set) = &set {
            for (i, (h, k)) in set.hooks.iter().zip(&set.kept).enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"name\":");
                fennec_core::json::escape_into(&mut out, &h.name);
                out.push_str(&format!(
                    ",\"scheme\":\"{}\",\"secrets\":{},\"keep_ms\":{},\"tolerance_ms\":{},\
                     \"key\":{},\"max_body\":{},\"set\":{}}}",
                    h.scheme.name(),
                    h.secrets,
                    h.keep_ms,
                    h.tolerance_ms,
                    match (h.scheme, h.delivery) {
                        (Scheme::Github, false) => "\"body\"",
                        (Scheme::Github, true) => "\"delivery\"",
                        _ => "null",
                    },
                    h.ceiling,
                    k.set_ms
                ));
            }
        }
        out.push_str("]}");
        out
    }

    /// `GET /_admin/tenants/<t>/hook-secrets`: the set whole with its
    /// version, the one answer holding a secret.
    pub(crate) fn export(&self, name: &str) -> String {
        self.current(name)
            .map_or_else(|| NO_SET.to_string(), |s| exported(&s))
    }

    /// The version `name`'s set is at: `None` where it holds none.
    pub fn version(&self, name: &str) -> Option<u64> {
        self.read_map().get(name).map(|e| e.set.version)
    }

    /// Says, as tenant `name` opens, each hook its statements take that is
    /// not armed: one it holds no secret for, its events answered 401 until
    /// one is set, and one kept with `key delivery`, its verified events
    /// refused (409) until it is set again. A tenant whose statements take
    /// no hook pays a walk of them.
    pub(crate) fn log_unarmed(&self, name: &str, db: &fennec_core::prelude::Database) {
        let statements = db.statements();
        let mut taken: Vec<(&str, usize)> = Vec::new();
        for s in statements.iter() {
            let Some(h) = s.hook.as_deref() else {
                continue;
            };
            match taken.iter_mut().find(|(t, _)| *t == h) {
                Some((_, n)) => *n += 1,
                None => taken.push((h, 1)),
            }
        }
        for (hook, n) in taken {
            let s = if n == 1 { "" } else { "s" };
            match self.held(name, hook) {
                Some(false) => {}
                Some(true) => crate::log!(
                    "tenant `{name}`'s hook `{hook}`: consumed by {n} statement{s}, set with \
                     `key delivery` -- its events are refused (409) until it is set again with \
                     `key body` (PUT /_shard/tenants/{name}/hooks/{hook})"
                ),
                None => crate::log!(
                    "tenant `{name}`'s hook `{hook}`: consumed by {n} statement{s}, no secret -- \
                     its events are answered 401 until one is set (PUT \
                     /_shard/tenants/{name}/hooks/{hook})"
                ),
            }
        }
    }
}

/// Says each hook of `name`'s set kept with `key delivery`, as 0.2.0 saved
/// it, as the node reads the set and as one is installed: its events are
/// refused until it is set again with `key body`.
fn refusing(name: &str, set: &Set) {
    for h in set.hooks.iter().filter(|h| h.delivery) {
        crate::log!(
            "tenant `{name}`'s hook `{hook}` was set with `key delivery`, keyed by \
             X-GitHub-Delivery, which GitHub does not sign: its events are refused (409) until \
             it is set again with `key body` (PUT /_shard/tenants/{name}/hooks/{hook})",
            hook = h.name
        );
    }
}

/// A hook's fields as a `PUT` or an installed set gives them.
struct Given {
    scheme: Scheme,
    secrets: Vec<Secret>,
    opts: Vec<(&'static str, String)>,
    set_ms: Option<i64>,
}

/// A body's or a sidecar's JSON object, parsed: each text in it -- a
/// hook's secrets among them -- wiped as it is let go, however its reading
/// ends. Read by reference: a secret a hook keeps is its own copy
/// ([`Secret`]).
struct Parsed(Vec<(String, Value)>);

impl Drop for Parsed {
    fn drop(&mut self) {
        fn wiped(v: &mut Value) {
            match v {
                Value::Text(t) => wipe_text(t),
                Value::List(items) => items.iter_mut().for_each(wiped),
                Value::Object(m) => m.iter_mut().for_each(|(_, v)| wiped(v)),
                _ => {}
            }
        }
        self.0.iter_mut().for_each(|(_, v)| wiped(v));
    }
}

fn object(body: &[u8]) -> Result<Parsed, Refused> {
    let text =
        std::str::from_utf8(body).map_err(|_| Refused(400, "the body is not UTF-8".into()))?;
    match fennec_core::json::parse_json(text) {
        Ok(Value::Object(m)) => Ok(Parsed(m)),
        Err(fennec_core::error::Error::Query(m)) if crate::api::past_values_in(&m) => {
            Err(Refused(413, m))
        }
        _ => Err(Refused(400, "the body is a JSON object".into())),
    }
}

/// Tenant `name`'s `hook` was set through a `PUT` with a secret shorter
/// than [`crate::TOKEN_MIN`] bytes (`Hook::short`): said in the node's log,
/// naming the tenant and the hook, never the secret, and taken -- refused,
/// a secret its sender made would leave the hook's events none. Said
/// whatever the node binds: a tenant's events come from its sender, past
/// this machine, through the router.
fn said_short(name: &str, hook: &str) {
    crate::log!(
        "warning: tenant `{name}`'s hook `{hook}` was set with a secret shorter than {} \
         bytes: a shorter one can be guessed, from one event signed with it too. Where its \
         sender lets you choose it, make one with `openssl rand -hex 32`",
        crate::TOKEN_MIN
    );
}

/// `set` as `hook-secrets` answers it, and its sidecar holds it: made in
/// one block with room for all of it, as a sidecar's text is
/// ([`Store::text`]), since it holds every secret of the set.
fn exported(set: &Set) -> String {
    // A byte of a text takes six escaped at the most (`\u00XX`); the rest
    // is words of the layout: an option's name fewer than 32 bytes, a
    // hook's scheme, brackets and time fewer than 96, the head's 64.
    let texts = |t: &str| 6 * t.len() + 3;
    let room = (set.hooks.iter().zip(&set.kept))
        .map(|(h, k)| {
            96 + texts(&h.name)
                + k.secrets.iter().map(|s| texts(s)).sum::<usize>()
                + k.opts.iter().map(|(_, v)| 32 + texts(v)).sum::<usize>()
        })
        .sum::<usize>();
    let mut out = String::with_capacity(64 + room);
    out.push_str("{\"version\":");
    push_version(&mut out, Some(set.version));
    out.push_str(",\"hooks\":{");
    for (i, (h, k)) in set.hooks.iter().zip(&set.kept).enumerate() {
        if i > 0 {
            out.push(',');
        }
        fennec_core::json::escape_into(&mut out, &h.name);
        out.push_str(&format!(
            ":{{\"scheme\":\"{}\",\"secrets\":[",
            h.scheme.name()
        ));
        for (j, s) in k.secrets.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            fennec_core::json::escape_into(&mut out, s);
        }
        out.push(']');
        for (word, v) in &k.opts {
            let field = OPTIONS
                .iter()
                .find(|(_, w)| w == word)
                .map_or(*word, |(f, _)| f);
            out.push_str(&format!(",\"{field}\":"));
            fennec_core::json::escape_into(&mut out, v);
        }
        out.push_str(&format!(",\"set\":{}}}", k.set_ms));
    }
    out.push_str("}}");
    out
}

fn push_version(out: &mut String, v: Option<u64>) {
    match v {
        Some(v) => out.push_str(&format!("\"{v:016x}\"")),
        None => out.push_str("null"),
    }
}

/// A set's version as a router records it: 16 hex digits, or `None`.
pub fn version_text(v: Option<u64>) -> String {
    v.map_or_else(String::new, |v| format!("{v:016x}"))
}

/// A version minted at random, never 0: two sets the node made are two
/// versions, so a copy holding one holds that set. A version names a set
/// and guards nothing, so it is an id's draw (`id_u64`), unique without
/// the system's randomness too.
fn fresh_version() -> u64 {
    crate::crypto::id_u64().max(1)
}

fn now_ms() -> i64 {
    fennec_core::time::now_ms().unwrap_or(0)
}

/// Removes `path`, its directory synced where it was there.
fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => fennec_core::fs::sync_dir(path).map_err(|e| io::Error::other(e.to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// A file opened readable by its owner alone on Windows, a DACL set
/// before a byte is written (`owner_only`): the sidecar holds secrets. A
/// Unix makes it `0600` by `fennec_core::fs::create_like`.
#[cfg(windows)]
trait Private {
    fn mode_private(&mut self) -> &mut Self;
}

#[cfg(windows)]
impl Private for std::fs::OpenOptions {
    fn mode_private(&mut self) -> &mut Self {
        crate::owner_only::options(self)
    }
}

/// Puts away the hook secrets beside a database file a way other than its
/// node renames over -- `fennec restore`, `fennec backup --force`, `fennec
/// unseal`, as [`instance::put_away_beside`] puts its identity away --
/// synced, one a crash left half written too: a restore brings a tenant's
/// statements back and no secret. A node running beside holds the set in
/// its memory still, which the tenant's next open puts away
/// ([`Store::opened`]).
pub fn put_away_beside(file: &Path) -> io::Result<()> {
    for f in [file.to_path_buf(), fennec_core::fs::resolved(file)] {
        let name = f.file_stem().and_then(|n| n.to_str());
        if let (Some(dir), Some(name), true) =
            (f.parent(), name, f.extension() == Some("fennec".as_ref()))
        {
            remove(&dir.join(format!("{name}.hooks.writing")))?;
            remove(&dir.join(format!("{name}.hooks")))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::freed;

    /// A hook's secret as its sender shows it: 32 bytes or more, so that
    /// no warning is said of it. Its comma is an escape, for this file not
    /// to hold what a look seeks ([`freed::holding`]).
    const SECRET: &str = "the orders hook's secret\u{2c} as GitHub shows it";

    /// A hook of the tests beside that one, whose secret is not [`SECRET`]:
    /// it counts blocks let go on any thread.
    const HOOK: &[u8] =
        br#"{"scheme":"github","secrets":["a secret of 32 bytes or more, sought by none"]}"#;

    /// A directory of a test's own, and tenant `acme`'s file in it.
    fn scratch(tag: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "fennec-tenant-hooks-{tag}-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"a tenant's file").unwrap();
        (dir, file)
    }

    /// The set `acme` is found with by a node started over `dir` as it
    /// stands, a kill's, and the sidecar's first line that start leaves:
    /// put back as it was after, for the next step.
    fn started(dir: &Path) -> (Option<u64>, String) {
        let sidecar = dir.join("acme.hooks");
        let was = std::fs::read(&sidecar).unwrap();
        let version = Store::open(dir).unwrap().version("acme");
        let left = std::fs::read_to_string(&sidecar).unwrap_or_default();
        let _ = std::fs::remove_file(dir.join("acme.hooks.unread"));
        std::fs::write(&sidecar, was).unwrap();
        (version, left.lines().next().unwrap_or("").to_string())
    }

    /// A tenant's set is its file's whenever a swap is killed: before the
    /// rename and after it the file at the place is one the sidecar names,
    /// however many swaps came before, and the start after names it alone.
    /// A binary from before finds the file before the swap named, the set
    /// after it as it reads one. Carried at the tick alone, a kill between a
    /// compact's rename and the tick had the set set aside.
    #[test]
    fn a_set_is_its_files_whenever_a_swap_is_killed() {
        let (dir, file) = scratch("swap");
        let side = dir.join("acme.fennec.compacting");
        let line = |f: &Path| {
            let (d, i, b) = instance::binding(f).unwrap();
            format!("{LAYOUT} {d} {i} {b}")
        };
        let text = || std::fs::read_to_string(dir.join("acme.hooks")).unwrap();
        let mut open = Bound::taken(instance::binding(&file).ok(), 1);
        let store = Store::open(&dir).unwrap();
        let put = store.put_hook("acme", "orders", HOOK, &open);
        let set = Some(put.unwrap());
        for swap in 0..4 {
            let before = text();
            std::fs::write(&side, b"an image").unwrap();
            instance::swapping(&mut open, &file, &side);
            store.swapping(&file, &open);
            let told = text();
            // As 0.2.0 reads it: a layout, three numbers, and past the
            // first line what was there before.
            let words: Vec<&str> = told.split([' ', '\n']).take(4).collect();
            assert_eq!(words.join(" "), line(&file));
            let rest = |t: &str| t.split_once('\n').unwrap().1.to_string();
            assert_eq!(rest(&told), rest(&before));
            assert_eq!(started(&dir), (set, line(&file)), "killed before it");
            // Nothing carried to a file not there yet.
            store.rebind("acme", 1);
            assert_eq!(text(), told);
            std::fs::rename(&side, &file).unwrap();
            assert_eq!(started(&dir), (set, line(&file)), "killed after it");
            // Two swaps with no tick between, and the tick after two.
            if swap % 2 == 1 {
                store.rebind("acme", 1);
                assert_eq!(text().lines().next(), Some(line(&file).as_str()));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A swap arms no file but the one the tenant's open holds and the one
    /// it was told of: one put at the place by hand meanwhile is another's,
    /// its set set aside at the next start, whether it came before the
    /// swap, after it or with none, the tenant open and closed over it. A
    /// swap of an open the set is not of writes nothing, nor one of a
    /// tenant holding none.
    #[test]
    fn a_swap_arms_no_other_file() {
        let (dir, file) = scratch("swap-other");
        let side = dir.join("acme.fennec.taking");
        let sidecar = dir.join("acme.hooks");
        let by_hand = || {
            let other = dir.join("other");
            std::fs::write(&other, b"another owner's").unwrap();
            std::fs::rename(&other, &file).unwrap();
        };
        // Its inode kept, or a file system keeping no birth time may give
        // it to the hand's: the edge the operator removes the sidecar for.
        std::fs::hard_link(&file, dir.join("kept")).unwrap();
        let store = Store::open(&dir).unwrap();
        let mut open = Bound::taken(instance::binding(&file).ok(), 1);
        std::fs::write(&side, b"an image").unwrap();
        let mut none = open;
        instance::swapping(&mut none, &file, &side);
        store.swapping(&file, &none);
        assert!(!sidecar.exists(), "a tenant holding no set");
        let put = store.put_hook("acme", "orders", HOOK, &open);
        let set = Some(put.unwrap());
        let written = std::fs::read(&sidecar).unwrap();
        store.swapping(&file, &Bound { open: 2, ..none });
        assert_eq!(std::fs::read(&sidecar).unwrap(), written, "another open's");

        by_hand();
        store.rebind("acme", 1);
        assert_eq!(started(&dir).0, None, "closed over the hand's file");
        instance::swapping(&mut open, &file, &side);
        store.swapping(&file, &open);
        assert_eq!(started(&dir).0, None, "the hand's, before the rename");
        std::fs::rename(&side, &file).unwrap();
        assert_eq!(started(&dir).0, set, "the node's own");
        by_hand();
        store.rebind("acme", 1);
        assert_eq!(started(&dir).0, None, "put there after the swap");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No block of bytes a node lets go holds a tenant hook's secret: not
    /// the sidecar's text a hook's `PUT` writes, nor those a set writes as
    /// its tenant's file is swapped, before and after, nor the JSON a set is
    /// read from at a node's start, nor what a set leaves as the node lets
    /// it go -- each wiped as what holds it drops. Every block of bytes
    /// freed while each step runs is read ([`freed::holding`]); the sidecar
    /// is read here between them.
    #[test]
    fn no_block_a_node_lets_go_holds_a_hooks_secret() {
        let (dir, file) = scratch("freed");
        let body =
            |hook: &str| format!("{{\"scheme\":\"github\",\"secrets\":[\"{SECRET} of {hook}\"]}}");
        let (orders, refunds) = (body("orders"), body("refunds"));
        let bound = || {
            let text = std::fs::read_to_string(dir.join("acme.hooks")).unwrap();
            text.lines().next().unwrap_or("").to_string()
        };
        let held = |f: &dyn Fn()| freed::holding(SECRET.as_bytes(), f);

        let store = Store::open(&dir).unwrap();
        let mut open = Bound::taken(instance::binding(&file).ok(), 1);
        let mut found = held(&|| {
            store
                .put_hook("acme", "orders", orders.as_bytes(), &open)
                .unwrap();
            // A second hook: the set before it let go, the first hook's
            // secret copied into the set after.
            store
                .put_hook("acme", "refunds", refunds.as_bytes(), &open)
                .unwrap();
        });
        // The tenant's file made another, as an image taken makes it: the
        // sidecar is written anew before the rename and after it.
        let before = bound();
        let new = dir.join("acme.fennec.new");
        std::fs::write(&new, b"another file").unwrap();
        instance::swapping(&mut open, &file, &new);
        found += held(&|| store.swapping(&file, &open));
        let told = bound();
        assert!(told.starts_with(&before) && told != before, "{told}");
        std::fs::rename(&new, &file).unwrap();
        found += held(&|| store.rebind("acme", 1));
        assert!(!told.starts_with(&bound()), "the sidecar was written again");
        found += freed::holding(SECRET.as_bytes(), move || drop(store));
        // A node's start: the sidecar read.
        found += held(&|| {
            let again = Store::open(&dir).unwrap();
            assert!(again.armed("acme", "orders") && again.armed("acme", "refunds"));
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(found, 0, "blocks let go holding a hook's secret");
    }
}
