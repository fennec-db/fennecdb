//! A tenant's freeze kept beside its file, `<tenant>.frozen`, until the
//! move that asked for it ends (docs/design/tenants.md#a-freeze-kept).
//!
//! A freeze was the open instance's alone ([`super::Fence`]): its node's
//! process ending -- an upgrade's restart, a crash -- ended it, while the
//! move it held the source still for was not settled. The source then took
//! writes the move's target held none of, acknowledged, and lost with
//! whichever of the two copies went.
//!
//! **Only a freeze naming its move is kept.** Whoever names one ends it: its
//! router undoes the move (a thaw) or finishes it (the source's `DELETE`),
//! and marks it until it has. One naming none -- by hand, a 0.2.0 router's --
//! has nobody bound to end it, and a restart stays the way out of it.
//!
//! **Bound to its file by the file's identity** ([`crate::instance`]): made
//! again, installed, told to follow or promoted since, the file at the place
//! carries another, and one a hand put there is not the one the sidecar
//! names, so the freeze holds none of them. A delete puts the identity away
//! before the file, and so does a `fennec restore` over it: cut short between
//! the two, or refused the file, either leaves the source with no identity;
//! and so may a power loss, tearing a sidecar the node's stop or a compact
//! wrote over in place. There the note holds the file by its inode and birth
//! time, as the identity is held, and names it as it stands, whatever was
//! compacted since, before any of them ([`Freezes::rebind`]).
//!
//! **And by the change it was frozen at.** Nothing writes a frozen tenant, so
//! a file further on was written by a server that keeps no freeze: a node
//! rolled back to 0.2.0 or 1.0.0-rc.1 and upgraded again. Its move ended
//! there or not, the note was not told, and is let go: held to it, a tenant
//! thawed and written meanwhile was frozen by the upgrade with nobody to thaw
//! it.
//!
//! The note is one line, `1 <move> <identity> <device> <inode> <birth ns>
//! <change>`: a later layout adds after it, and a number other than 1, or a
//! line that does not read, is a freeze whose move is not known -- held, for
//! an operator to thaw. Written beside, synced and renamed in, the directory
//! synced before the freeze is answered; unlinked, the directory synced,
//! before a thaw has the tenant take a write.

use super::{dir_synced, listed, step};
use crate::instance::{self, Binding, Whose};
use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

/// The note's layout.
const LAYOUT: &str = "1";

fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.frozen"))
}

fn writing(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.frozen.writing"))
}

/// A freeze as its note says it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Note {
    /// The move whose freeze it is ([`super::Tenants::freeze_as`]).
    pub(super) by: u64,
    /// The identity its file carried.
    pub(super) of: u64,
    /// That file, for one whose identity a delete put away first.
    pub(super) file: Binding,
    /// The change it stood at.
    pub(super) seq: u64,
}

impl Note {
    fn text(&self) -> String {
        let (by, of) = (instance::text(self.by), instance::text(self.of));
        let (d, i, b) = self.file;
        format!("{LAYOUT} {by} {of} {d} {i} {b} {}\n", self.seq)
    }

    fn read(text: &str) -> Option<Note> {
        let mut f = text.lines().next()?.split(' ');
        if f.next()? != LAYOUT {
            return None;
        }
        Some(Note {
            by: instance::parse(f.next()?)?,
            of: instance::parse(f.next()?)?,
            file: instance::words(&mut f)?,
            seq: f.next()?.parse().ok()?,
        })
    }
}

/// Unlinks `name`'s note, syncing nothing: whether one was there.
pub(crate) fn unlink(dir: &Path, name: &str) -> io::Result<bool> {
    match std::fs::remove_file(path(dir, name)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether `note` is of `file`, `name`'s in `dir` as it stands. One the
/// system will not look at is not known to be another.
fn names(dir: &Path, name: &str, note: &Note, file: Option<Binding>) -> bool {
    let Some(file) = file else {
        return true;
    };
    match instance::whose(dir, name, file) {
        Whose::Its(id) => id == note.of,
        Whose::Another => false,
        Whose::Untold => instance::same(note.file, file),
    }
}

/// `note` naming the file at `path`, `name`'s, as it stands, where it is of
/// that file and names it as it was before a compact.
fn rebound(dir: &Path, name: &str, note: Note, path: &Path) -> Option<Note> {
    let file = instance::binding(path).ok()?;
    let stale = !instance::same(note.file, file) && names(dir, name, &note, Some(file));
    stale.then_some(Note { file, ..note })
}

/// [`Freezes::rebind`] for a file no node holds, about to be renamed over by
/// a `fennec restore` or `backup --force`: done, or neither's to go on.
pub(crate) fn rebind_beside(dir: &Path, name: &str, file: &Path) -> io::Result<()> {
    let text = std::fs::read_to_string(path(dir, name)).ok();
    let note = text.and_then(|t| Note::read(&t));
    match note.and_then(|n| rebound(dir, name, n, file)) {
        Some(note) => write(dir, name, &note),
        None => Ok(()),
    }
}

/// Writes `note` as `name`'s, on disk before it returns. On Windows its
/// rename is tried again while a scanner's or an indexer's handle on the
/// file just written refuses it: a freeze not kept is answered all the
/// same ([`super::Tenants::freeze_as`]), and none may ask for it again.
fn write(dir: &Path, name: &str, note: &Note) -> io::Result<()> {
    let (at, tmp) = (path(dir, name), writing(dir, name));
    fennec_core::fs::create_like(&tmp, &at)
        .and_then(|mut f| {
            f.write_all(note.text().as_bytes())?;
            f.sync_all()
        })
        .and_then(|_| step("freeze written"))
        .and_then(|_| {
            #[cfg(windows)]
            return fennec_core::fs::rename_tried_again(&tmp, &at);
            #[cfg(not(windows))]
            std::fs::rename(&tmp, &at)
        })
        .and_then(|_| step("freeze renamed"))
        .and_then(|_| dir_synced(&at))
        .and_then(|_| step("freeze kept"))
        .inspect_err(|_| drop(std::fs::remove_file(&tmp)))
}

/// The tenant a file of a node's directory is the note of, where it is one:
/// what a start gathers as it looks the directory over. One a crash cut
/// short before its rename, which no freeze was answered for, is removed.
pub(super) fn noted(dir: &Path, file: &str) -> Option<String> {
    if let Some(name) = file.strip_suffix(".frozen.writing") {
        if listed(name, dir, file) {
            let _ = std::fs::remove_file(dir.join(file));
        }
        return None;
    }
    let name = file.strip_suffix(".frozen")?;
    listed(name, dir, file).then(|| name.to_string())
}

/// The freezes a node keeps for its tenants.
pub(super) struct Freezes {
    dir: PathBuf,
    /// Read as the node starts, so an open asks memory: a sidecar read there
    /// was 15-20 us of the 67 an empty tenant's open takes. `None` for a
    /// note that does not read.
    notes: Mutex<HashMap<String, Option<Note>>>,
}

impl Freezes {
    /// The notes of the tenants `noted` in `dir`. One beside no file goes, a
    /// delete cut short after it -- but where a swap's image a cut left is
    /// beside the name, kept for a person to put in its place: the file the
    /// freeze is of.
    pub(super) fn open(dir: &Path, noted: Vec<String>) -> Freezes {
        let mut notes = HashMap::new();
        for name in noted {
            let file = dir.join(format!("{name}.fennec"));
            let gone = matches!(std::fs::symlink_metadata(&file),
                Err(e) if e.kind() == io::ErrorKind::NotFound);
            if gone && !fennec_core::fs::anything_beside(&file) {
                let _ = unlink(dir, &name);
                continue;
            }
            let text = std::fs::read_to_string(path(dir, &name)).ok();
            notes.insert(name, text.and_then(|t| Note::read(&t)));
        }
        Freezes {
            dir: dir.to_path_buf(),
            notes: Mutex::new(notes),
        }
    }

    fn notes(&self) -> MutexGuard<'_, HashMap<String, Option<Note>>> {
        self.notes.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a freeze is kept for `name`'s file, or for one before it.
    pub(super) fn holds(&self, name: &str) -> bool {
        self.notes().contains_key(name)
    }

    /// The move whose freeze is kept for `name`.
    pub(super) fn by(&self, name: &str) -> Option<u64> {
        self.notes().get(name).copied().flatten().map(|n| n.by)
    }

    /// The move holding `name` frozen as its file opens -- found as `file`
    /// before the open could rename it, at the change `seq`, and `following`
    /// or not -- 0 where the note does not say. A freeze kept for another
    /// file, or let go by a server that keeps none, is put away, and said.
    /// A tenant with none pays a map's look.
    pub(super) fn standing(
        &self,
        name: &str,
        file: Option<Binding>,
        seq: u64,
        following: bool,
    ) -> Option<u64> {
        let note = *self.notes().get(name)?;
        let ended = match note {
            // Its move's source failed over and made a replica's since, or
            // under way to be: a copy takes no write but its primary's.
            _ if following => "it follows another node's now",
            Some(n) if !names(&self.dir, name, &n, file) => "the file there is another",
            Some(n) if seq > n.seq => "it took writes since, by a server that keeps no freeze",
            _ => {
                let by = note.map_or(0, |n| n.by);
                let whose = match by {
                    0 => format!("by a move {name}.frozen does not name"),
                    by => format!("by the move {}", instance::text(by)),
                };
                crate::log!(
                    "tenant `{name}` is frozen still, {whose}: it takes no write until that \
                     move's router ends it, or POST /_admin/tenants/{name}/thaw"
                );
                return Some(by);
            }
        };
        match self.end(name) {
            Ok(()) => crate::log!("tenant `{name}` is frozen no more: {ended}"),
            Err(e) => crate::log!(
                "tenant `{name}` is frozen no more ({ended}), but {name}.frozen was not \
                 removed: {e}"
            ),
        }
        None
    }

    /// Keeps `note` for `name`, on disk before it returns, the identity it
    /// names with it: written by a create, that was synced by nothing. Asked
    /// again for the move it is kept for, nothing is written. One freeze or
    /// thaw of a tenant at a time ([`super::Fence::noting`]).
    pub(super) fn keep(&self, name: &str, note: Note) -> io::Result<()> {
        // Told before anything is synced: an image renamed over the file from
        // here on has its sidecar synced ([`Self::swapping`]), one before it
        // by the sync below.
        let was = {
            let mut notes = self.notes();
            let one = |n: &Note| (n.by, n.of) == (note.by, note.of);
            if matches!(notes.get(name), Some(Some(n)) if one(n)) {
                return Ok(());
            }
            notes.insert(name.to_string(), Some(note))
        };
        let kept = instance::sync(&self.dir, name).and_then(|_| write(&self.dir, name, &note));
        if kept.is_err() {
            // As it was: asked again, it is written again. A thaw unlinks
            // what is there, told of here or not.
            let mut notes = self.notes();
            match was {
                Some(was) => notes.insert(name.to_string(), was),
                None => notes.remove(name),
            };
        }
        kept
    }

    /// Has the note of `name`'s file, at `path`, name it as it stands, where
    /// a compact renamed an image over it while it was frozen: before a
    /// delete puts its identity away, and before the node's stop or the next
    /// swap writes its sidecar over in place, which a power loss may leave
    /// torn. The note's inode is then all that says whose freeze it is. Each
    /// goes on where that failed, as only a kill or a power loss right after
    /// would tell. One with no freeze pays a map's look.
    pub(super) fn rebind(&self, name: &str, path: &Path) {
        let Some(Some(note)) = self.notes().get(name).copied() else {
            return;
        };
        let Some(note) = rebound(&self.dir, name, note, path) else {
            return;
        };
        if write(&self.dir, name, &note).is_ok() {
            self.notes().insert(name.to_string(), Some(note));
        }
    }

    /// Forgets the freeze of `name`'s file, gone by now: its note unlinked
    /// and nothing synced, since one a power loss brings back is beside no
    /// file, and goes at the next start ([`Self::open`]).
    pub(super) fn forget(&self, name: &str) -> io::Result<()> {
        unlink(&self.dir, name)?;
        self.notes().remove(name);
        Ok(())
    }

    /// Keeps no freeze for `name` from here on, on disk before it returns.
    /// One with none pays an unlink that finds nothing.
    pub(super) fn end(&self, name: &str) -> io::Result<()> {
        // Held and not there, its unlink's sync failed the last time.
        if unlink(&self.dir, name)? || self.holds(name) {
            step("freeze unlinked")?;
            dir_synced(&path(&self.dir, name))?;
            step("freeze ended")?;
            self.notes().remove(name);
        }
        Ok(())
    }

    /// Before this process renames an image over `name`'s file, its sidecar
    /// naming both ([`instance::swapping`]): the sidecar on disk, where a
    /// freeze is kept for the file. The rename is made durable by its
    /// directory's sync, the sidecar by nothing: a power loss that kept the
    /// one and not the other left a file its identity did not name, and its
    /// freeze let go.
    pub(super) fn swapping(&self, name: &str) {
        if !self.holds(name) {
            return;
        }
        if let Err(e) = instance::sync(&self.dir, name) {
            crate::log!(
                "tenant `{name}`'s identity was not synced before its file's next image, and a \
                 power loss now may end its freeze: {e}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{killed, replicating, run, scratch};
    use super::super::{Kept, Refused, Tenants, AT, FAILS};
    use crate::quota::Set;
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    /// A registry over a directory of its own, a row in its tenant `t`.
    fn made(tag: &str) -> (PathBuf, Tenants) {
        let dir = scratch(tag);
        let reg = replicating(&dir);
        let t = reg.create("t").unwrap();
        run(&t, "create collection n (i int)");
        run(&t, "put n {i: 1}");
        t.db.write().unwrap().sync().unwrap();
        drop(t);
        (dir, reg)
    }

    /// Whether a node started over `dir` holds `t` frozen, `None` where it
    /// has no such tenant; and whether it keeps a note of it after.
    fn started(dir: &Path) -> (Option<bool>, bool) {
        let frozen = match replicating(dir).get("t") {
            Ok(t) => Some(t.is_frozen()),
            Err(Refused(404, _)) => None,
            Err(Refused(status, why)) => panic!("{status}: {why}"),
        };
        (frozen, dir.join("t.frozen").exists())
    }

    /// The same of a node killed as its files stand now. Its files are these
    /// by a second name each ([`killed`]), and its start appends to the
    /// tenant's, the fork of a run that did not stop clean: the registry
    /// over `dir` freezes, thaws, rewrites it whole or removes it after, and
    /// writes nothing else there. (Cut back off for it instead, Windows
    /// refuses the cut of a file a view maps.)
    fn restarted(dir: &Path) -> (Option<bool>, bool) {
        let left = killed(dir, "frozen-restarted");
        let found = started(&left);
        let _ = std::fs::remove_dir_all(left);
        found
    }

    const FROZEN: (Option<bool>, bool) = (Some(true), true);
    const FREE: (Option<bool>, bool) = (Some(false), false);
    const GONE: (Option<bool>, bool) = (None, false);

    /// A freeze naming its move is the file's until that move ends: a node
    /// started again over it takes no write of the tenant's, its quota, its
    /// hooks and a follow naming no file refused before anything opened it,
    /// its rows past their time swept by none. In the process's memory
    /// alone, it went with an upgrade's restart or a crash while its move
    /// was not settled, and the source took writes the target held none of.
    #[test]
    fn a_freeze_naming_its_move_outlives_its_nodes_process() {
        for asked in ["quota", "hooks", "follow", "a start"] {
            let (dir, reg) = made("frozen-kept");
            let t = reg.get("t").unwrap();
            run(&t, "create collection x (at timestamp @ttl(1s))");
            run(&t, "put x {at: 1}");
            t.db.write().unwrap().sync().unwrap();
            drop(t);
            let id = reg.freeze_as("t", Some(0xa1)).unwrap();
            let left = killed(&dir, "frozen-kept-killed");
            let node = replicating(&left);
            match asked {
                "quota" => {
                    let told = node.set_quota("t", Set::default());
                    assert!(matches!(told, Err(Refused(409, _))), "{told:?}");
                }
                "hooks" => {
                    let told = node.with_hooks("t", true, &mut |_, _| Ok(String::new()));
                    assert!(matches!(told, Err(Refused(409, _))), "{told:?}");
                }
                "follow" => {
                    let told = node.follow("t", Some("http://127.0.0.1:9"));
                    assert!(matches!(told, Err(Refused(409, _))), "{told:?}");
                }
                _ => assert!(node.resume_following().is_empty()),
            }
            let open = node.stats().open;
            assert!(matches!(&open[..], [(n, _, true)] if n == "t"), "{open:?}");
            assert_eq!(node.sweep_expired("t").unwrap(), 0, "swept");
            assert_eq!(node.close_idle(Duration::ZERO), 0, "closed");
            assert!(node.thaw_as("t", Some(0xb2)).unwrap(), "another move's");
            assert_eq!(node.freeze_as("t", Some(0xa1)).unwrap(), id);
            assert!(!node.thaw_as("t", Some(0xa1)).unwrap());
            assert_eq!(node.sweep_expired("t").unwrap(), 1, "thawed");
            assert_eq!(restarted(&left), FREE, "thawed, by its node's next start");
            drop((node, reg));
            for d in [dir, left] {
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }

    /// Killed anywhere in a freeze, a thaw or a delete, a node starts again
    /// over a tenant that is frozen from the note's rename on -- nothing
    /// was answered before -- and until the note is unlinked: no write is
    /// taken between, and a file still there as its delete was cut short is
    /// held by its inode, its identity gone. None leaves a note whose file
    /// or freeze is gone.
    #[test]
    fn a_node_killed_anywhere_in_a_freeze_or_its_end_starts_with_it_whole() {
        type Cut = Vec<(&'static str, (Option<bool>, bool))>;
        // What a node killed at each step of `what` starts with, over a
        // tenant frozen by the move `held` before, or by none.
        let cut = |held: Option<u64>, what: &dyn Fn(&Tenants)| -> Cut {
            let (dir, reg) = made("frozen-cut");
            if let Some(by) = held {
                reg.freeze_as("t", Some(by)).unwrap();
            }
            let steps: Rc<RefCell<Cut>> = Default::default();
            let (from, noted) = (dir.clone(), Rc::clone(&steps));
            let note = move |step| noted.borrow_mut().push((step, restarted(&from)));
            AT.with(|at| *at.borrow_mut() = Some(Box::new(note)));
            what(&reg);
            AT.with(|at| *at.borrow_mut() = None);
            drop(reg);
            let _ = std::fs::remove_dir_all(dir);
            steps.take()
        };
        let freeze = |reg: &Tenants| assert!(reg.freeze_as("t", Some(0xa1)).unwrap().is_some());
        let thaw = |reg: &Tenants| assert!(!reg.thaw_as("t", Some(0xa1)).unwrap());
        let kept = [
            ("freeze written", FREE),
            ("freeze renamed", FROZEN),
            ("freeze kept", FROZEN),
        ];
        assert_eq!(cut(None, &freeze), kept);
        assert_eq!(cut(Some(0xa1), &freeze), [], "asked again, written again");
        // It takes the place of another move's, held at every step by one of
        // the two.
        let taken = cut(Some(0xb2), &freeze);
        assert_eq!(taken[0], ("freeze written", FROZEN));
        assert_eq!(taken[1..], kept[1..]);
        let ended = [("freeze unlinked", FREE), ("freeze ended", FREE)];
        assert_eq!(cut(Some(0xa1), &thaw), ended);
        let deleted = [("identity put away", FROZEN), ("file removed", GONE)];
        assert_eq!(cut(Some(0xa1), &|reg| reg.delete("t").unwrap()), deleted);
    }

    /// A freeze naming no move -- by hand, a 0.2.0 router's -- is its
    /// process's: nobody is bound to end it, and a restart does. Laid over
    /// one kept for a move, it leaves that one to the next process until the
    /// move's own thaw, which ends that one alone: its note left there, the
    /// restart that ends the hand's froze the tenant for a move ended, with
    /// nobody to thaw it.
    #[test]
    fn a_freeze_naming_no_move_is_its_processs() {
        let (dir, reg) = made("frozen-unnamed");
        reg.freeze("t").unwrap();
        assert_eq!(restarted(&dir), FREE);
        reg.thaw("t").unwrap();
        reg.freeze_as("t", Some(0xa1)).unwrap();
        reg.freeze("t").unwrap();
        assert_eq!(restarted(&dir), FROZEN, "its move's under way");
        assert!(reg.thaw_as("t", Some(0xb2)).unwrap(), "another move's");
        assert_eq!(restarted(&dir), FROZEN, "ended by another move's thaw");
        assert!(reg.thaw_as("t", Some(0xa1)).unwrap(), "left to its hand");
        assert!(reg.get("t").unwrap().is_frozen());
        assert_eq!(restarted(&dir), FREE, "for a move ended");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A thaw naming no move, and a delete, end whatever freezes they met, a
    /// move's and one laid over it: each as that move's own thaw does, a
    /// freeze of it landing after them refused.
    #[test]
    fn what_ends_a_freeze_unnamed_ends_its_move_here() {
        let (dir, reg) = made("frozen-ended");
        let mut of = 0xa1;
        for deleted in [false, true] {
            for over in [false, true] {
                of += 1;
                reg.freeze_as("t", Some(of)).unwrap();
                if over {
                    reg.freeze("t").unwrap();
                }
                match deleted {
                    true => {
                        reg.delete("t").unwrap();
                        reg.create("t").unwrap();
                    }
                    false => reg.thaw("t").unwrap(),
                }
                let late = reg.freeze_as("t", Some(of));
                let what = format!("deleted: {deleted}, over: {over}: {late:?}");
                assert!(matches!(late, Err(Refused(409, _))), "{what}");
                assert_eq!(restarted(&dir), FREE, "{what}");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A hold leaves the freeze it meets as it is, a hand's or that of a
    /// move another router makes, for whoever made it to end: taken over by
    /// the held move's name, that one ended with the held move's thaw, a
    /// source taking writes in the middle of its move. Where none stands it
    /// is a freeze as any, kept, and refused once its move ended.
    #[test]
    fn a_hold_leaves_anothers_freeze_as_it_is() {
        let (dir, reg) = made("frozen-held");
        for (of, other) in [(0xa1, None), (0xa2, Some(0xb2))] {
            reg.freeze_as("t", other).unwrap();
            assert!(reg.hold_as("t", Some(of)).unwrap().is_some());
            let left = if other.is_some() { FROZEN } else { FREE };
            assert_eq!(restarted(&dir), left, "{other:?}: by the held move");
            assert!(reg.thaw_as("t", Some(of)).unwrap(), "{other:?}: ended");
            assert!(!reg.thaw_as("t", other).unwrap());
            let late = reg.hold_as("t", Some(of));
            assert!(matches!(late, Err(Refused(409, _))), "{late:?}");
            assert!(!reg.get("t").unwrap().is_frozen(), "{other:?}");
        }
        for _ in 0..2 {
            assert!(reg.hold_as("t", Some(0xa3)).unwrap().is_some());
            assert_eq!(restarted(&dir), FROZEN);
        }
        assert!(!reg.thaw_as("t", Some(0xa3)).unwrap());
        assert_eq!(restarted(&dir), FREE);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A file put in a frozen one's place by hand while its node is down, or
    /// by a `fennec restore`, is held by no freeze of the one before, whether
    /// its sidecar was left there or removed with it; and a tenant made
    /// again, installed or told to follow is another file too.
    #[test]
    fn a_later_file_at_the_place_is_held_by_none() {
        for by in ["hand", "hand, its sidecar removed", "restore", "0.2.0"] {
            let (dir, reg) = made("frozen-by-hand");
            reg.freeze_as("t", Some(0xa1)).unwrap();
            drop(reg);
            let (path, other) = (dir.join("t.fennec"), dir.join("other"));
            std::fs::copy(&path, &other).unwrap();
            match by {
                "restore" => crate::instance::put_away_beside(&path).unwrap(),
                "hand, its sidecar removed" => {
                    std::fs::remove_file(dir.join("t.instance")).unwrap();
                }
                _ => {}
            }
            std::fs::rename(&other, &path).unwrap();
            // What a node of it leaves: a tenant deleted and made again, the
            // note, which it does not know, beside.
            if by == "0.2.0" {
                crate::instance::stamp(&dir, "t", &path, 0xb2, None).unwrap();
            }
            assert_eq!(started(&dir), FREE, "by {by}");
            let _ = std::fs::remove_dir_all(dir);
        }
        for by in ["a create", "an install", "a follow"] {
            let (dir, reg) = made("frozen-made-again");
            let image = reg.export("t").unwrap();
            let id = reg.freeze_as("t", Some(0xa1)).unwrap().unwrap();
            assert!(dir.join("t.frozen").exists());
            // Gone by a hand, or by a binary that knows no note.
            let gone = || {
                reg.delete("t").unwrap();
                std::fs::write(dir.join("t.frozen"), b"1 left behind").unwrap();
            };
            match by {
                "a create" => {
                    gone();
                    drop(reg.create("t").unwrap());
                }
                "an install" => {
                    gone();
                    reg.import("t", &image).unwrap();
                }
                _ => {
                    let url = Some("http://127.0.0.1:9");
                    let told = reg.follow_as("t", url, None, None, Some(&[id]), false);
                    assert!(matches!(told, Ok(Some(_))), "{told:?}");
                }
            }
            assert!(!dir.join("t.frozen").exists(), "kept over {by}");
            assert!(!reg.get("t").unwrap().is_frozen(), "{by}");
            for (_, f) in reg.followers() {
                f.halt();
            }
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A move's source failed over since is made its tenant's replica by the
    /// identity it carries whether or not its node started again since, and
    /// its freeze goes with what it was: none outlives the process over a
    /// copy, which a failover would have promoted frozen.
    #[test]
    fn a_frozen_file_follows_by_its_identity_after_a_restart() {
        let (dir, reg) = made("frozen-followed");
        let id = reg.freeze_as("t", Some(0xa1)).unwrap().unwrap();
        let left = killed(&dir, "frozen-followed-killed");
        let node = replicating(&left);
        let url = Some("http://127.0.0.1:9");
        let other = node.follow_as("t", url, None, None, Some(&[id ^ 1]), false);
        assert!(matches!(other, Err(Kept::Other(Some(had))) if had == id));
        assert!(node.get("t").unwrap().is_frozen());
        let told = node.follow_as("t", url, None, Some(0xf0), Some(&[id]), false);
        assert!(matches!(told, Ok(Some(0xf0))), "{told:?}");
        assert!(!node.get("t").unwrap().is_frozen());
        assert!(!left.join("t.frozen").exists());

        // The copy it is, frozen by a router far behind that has it for its
        // move's source still, is held by this process alone.
        assert_eq!(node.freeze_as("t", Some(0xb2)).unwrap(), Some(0xf0));
        assert!(left.join("t.frozen").exists());
        let again = killed(&left, "frozen-followed-again");
        let after = replicating(&again);
        assert!(!after.get("t").unwrap().is_frozen(), "a copy, frozen");
        assert!(!again.join("t.frozen").exists());
        for (_, f) in node.followers().into_iter().chain(after.followers()) {
            f.halt();
        }
        for d in [dir, left, again] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// A compact runs beside a frozen tenant as beside any, and the image it
    /// renames over the file is the file: frozen on either side of the
    /// rename, and after another in the next process; and so where a delete
    /// stops with the identity put away, the note then naming the image.
    #[test]
    fn a_frozen_file_compacted_is_frozen_after_a_kill() {
        let (dir, reg) = made("frozen-swap");
        reg.freeze_as("t", Some(0xa1)).unwrap();
        let path = dir.join("t.fennec");
        let ino = |p: &Path| crate::instance::binding(p).unwrap();
        for _ in 0..2 {
            let t = reg.get("t").unwrap();
            let image = fennec_core::fs::beside(&path, "beside");
            std::fs::copy(&path, &image).unwrap();
            crate::instance::swapping(&mut t.bound(), &path, &image);
            assert_eq!(restarted(&dir), FROZEN, "before the rename");
            std::fs::remove_file(&image).unwrap();
            let was = ino(&path);
            run(&t, "compact n");
            assert_ne!(ino(&path), was, "the same file");
            assert_eq!(restarted(&dir), FROZEN, "after it");
        }
        // Its own once more, no start's fork in it.
        run(&reg.get("t").unwrap(), "compact n");
        FAILS.with(|f| f.set(Some("identity put away")));
        let refused = reg.delete("t");
        FAILS.with(|f| f.set(None));
        assert!(matches!(refused, Err(Refused(500, _))), "{refused:?}");
        assert!(reg.instance("t").is_none(), "an identity kept");
        assert_eq!(restarted(&dir), FROZEN, "its delete stopped");
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A node stopped as an upgrade stops it keeps a frozen tenant's graph in
    /// its file, a record on after the change the note names, and starts with
    /// the tenant frozen: what its own process writes there is no write.
    #[test]
    fn a_node_stopped_with_a_frozen_tenants_graph_starts_with_it_frozen() {
        let (dir, reg) = made("frozen-graph");
        let t = reg.get("t").unwrap();
        run(&t, "create collection d (v vector<4> @hnsw(cosine))");
        for i in 0..20 {
            run(&t, &format!("put d {{v: [{i}, 1, 0.5, {}]}}", i % 3));
        }
        t.db.write().unwrap().sync().unwrap();
        drop(t);
        reg.freeze_as("t", Some(0xa1)).unwrap();
        let file = dir.join("t.fennec");
        let len = || std::fs::metadata(&file).unwrap().len();
        let was = len();
        assert_eq!(reg.shutdown(), 1);
        assert!(len() > was, "no graph kept");
        assert_eq!(restarted(&dir), FROZEN);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A delete the disk refused once the file's identity was put away
    /// leaves a source its move has ended with nothing to be taken back by,
    /// and its freeze standing: opened again by the next request, it took
    /// writes no router sends there.
    #[test]
    fn a_delete_that_fails_leaves_its_source_frozen() {
        let (dir, reg) = made("frozen-delete-fails");
        reg.freeze_as("t", Some(0xa1)).unwrap();
        FAILS.with(|f| f.set(Some("identity put away")));
        let refused = reg.delete("t");
        FAILS.with(|f| f.set(None));
        assert!(matches!(refused, Err(Refused(500, _))), "{refused:?}");
        assert!(reg.instance("t").is_none(), "an identity kept");
        assert!(reg.get("t").unwrap().is_frozen(), "thawed by its delete");
        assert_eq!(restarted(&dir), FROZEN);
        reg.delete("t").unwrap();
        assert!(!dir.join("t.frozen").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A node rolled back to a release that keeps no freeze opens its
    /// tenant for writes, and is upgraded again over the note: where the
    /// tenant took writes meanwhile the freeze is let go, its move ended by
    /// a thaw the note was not told of or no worse for it. Where it took
    /// none nothing tells, and it is frozen until thawed.
    #[test]
    fn a_freeze_a_server_that_keeps_none_wrote_past_is_let_go() {
        for wrote in [true, false] {
            let (dir, reg) = made("frozen-rolled-back");
            reg.freeze_as("t", Some(0xa1)).unwrap();
            drop(reg);
            let (note, aside) = (dir.join("t.frozen"), dir.join("aside"));
            std::fs::rename(&note, &aside).unwrap();
            {
                let old = replicating(&dir);
                let t = old.get("t").unwrap();
                assert!(!t.is_frozen(), "{wrote}");
                if wrote {
                    run(&t, "put n {i: 2}");
                }
            }
            std::fs::rename(&aside, &note).unwrap();
            let found = started(&dir);
            assert_eq!(found, if wrote { FREE } else { FROZEN }, "wrote: {wrote}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A note that does not read -- a later release's layout after a
    /// rollback from it, one damaged -- is a freeze whose move is not known:
    /// held, and no router's to end by a name, an operator's by none.
    #[test]
    fn a_note_that_does_not_read_holds_its_tenant() {
        for text in ["2 of a later layout\n", "", "1 00a1 00b2\n"] {
            let (dir, reg) = made("frozen-unread");
            drop(reg);
            std::fs::write(dir.join("t.frozen"), text).unwrap();
            let node = replicating(&dir);
            assert!(node.get("t").unwrap().is_frozen(), "{text:?}");
            assert!(node.thaw_as("t", Some(0xa1)).unwrap(), "{text:?}");
            node.thaw("t").unwrap();
            assert_eq!(restarted(&dir), FREE, "{text:?}");
            drop(node);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A line this layout wrote with more after it reads, so that a later
    /// release may say more of a freeze; and one names a file, a move and an
    /// identity or is no note.
    #[test]
    fn a_note_reads_as_it_was_written() {
        let note = super::Note {
            by: 0xa1,
            of: 0xb2,
            file: (3, 4, 5),
            seq: 6,
        };
        let line = "1 00000000000000a1 00000000000000b2 3 4 5 6\n";
        assert_eq!(note.text(), line);
        for text in [
            line,
            line.trim_end(),
            "1 00000000000000a1 00000000000000b2 3 4 5 6 and\nmore",
        ] {
            assert_eq!(super::Note::read(text), Some(note), "{text:?}");
        }
        let cut = &line[..line.len() - 3];
        for text in [
            "",
            "\n",
            cut,
            "2 00000000000000a1 00000000000000b2 3 4 5 6\n",
            "1 0000000000000000 00000000000000b2 3 4 5 6\n",
            "1 00000000000000a1 b2 3 4 5 6\n",
            "1 00000000000000a1 00000000000000b2 3 0 0 6\n",
            "1 00000000000000a1 00000000000000b2 3 4 5 -6\n",
        ] {
            assert_eq!(super::Note::read(text), None, "{text:?}");
        }
    }

    /// A freeze the disk would not keep is answered all the same, in memory
    /// as every one was: a node whose disk is full is one its tenants are
    /// moved off. Asked again, it is kept.
    #[test]
    fn a_freeze_the_disk_will_not_keep_is_still_one() {
        for step in ["freeze written", "freeze renamed", "freeze kept"] {
            let (dir, reg) = made("frozen-unkept");
            FAILS.with(|f| f.set(Some(step)));
            let told = reg.freeze_as("t", Some(0xa1));
            FAILS.with(|f| f.set(None));
            assert!(matches!(told, Ok(Some(_))), "{step}: {told:?}");
            assert!(reg.get("t").unwrap().is_frozen(), "{step}");
            assert!(!dir.join("t.frozen.writing").exists(), "{step}");
            assert!(reg.freeze_as("t", Some(0xa1)).is_ok(), "{step}");
            assert_eq!(restarted(&dir), FROZEN, "{step}: asked again");
            assert!(!reg.thaw_as("t", Some(0xa1)).unwrap());
            assert_eq!(restarted(&dir), FREE, "{step}: thawed");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// A thaw whose note would not go is refused, the tenant frozen still,
    /// and ends it asked again -- as its router asks at its next look.
    #[test]
    fn a_thaw_that_cannot_end_its_note_leaves_the_tenant_frozen() {
        let (dir, reg) = made("frozen-unthawed");
        reg.freeze_as("t", Some(0xa1)).unwrap();
        FAILS.with(|f| f.set(Some("freeze unlinked")));
        let told = reg.thaw_as("t", Some(0xa1));
        FAILS.with(|f| f.set(None));
        assert!(matches!(told, Err(Refused(500, _))), "{told:?}");
        assert!(reg.get("t").unwrap().is_frozen());
        assert!(!reg.thaw_as("t", Some(0xa1)).unwrap());
        assert!(!reg.get("t").unwrap().is_frozen());
        assert_eq!(restarted(&dir), FREE);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A thaw landing while its freeze waits for a request in flight -- its
    /// router gave the freeze up -- ends it, and leaves no note of a move
    /// undone: written after the thaw, it froze the tenant at the next start
    /// with nobody to thaw it.
    #[test]
    fn a_thaw_while_its_freeze_waits_leaves_no_note() {
        let (dir, reg) = made("frozen-raced");
        let reg = Arc::new(reg);
        let t = reg.get("t").unwrap();
        let flying = t.enter();
        let freezing = {
            let reg = Arc::clone(&reg);
            std::thread::spawn(move || reg.freeze_as("t", Some(0xa1)))
        };
        let end = Instant::now() + Duration::from_secs(30);
        while !t.is_frozen() {
            assert!(Instant::now() < end, "never frozen");
            std::thread::yield_now();
        }
        assert!(!reg.thaw_as("t", Some(0xa1)).unwrap());
        drop(flying);
        let told = freezing.join().unwrap();
        assert!(matches!(told, Err(Refused(409, _))), "{told:?}");
        assert!(!t.is_frozen());
        drop(t);
        assert_eq!(restarted(&dir), FREE);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A freeze asked again by the move whose freeze stands waits for
    /// nobody: what was in flight as it was made has ended, and no write
    /// began since. Waiting as the first did, each a router asked at its
    /// looks held every read of the tenant behind the longest one running,
    /// a millisecond's 10.4 s beside one of 10.8. So after a restart, and
    /// where the disk would not keep the freeze. One asked while the first
    /// waits still waits with it; and where the tenant was thawed since, the
    /// first has it all to wait for again -- here by hand from a freeze by
    /// hand over the move's, which the disk had kept none of, so nothing told
    /// the node that move had ended.
    #[test]
    fn a_freeze_asked_again_waits_for_no_read() {
        for how in ["kept", "kept over a restart", "not kept"] {
            let (dir, reg) = made("frozen-again");
            FAILS.with(|f| f.set((how == "not kept").then_some("freeze written")));
            assert!(reg.freeze_as("t", Some(0xa1)).unwrap().is_some());
            FAILS.with(|f| f.set(None));
            assert_eq!(dir.join("t.frozen").exists(), how != "not kept");
            let left = (how == "kept over a restart").then(|| killed(&dir, "frozen-again-left"));
            let reg = Arc::new(left.as_ref().map_or_else(|| reg, |d| replicating(d)));
            let t = reg.get("t").unwrap();
            let reading = t.enter();
            let (tell, told) = std::sync::mpsc::channel();
            let asking = {
                let reg = Arc::clone(&reg);
                std::thread::spawn(move || {
                    for hold in [true, false] {
                        let id = match hold {
                            true => reg.hold_as("t", Some(0xa1)),
                            false => reg.freeze_as("t", Some(0xa1)),
                        };
                        let _ = tell.send(id.is_ok_and(|id| id.is_some()));
                    }
                })
            };
            for _ in 0..2 {
                let answered = told.recv_timeout(Duration::from_secs(30));
                assert_eq!(answered, Ok(true), "{how}: it waited for a read");
            }
            drop(reading);
            asking.join().unwrap();
            drop(t);
            for d in [Some(dir), left].into_iter().flatten() {
                let _ = std::fs::remove_dir_all(d);
            }
        }

        for thawed_since in [false, true] {
            let (dir, reg) = made("frozen-again-early");
            let reg = Arc::new(reg);
            if thawed_since {
                FAILS.with(|f| f.set(Some("freeze written")));
                reg.freeze_as("t", Some(0xa1)).unwrap();
                FAILS.with(|f| f.set(None));
                reg.freeze("t").unwrap();
                reg.thaw("t").unwrap();
            }
            let t = reg.get("t").unwrap();
            let writing = t.enter();
            let (tell, told) = std::sync::mpsc::channel();
            let ask = || {
                let (reg, tell) = (Arc::clone(&reg), tell.clone());
                std::thread::spawn(move || {
                    let id = reg.freeze_as("t", Some(0xa1));
                    let _ = tell.send(id.is_ok());
                })
            };
            let what = format!("thawed since: {thawed_since}");
            let (first, asked) = (ask(), Instant::now());
            while !t.is_frozen() {
                assert!(asked.elapsed() < Duration::from_secs(30), "{what}");
                std::thread::yield_now();
            }
            let second = ask();
            let early = told.recv_timeout(Duration::from_millis(200));
            assert!(early.is_err(), "answered with a write in flight, {what}");
            drop(writing);
            for a in [first, second] {
                a.join().unwrap();
                assert_eq!(told.recv(), Ok(true), "{what}");
            }
            drop(t);
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// What a node killed as its files stand now starts with, its tenant's
    /// sidecar left empty, as a power loss may leave a file written over and
    /// synced by nothing.
    fn torn(dir: &Path) -> (Option<bool>, bool) {
        let left = killed(dir, "frozen-torn");
        let side = left.join("t.instance");
        std::fs::remove_file(&side).unwrap();
        std::fs::write(&side, b"").unwrap();
        let found = started(&left);
        let _ = std::fs::remove_dir_all(left);
        found
    }

    /// A frozen file compacted since is held after a power loss that tore
    /// its sidecar as a clean stop, or the next compact, wrote that over:
    /// the note names the file as it stands before either does. Naming the
    /// inode from before the first compact, it held nothing once nothing
    /// said whose the file was, and the source took writes.
    #[test]
    fn a_frozen_file_compacted_is_frozen_once_its_sidecar_is_torn() {
        let (dir, reg) = made("frozen-torn-of");
        reg.freeze_as("t", Some(0xa1)).unwrap();
        assert_eq!(torn(&dir), FROZEN, "as it was frozen");
        run(&reg.get("t").unwrap(), "compact n");
        let steps: Rc<RefCell<Vec<_>>> = Default::default();
        let (from, noted) = (dir.clone(), Rc::clone(&steps));
        // The sidecar is written over only once the note is kept.
        let note = move |step| {
            let found = match step {
                "freeze kept" => torn(&from),
                _ => restarted(&from),
            };
            noted.borrow_mut().push((step, found));
        };
        AT.with(|at| *at.borrow_mut() = Some(Box::new(note)));
        run(&reg.get("t").unwrap(), "compact n");
        AT.with(|at| *at.borrow_mut() = None);
        let held = ["freeze written", "freeze renamed", "freeze kept"].map(|s| (s, FROZEN));
        assert_eq!(steps.take(), held, "in the next compact");
        assert_eq!(reg.shutdown(), 1);
        assert_eq!(torn(&dir), FROZEN, "after a clean stop");
        drop(reg);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A node that cannot list its directory does not start: it would serve
    /// by name the files whose freezes it could not read of, a source of a
    /// move taking writes with nothing said.
    #[cfg(unix)]
    #[test]
    fn a_node_that_cannot_list_its_directory_does_not_start() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, reg) = made("frozen-unlisted");
        reg.freeze_as("t", Some(0xa1)).unwrap();
        drop(reg);
        let mode = |m| std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o300);
        // A root's process lists it all the same.
        let listed = std::fs::read_dir(&dir).is_ok();
        let node = Tenants::new(&dir);
        mode(0o700);
        assert_eq!(node.is_ok(), listed, "started with its freezes unread");
        drop(node);
        assert_eq!(started(&dir), FROZEN);
        let _ = std::fs::remove_dir_all(dir);
    }
}
