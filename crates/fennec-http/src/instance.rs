//! A tenant file's identity on its node: what a router names to take back
//! a file it left there, and the one thing the node takes one back by.
//!
//! **Why an identity and not the file's lineage and change.** A file the
//! router left -- a create taken back whose `DELETE` failed, a move's
//! source that would not go -- cannot be told from a later file at the same
//! place by what it holds: a lineage is its history's, and a tenant moved
//! back onto the node brings the same one; a change is the history's count,
//! and a tenant made again on a node without `--replication-token`, where
//! every lineage is none, stands at change 2 as the file left did. Both
//! took a live tenant's one file in #371's reviews. An identity is the
//! file's: 64 random bits minted as the file is made (a create, an
//! import) and as it is made to follow -- a router's follow keeping the one
//! its `PUT` gave only on the file carrying it as it begins, so one landing
//! late gives a later file none -- and minted anew as it is promoted, so a
//! later file at the place -- or the same one made something else --
//! carries another or none, and a router naming the one it learned takes
//! back only the file it left, unchanged since.
//!
//! **Kept beside the file, bound to it and to its role.** In
//! `<tenant>.instance`, as `.follows` and `.quota` are kept: a record in the
//! file would be a kind every binary before refuses and a replica is sent,
//! and the identity is this copy's alone. A file the node did not hold as it
//! changed -- made again by a binary from before this one, which leaves the
//! sidecar where it deletes the file; put in place by an install's rename
//! or a hand -- is another file under an old identity, so the sidecar
//! names the file it was written for: its device, inode and birth time, 0
//! where none was read, held to the inode, the birth time only where both
//! the sidecar and the node reading it name one, and on a Unix never to the
//! device ([`same`]): a device number is the boot's, which a restart may
//! make another -- a volume attached again, disks probed in another order,
//! btrfs, ZFS, NFS, overlayfs -- and compared it lost every identity, and
//! every hook set, of a node started so. A later file at the place is on
//! the file system the one before was on, made there or renamed in, so the
//! device never told it apart. An inode is given another file only once
//! the file holding it goes, and every way of fennec's that removes or
//! replaces a tenant's file puts the sidecar away first -- a create, an
//! install, a follow, a delete or a reclaim, `fennec restore` and `backup
//! --force` ([`put_away_beside`]) -- so a later file at the place never
//! meets one naming its inode, birth time or none; the node's own renames
//! (a `compact`, a checkpoint) keep the file what it was ([`closing`]).
//! Left: a file replaced by hand, or by a binary from before, the sidecar
//! kept, where one side reads no birth time -- a file on another file
//! system put at the place by hand, a link pointed elsewhere, among them --
//! the operator removes `<tenant>.instance` with the file. An open notes
//! the file's binding, one `stat` (a read of the
//! sidecar there added 15-20 us to an empty tenant's 67); a close forgets an
//! identity naming another file than the one opened, and binds it to what
//! this process's own renames made of that one (a `compact`, a checkpoint, a
//! follower taking its primary's image).
//!
//! A kill comes before the close, so each such rename is noted before it is
//! made, under a second line naming the image about to take the file's
//! place ([`swapping`], told by the file's sink): the file there after, on
//! either side of the rename, is one of the two the sidecar names. Bound at
//! the close alone, the first image a copy took -- every copy takes one as
//! it is made -- left its sidecar naming the empty file before, so a node
//! killed and started again carried none of its replicas' identities: the
//! router met each as a file it had not left, noted it for an operator and
//! gave the tenant no replica there, and two nodes down in turn left a
//! tenant with none (`make chaos`'s seeds 8004 and 8046, 2026-12-19).
//!
//! And the sidecar names whether the file was told to follow, its
//! `.follows` there: an identity holds only while that stays so. A
//! promotion removes `.follows`, synced, so the identity of the follow goes
//! with it -- put away by an unlink before it, synced, it took a pair's
//! failover from 4.0 ms a tenant to 5.2 (`fennec-shard`'s `overhead`) --
//! and then stamps a fresh one, unsynced, which the promote answers and the
//! promoting router records: lost to a crash, the file carries none,
//! reported and never followed.
//! A follow puts the identity it had away and the new one in its place in
//! one rename, just before `.follows` is renamed in, whose sync covers both
//! ([`turn`]): no identity it had comes back with a later one, and a node
//! killed as it follows leaves its file named.
//! A file whose binding or role does not hold carries no identity, and none
//! is taken back.
//!
//! The first line is `1 <id> <device> <inode> <birth ns> <n|f>`: a later
//! layout raises the number, which this one reads as no identity, never as
//! one. The second, where a swap wrote one, `next <device> <inode>
//! <birth ns>`: a binary from before reads the first line alone, and finds
//! no identity where the swap was made, as it did.

use std::io;
use std::path::{Path, PathBuf};

/// The header a router proposes an identity in, for a file its call makes
/// or changes: what it notes where the call goes unanswered.
pub const HEADER: &str = "Fennec-Instance";

/// The sidecar's layout.
const LAYOUT: &str = "1";

/// What its second line begins with ([`swapping`]).
const NEXT: &str = "next ";

/// An identity as it is written: 16 hex digits.
pub fn text(id: u64) -> String {
    format!("{id:016x}")
}

/// An identity read from its 16 hex digits: never 0, no file's.
pub fn parse(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.len() != 16 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(s, 16).ok().filter(|&id| id != 0)
}

/// An identity as a JSON value: its text, or `null`.
pub fn json(id: Option<u64>) -> String {
    id.map_or("null".into(), |id| format!("\"{}\"", text(id)))
}

pub(crate) fn path(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.instance"))
}

/// What names the file a sidecar was written for: its device and inode (on
/// Windows its volume and id), its birth time in ns, 0 where none kept.
pub(crate) type Binding = (Word, Word, Word);

/// A binding's number: 64 bits, on Windows 128 -- a file's id there is
/// `FileIdInfo`'s, ReFS's ids 128 bits (`fennec_abi::lock::file_id`).
#[cfg(not(windows))]
pub(crate) type Word = u64;
#[cfg(windows)]
pub(crate) type Word = u128;

/// A file's birth time in nanoseconds, 0 where its file system keeps none
/// -- and on Linux wherever std asks no `statx`, which it asks under glibc
/// alone: every musl binary a release ships reads none -- whose files are
/// bound by their inode alone ([`same`]). Given no identity there, as a
/// review of this branch had it, the drill's musl nodes reported every old
/// primary back from a failover and followed none (`make drill`). An
/// inode is another file's only once its file goes, and every fennec way
/// that removes or replaces a tenant's file puts the sidecar away first
/// ([`put_away`], [`put_away_beside`]).
fn birth(created: io::Result<std::time::SystemTime>) -> u64 {
    let ns = |d: std::time::Duration| d.as_nanos().min(u64::MAX as u128) as u64;
    created
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, ns)
}

/// `file`'s binding as it stands: one `stat`, on Windows one open, its id
/// and creation time read through it. `Unsupported` where neither an inode
/// nor a birth time is kept, which would name every file.
pub(crate) fn binding(file: &Path) -> io::Result<Binding> {
    #[cfg(not(windows))]
    let m = std::fs::metadata(file)?;
    #[cfg(not(windows))]
    let born = birth(m.created());
    // `metadata` there was an open of its own, and `file_id` another.
    #[cfg(windows)]
    let (dev, ino, born) = {
        let (volume, id, created) = fennec_abi::lock::file_id(file)?;
        (Word::from(volume), id, Word::from(birth(Ok(created))))
    };
    #[cfg(test)]
    let born = if tests::NO_BIRTH.with(|c| c.get()) {
        0
    } else {
        born
    };
    #[cfg(unix)]
    let (dev, ino) = {
        use std::os::unix::fs::MetadataExt;
        (m.dev(), m.ino())
    };
    if ino == 0 && born == 0 {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the file system names no file: no inode, no birth time",
        ));
    }
    Ok((dev, ino, born))
}

/// Whether a sidecar's binding `a` names the file bound as `b`: the same
/// inode, and the same birth time where both name one; on Windows the same
/// volume too. A birth time is 0 where none was read -- a file system
/// keeping none, and on Linux every musl binary, every release's
/// ([`birth`]) -- so a node moved between a release's Linux binary and a
/// build reading one, either way, meets its files under bindings naming
/// none. Compared as written, 0 against a birth time was another file:
/// `compat.yml`'s f2, a 0.2.0 musl node's tenant opened by a glibc build,
/// its hook secrets put away -- the only copy: no router keeps one -- and
/// its identity lost. Held there to the inode, not 0, as each of those
/// binaries holds every sidecar it reads; where both name a birth time, to
/// it as before (docs/design/tenants.md, *A birth time is held where both
/// sides name one*).
///
/// A Unix device number is the boot's, not the file's: a cloud volume
/// attached again, device-mapper minors, disks probed in another order, a
/// dynamic major, and btrfs, ZFS, NFS and overlayfs, whose numbers are
/// handed out as they mount, give a file another after a restart -- Docker
/// Desktop's VM gave one 62, then 64, then 62. Compared, a node started so
/// lost every identity and put away every hook set. Written still, as
/// 0.2.0 reads it, and never compared: a later file at the tenant's place
/// -- made there, or renamed in, a rename never crossing a file system --
/// is on the one the file before was on, so the device never told the two
/// apart; the inode with the birth time does (docs/design/tenants.md, *A
/// device number is the boot's*). A Windows volume's serial is written
/// into the volume as it is formatted, and no boot numbers it anew.
pub(crate) fn same(a: Binding, b: Binding) -> bool {
    let born = match (a.2, b.2) {
        (0, _) | (_, 0) => a.1 != 0,
        (x, y) => x == y,
    };
    let volume = cfg!(not(windows)) || a.0 == b.0;
    volume && a.1 == b.1 && born
}

/// Whether the tenant was told to follow: its `.follows` is there.
fn follows(dir: &Path, name: &str) -> bool {
    dir.join(format!("{name}.follows")).exists()
}

/// The sidecar as written.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Sidecar {
    id: u64,
    /// The file it was written for.
    file: Binding,
    /// The image this process was about to rename over that file
    /// ([`swapping`]): the same tenant's file, once it had.
    next: Option<Binding>,
    /// Whether the file was told to follow.
    following: bool,
}

impl Sidecar {
    /// `id` for `file` as it stands -- and, `held` by an open, for the
    /// image a swap under way is about to put in its place.
    fn of(id: u64, file: &Path, following: bool, held: Option<&Bound>) -> io::Result<Sidecar> {
        let file = binding(file)?;
        let next = held.and_then(|h| h.next).filter(|n| !same(*n, file));
        Ok(Sidecar {
            id,
            file,
            next,
            following,
        })
    }

    fn names(&self, file: Binding) -> bool {
        same(self.file, file) || self.next.is_some_and(|n| same(n, file))
    }

    /// Its lines, as [`read`] reads them.
    fn text(&self) -> String {
        let (d, i, b) = self.file;
        let role = if self.following { "f" } else { "n" };
        let mut lines = format!("{LAYOUT} {} {d} {i} {b} {role}\n", text(self.id));
        if let Some((d, i, b)) = self.next {
            lines.push_str(&format!("{NEXT}{d} {i} {b}\n"));
        }
        lines
    }
}

/// The binding a line's next three words are, where they name a file.
pub(crate) fn words<'a>(f: &mut impl Iterator<Item = &'a str>) -> Option<Binding> {
    let mut n = || f.next()?.parse::<Word>().ok();
    // Neither an inode nor a birth time names every file ([`binding`]).
    Some((n()?, n()?, n()?)).filter(|b| b.1 != 0 || b.2 != 0)
}

fn read(dir: &Path, name: &str) -> Option<Sidecar> {
    let text = std::fs::read_to_string(path(dir, name)).ok()?;
    let mut lines = text.lines();
    let mut f = lines.next()?.split(' ');
    if f.next()? != LAYOUT {
        return None;
    }
    let id = parse(f.next()?)?;
    let file = words(&mut f)?;
    let following = match f.next()? {
        "f" => true,
        "n" => false,
        _ => return None,
    };
    let next = lines.next().and_then(|l| l.strip_prefix(NEXT));
    Some(Sidecar {
        id,
        file,
        next: next.and_then(|l| words(&mut l.split(' '))),
        following,
    })
}

/// Writes the sidecar in place, syncing nothing: lost or cut short by a
/// power loss, the line does not read, or names the file or the role
/// before, and either is no identity -- a file kept, never one taken. Read
/// and written under the tenant's slot, an open tenant's with its [`Bound`]
/// held besides, which a swap holds alone, so no reader meets it half
/// written; what must not come back is put away first ([`put_away`]).
/// Beside and renamed, a create took 150 us more in process, against 80 so.
///
/// One write over what is there, cut after it where that was longer, never
/// truncated first: a kill between the two then left a sidecar holding
/// nothing beside a file about to be renamed over. A kill before the cut
/// leaves the end of the line that was second, which either starts with
/// [`NEXT`] and is whole or does not read.
fn write(dir: &Path, name: &str, s: Sidecar) -> io::Result<()> {
    let line = s.text();
    // Made its owner's alone, as its tenant's file is; one there keeps its
    // mode. Opened only where it is no link (`private_beside`): written
    // through one, the line went into whatever file a writer of the
    // directory had it name.
    let mut file = fennec_core::fs::private_beside(
        std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false),
    )
    .open(path(dir, name))?;
    let was = file.metadata()?.len();
    std::io::Write::write_all(&mut file, line.as_bytes())?;
    match was > line.len() as u64 {
        true => file.set_len(line.len() as u64),
        false => Ok(()),
    }
}

/// The identity `file` carries: the sidecar's, where it names this file in
/// the role it has.
pub(crate) fn carried(dir: &Path, name: &str, file: &Path) -> Option<u64> {
    let s = read(dir, name)?;
    (s.names(binding(file).ok()?) && follows(dir, name) == s.following).then_some(s.id)
}

/// The identity of a file this process holds open: the sidecar's, where it
/// names the file as it was when this process took it (`held`, the binding
/// its open saw or its last stamp wrote), in the role it has. Its own
/// renames since are this process's, which the close binds the identity to
/// ([`closing`]).
pub(crate) fn held(dir: &Path, name: &str, held: Option<Binding>) -> Option<u64> {
    let s = read(dir, name)?;
    (held.is_some_and(|h| s.names(h)) && follows(dir, name) == s.following).then_some(s.id)
}

/// Whose a file is by its sidecar ([`whose`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Whose {
    /// The sidecar names it: the identity it carries, in whatever role.
    Its(u64),
    /// The sidecar names another file: this one was put in its place by a
    /// hand, or by a binary from before.
    Another,
    /// No sidecar, or none that reads: what a delete cut short leaves
    /// beside the file it had not removed yet.
    Untold,
}

/// Whose the file bound as `file` is by `name`'s sidecar: what a note kept
/// beside the file and meant for it alone is judged by, a freeze's
/// (`crate::tenants`' `frozen`). [`carried`] answers one of another
/// identity and one of none alike.
pub(crate) fn whose(dir: &Path, name: &str, file: Binding) -> Whose {
    match read(dir, name) {
        Some(s) if s.names(file) => Whose::Its(s.id),
        Some(_) => Whose::Another,
        None => Whose::Untold,
    }
}

/// Puts the sidecar on disk as it stands, its name with the directory's
/// next sync: [`write`] syncs nothing, an identity a power loss takes
/// leaving a file kept and never one taken -- but a freeze kept for a file
/// by its identity would be lost with it. Opened to write, which Windows
/// asks of a handle it flushes, and through no link.
pub(crate) fn sync(dir: &Path, name: &str) -> io::Result<()> {
    fennec_core::fs::private_beside(std::fs::OpenOptions::new().write(true))
        .open(path(dir, name))?
        .sync_all()
}

/// What an open knows its tenant's file as. Its lock is held through every
/// read and write of the sidecar while the tenant is open: a swap comes
/// from whatever thread compacts the file or lands an image on it, under
/// the database's lock and not the slot's, and would have written back an
/// identity a follow put away between the swap's look and its write. Such a
/// thread may hold the database past the tenant: a follow, a take-back and
/// a delete, which let the tenant go, take the file's lock before they
/// touch the sidecar, and a close closes no database another holds.
#[derive(Clone, Copy)]
pub(crate) struct Bound {
    /// The file as the open took it, or as a stamp or a swap since found it.
    pub(crate) file: Option<Binding>,
    /// The image a swap was about to rename over it.
    pub(crate) next: Option<Binding>,
    /// Which open it is, 0 for none: whose the tenant's hook secrets are
    /// ([`crate::tenant_hooks`]).
    pub(crate) open: u64,
}

impl Bound {
    /// `file` as open `open` takes it.
    pub(crate) fn taken(file: Option<Binding>, open: u64) -> Bound {
        let next = None;
        Bound { file, next, open }
    }
}

/// Before this process renames `side`, whole there, over `file`, the
/// tenant's it holds open: both noted, and the sidecar, where it names that
/// file, made to name both, so a kill on either side of the rename leaves
/// the file there named ([`fennec_core::engine::Sink::on_swap`]).
///
/// Noted where there is no sidecar too: a stamp between here and the rename
/// -- a freeze's, of a file that had none -- then names the image as well. A
/// file another put in the place of the one held, by hand, is not named: the
/// rename is about to replace it.
pub(crate) fn swapping(held: &mut Bound, file: &Path, side: &Path) {
    let (Some(dir), Some(name)) = (file.parent(), file.file_stem().and_then(|n| n.to_str())) else {
        return;
    };
    let took = held.file;
    let ours = |b: &Binding| {
        [held.file, held.next]
            .iter()
            .flatten()
            .any(|h| same(*h, *b))
    };
    let now = binding(file).ok().filter(ours).or(took);
    *held = Bound {
        file: now,
        next: binding(side).ok().map(renamed),
        ..*held
    };
    let named = read(dir, name).filter(|s| took.is_some_and(|t| s.names(t)));
    if let (Some(s), Some(file)) = (named, now) {
        let next = held.next;
        if let Err(e) = write(dir, name, Sidecar { file, next, ..s }) {
            crate::log!("tenant `{name}`'s identity was not bound to its file's next image: {e}");
        }
    }
}

/// The binding of a file bound as `b` once it is renamed into another
/// place: on Windows its id alone, no birth time named, since NTFS gives a
/// file renamed into a name the creation time of the one there before
/// (tunneling), and its own is not the one it has after.
fn renamed(b: Binding) -> Binding {
    (b.0, b.1, if cfg!(windows) { 0 } else { b.2 })
}

/// Gives `made`, a tenant's file made beside and about to be renamed into
/// its place, the identity `id` before it has the name: a node killed after
/// the rename leaves it named, and before it no file. Stamped once in place,
/// the file of a node killed between the two, or in the open's fsyncs where
/// it was stamped after them, was one its router had proposed an identity
/// for and could not name.
pub(crate) fn stamp_beside(dir: &Path, name: &str, made: &Path, id: u64) -> io::Result<()> {
    let s = Sidecar::of(id, made, follows(dir, name), None)?;
    let file = renamed(s.file);
    write(dir, name, Sidecar { file, ..s })
}

/// Gives `file` the identity `id`, bound to it and its role as they stand
/// -- and, `held` by an open, to the image a swap under way is about to put
/// in its place.
pub(crate) fn stamp(
    dir: &Path,
    name: &str,
    file: &Path,
    id: u64,
    held: Option<&mut Bound>,
) -> io::Result<()> {
    let s = Sidecar::of(id, file, follows(dir, name), held.as_deref())?;
    write(dir, name, s)?;
    if let Some(held) = held {
        held.file = Some(s.file);
    }
    Ok(())
}

/// Turns the identity of `file`, about to be told to follow -- its new
/// `.follows` written beside, synced, and renamed in next: the one it had
/// goes, and `id`, where the follow gives one, is there in its place, in
/// the role the file then has. One rename, so a kill before it leaves the
/// identity the file had, a copy's or an old primary's, and one after it
/// the new: put away first and given once the file was open again, as it
/// was, a copy killed in the fsyncs between carried none, and its router,
/// which knew both, had to leave it to an operator (14 kills of 14). Left:
/// an old primary, or a file just made, killed between this rename and
/// `.follows`', its identity naming a role it does not have yet.
///
/// Synced by the directory's sync after `.follows` is renamed in, and its
/// bytes by nothing: a power loss leaves it whole, empty -- none -- or the
/// one before with the `.follows` before. Written in place over that one it
/// could have come back under the new `.follows`, and held again, a live
/// tenant's, once a promotion removed it. One that would not be written is
/// put away as ever, the follow going on ([`stamp`] gives it after).
pub(crate) fn turn(
    dir: &Path,
    name: &str,
    file: &Path,
    id: Option<u64>,
    held: Option<&mut Bound>,
) -> io::Result<()> {
    let to = path(dir, name);
    let beside = dir.join(format!("{name}.instance.writing"));
    let turned = id.map(|id| {
        let s = Sidecar::of(id, file, true, held.as_deref())?;
        let mut f = fennec_core::fs::create_like(&beside, &to)?;
        std::io::Write::write_all(&mut f, s.text().as_bytes())?;
        drop(f);
        std::fs::rename(&beside, &to)?;
        if let Some(held) = held {
            held.file = Some(s.file);
        }
        Ok::<_, io::Error>(())
    });
    match turned {
        Some(Ok(())) => Ok(()),
        Some(Err(_)) | None => put_away(dir, name),
    }
}

/// Puts the identity away before the file is made, removed or replaced,
/// syncing nothing itself. Kept, one beside a file removed or renamed over
/// would name an inode the next file there may be given ([`birth`]).
pub(crate) fn put_away(dir: &Path, name: &str) -> io::Result<()> {
    match std::fs::remove_file(path(dir, name)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// [`put_away`] for a database file a way other than its node renames
/// over -- `fennec restore`, `fennec backup --force`: `<tenant>.instance`
/// beside `<tenant>.fennec`, and through a link the one beside the file it
/// leads to as well. The freeze kept for that file stands until another is
/// in its place ([`replaced_beside`]), its note naming the file as it is
/// now: put away here too, one whose rename then failed left a move's source
/// to take writes at its node's next start.
pub fn put_away_beside(file: &Path) -> io::Result<()> {
    each_beside(file, |dir, name, f| {
        crate::tenants::rebind_freeze(dir, name, f)?;
        put_away(dir, name)
    })
}

/// After the rename [`put_away_beside`] came before, durable: the freeze kept
/// for the file replaced goes. One that stays holds none, a node letting go
/// of another file's as it starts (`crate::tenants`' `frozen`).
pub fn replaced_beside(file: &Path) {
    let _ = each_beside(file, |dir, name, _| {
        crate::tenants::unlink_freeze(dir, name).map(|_| ())
    });
}

/// `what` of the directory and the tenant's name of the database `file` and,
/// through a link, of the one it leads to.
fn each_beside(
    file: &Path,
    mut what: impl FnMut(&Path, &str, &Path) -> io::Result<()>,
) -> io::Result<()> {
    for f in [file.to_path_buf(), fennec_core::fs::resolved(file)] {
        let name = f.file_stem().and_then(|n| n.to_str());
        if let (Some(dir), Some(name), true) =
            (f.parent(), name, f.extension() == Some("fennec".as_ref()))
        {
            what(dir, name, &f)?;
        }
    }
    Ok(())
}

/// At a close of a file held since its open: the identity bound to what
/// this process's own renames made of it (a `compact`, a checkpoint, a
/// follower taking its primary's image), in the role it was written in,
/// where the sidecar names the file as this process took it (`held`), and
/// forgotten where it names another -- one put in place before the open,
/// by a hand, a restore or a binary from before, under an identity it does
/// not carry. Not synced: lost, the binding names the file before, which
/// the file is not -- a file kept, never one taken.
pub(crate) fn closing(dir: &Path, name: &str, held: Option<Binding>, file: &Path) {
    let p = path(dir, name);
    let Some(s) = read(dir, name) else {
        // Cut short, or a layout this binary does not read: no identity,
        // said so by leaving none.
        if p.exists() {
            let _ = std::fs::remove_file(&p);
        }
        return;
    };
    if !held.is_some_and(|h| s.names(h)) {
        if let Err(e) = std::fs::remove_file(&p) {
            crate::log!("tenant `{name}`'s identity names another file, and stays: {e}");
        }
        return;
    }
    match binding(file) {
        // A swap's line goes with the file it was before it, or with an
        // image that never took its place.
        Ok(file) if s.next.is_some() || !same(s.file, file) => {
            let next = None;
            if let Err(e) = write(dir, name, Sidecar { file, next, ..s }) {
                crate::log!("tenant `{name}`'s identity was not bound to its file again: {e}");
            }
        }
        _ => {}
    }
}

/// The identities a router names, as a JSON array of their texts or one
/// text: what a reclaim is held to.
pub fn list_in(body: Vec<(String, fennec_core::prelude::Value)>) -> Result<Vec<u64>, String> {
    match body.into_iter().find(|(k, _)| k == "instances") {
        Some((_, v)) => ids_of(v),
        None => Err("name the file's instances: {\"instances\": [\"<16 hex>\"]}".into()),
    }
}

/// The identities an `"instances"` value names, a list of texts or one:
/// what a reclaim, or a follow over a file found, is held to. None named
/// is refused, never read as any.
pub fn ids_of(v: fennec_core::prelude::Value) -> Result<Vec<u64>, String> {
    use fennec_core::prelude::Value;
    let items = match v {
        Value::List(items) => items,
        other => vec![other],
    };
    let ids = items.into_iter().map(|item| match item {
        Value::Text(t) => parse(&t).ok_or("an instance is 16 hex digits"),
        _ => Err("an instance is 16 hex digits"),
    });
    let ids = ids.collect::<Result<Vec<u64>, _>>()?;
    match ids.is_empty() {
        true => Err("name the file's instances: {\"instances\": [\"<16 hex>\"]}".into()),
        false => Ok(ids),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    std::thread_local! {
        /// This test thread's files bound as on a file system keeping no
        /// birth time.
        pub(super) static NO_BIRTH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// The sidecar written with no swap noted, the file it then names.
    fn stamp(dir: &Path, name: &str, file: &Path, id: u64) -> io::Result<Binding> {
        super::stamp(dir, name, file, id, None)?;
        binding(file)
    }

    fn write(dir: &Path, name: &str, id: u64, file: Binding, following: bool) -> io::Result<()> {
        let next = None;
        super::write(
            dir,
            name,
            Sidecar {
                id,
                file,
                next,
                following,
            },
        )
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fennec-instance-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A link put at a tenant's `.instance` is never written through: the
    /// write is refused, and the file the link names keeps its bytes and
    /// its mode. Up to this fix the sidecar was opened through it,
    /// truncated and given the identity's line (fennec-core's
    /// `a_link_at_a_side_files_name_is_never_followed` holds the
    /// database's side files alike).
    #[cfg(unix)]
    #[test]
    fn a_link_at_the_sidecars_name_is_never_followed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch("link");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        let target = dir.join("elsewhere");
        std::fs::write(&target, b"another file").unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&target, path(&dir, "acme")).unwrap();
        assert!(
            stamp(&dir, "acme", &file, 5).is_err(),
            "a sidecar written through a link"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"another file");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "the linked file's mode");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_identity_names_its_file_and_no_other_put_there() {
        let dir = scratch("names");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        stamp(&dir, "acme", &file, 0xabc).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(0xabc));
        // Written in place: the same file.
        std::fs::write(&file, b"one two").unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(0xabc));
        // Another file renamed into the place, as a restore or a binary
        // from before making it again does: no identity.
        let other = dir.join("other");
        std::fs::write(&other, b"one").unwrap();
        std::fs::rename(&other, &file).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        // Opened so: held as the file it is, which the sidecar does not
        // name; the close forgets it, and nothing binds it to this file.
        let opened = binding(&file).ok();
        assert_eq!(held(&dir, "acme", opened), None);
        closing(&dir, "acme", opened, &file);
        assert!(!path(&dir, "acme").exists());
        assert_eq!(carried(&dir, "acme", &file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_close_binds_the_identity_to_its_own_rewrite() {
        let dir = scratch("rebind");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        let stamped = stamp(&dir, "acme", &file, 7).unwrap();
        let opened = binding(&file).ok();
        assert_eq!(opened, Some(stamped));
        // A compact's rename while the file is held.
        let side = dir.join("acme.fennec.compacting");
        std::fs::write(&side, b"one").unwrap();
        std::fs::rename(&side, &file).unwrap();
        assert_eq!(held(&dir, "acme", opened), Some(7));
        assert_eq!(carried(&dir, "acme", &file), None);
        closing(&dir, "acme", opened, &file);
        assert_eq!(carried(&dir, "acme", &file), Some(7));
        // Put away: none, and nothing written back.
        put_away(&dir, "acme").unwrap();
        put_away(&dir, "acme").unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file killed at any point of a swap keeps its identity: before the
    /// rename and after it the file at the place is one of the two its
    /// sidecar names, however many swaps came before, and the next open and
    /// close leave it named alone. Bound at the close alone, one kill after
    /// a copy's first image lost it.
    #[test]
    fn a_file_keeps_its_identity_whenever_a_swap_is_killed() {
        let dir = scratch("swap");
        let (file, side) = (dir.join("acme.fennec"), dir.join("acme.fennec.taking"));
        std::fs::write(dir.join("acme.follows"), b"http://n1").unwrap();
        std::fs::write(&file, b"empty").unwrap();
        let mut open = Bound::taken(binding(&file).ok(), 1);
        super::stamp(&dir, "acme", &file, 7, Some(&mut open)).unwrap();
        for _ in 0..4 {
            let before = binding(&file).unwrap();
            std::fs::write(&side, b"an image").unwrap();
            swapping(&mut open, &file, &side);
            assert_eq!(carried(&dir, "acme", &file), Some(7), "killed before it");
            // As a binary from before reads it: the first line, whole.
            let text = std::fs::read_to_string(path(&dir, "acme")).unwrap();
            let (d, i, b) = before;
            let first = format!("1 {} {d} {i} {b} f", super::text(7));
            assert_eq!(text.lines().next(), Some(first.as_str()));
            std::fs::rename(&side, &file).unwrap();
            assert!(!same(before, binding(&file).unwrap()));
            assert_eq!(carried(&dir, "acme", &file), Some(7), "killed after it");
            assert_eq!(held(&dir, "acme", open.file), Some(7), "and held on");
        }
        // Killed, and opened again: the file's, and bound to it alone.
        let open = Bound::taken(binding(&file).ok(), 1);
        assert_eq!(held(&dir, "acme", open.file), Some(7));
        closing(&dir, "acme", open.file, &file);
        let kept = read(&dir, "acme").unwrap();
        assert_eq!((Some(kept.file), kept.next), (open.file, None));
        assert_eq!(carried(&dir, "acme", &file), Some(7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A swap names no file but the one it was told of and the one this
    /// process held: not one put at the place by hand, before the swap or
    /// after a kill, and an identity put away is written back by no swap
    /// after, whose image the next stamp names.
    #[test]
    fn a_swap_names_no_other_file_and_brings_no_identity_back() {
        let dir = scratch("swap-other");
        let (file, side) = (dir.join("acme.fennec"), dir.join("acme.fennec.beside"));
        let by_hand = || {
            let other = dir.join("other");
            std::fs::write(&other, b"another's").unwrap();
            std::fs::rename(&other, &file).unwrap();
        };
        std::fs::write(&file, b"one").unwrap();
        // Its inode kept, or a file system keeping no birth time may give it
        // to the hand's: the edge the operator removes the sidecar for.
        std::fs::hard_link(&file, dir.join("kept")).unwrap();
        let mut open = Bound::taken(None, 1);
        super::stamp(&dir, "acme", &file, 7, Some(&mut open)).unwrap();
        by_hand();
        std::fs::write(&side, b"compacted").unwrap();
        swapping(&mut open, &file, &side);
        assert_eq!(carried(&dir, "acme", &file), None, "the hand's file");
        std::fs::rename(&side, &file).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(7), "the node's own");
        by_hand();
        assert_eq!(carried(&dir, "acme", &file), None, "put there after a kill");
        // Put away, a follow's: a swap meanwhile brings nothing back, and
        // the stamp after it names the image it puts there.
        put_away(&dir, "acme").unwrap();
        let mut open = Bound::taken(binding(&file).ok(), 1);
        std::fs::write(&side, b"its primary's image").unwrap();
        swapping(&mut open, &file, &side);
        assert!(!path(&dir, "acme").exists());
        super::stamp(&dir, "acme", &file, 9, Some(&mut open)).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(9));
        std::fs::rename(&side, &file).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An identity holds in the role it was given: one given as the file
    /// was told to follow goes as its `.follows` does -- a promotion -- and
    /// one given before goes as `.follows` comes.
    #[test]
    fn an_identity_holds_while_the_file_keeps_its_role() {
        let dir = scratch("role");
        let file = dir.join("acme.fennec");
        let follows = dir.join("acme.follows");
        std::fs::write(&file, b"one").unwrap();
        let made = stamp(&dir, "acme", &file, 3).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(3));
        std::fs::write(&follows, b"http://n1").unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        assert_eq!(held(&dir, "acme", Some(made)), None);
        stamp(&dir, "acme", &file, 4).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(4));
        assert_eq!(held(&dir, "acme", Some(made)), Some(4));
        // Marked heard: the same role.
        std::fs::write(&follows, b"http://n1\nheard").unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(4));
        // Promoted while open: none, and the close keeps it none.
        std::fs::remove_file(&follows).unwrap();
        assert_eq!(held(&dir, "acme", Some(made)), None);
        closing(&dir, "acme", Some(made), &file);
        assert_eq!(carried(&dir, "acme", &file), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_layout_or_a_line_it_does_not_read_is_no_identity() {
        let dir = scratch("layout");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        stamp(&dir, "acme", &file, 9).unwrap();
        let line = std::fs::read_to_string(path(&dir, "acme")).unwrap();
        std::fs::write(path(&dir, "acme"), line.replacen("1 ", "2 ", 1)).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        std::fs::write(path(&dir, "acme"), line.replacen(" n", " x", 1)).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        std::fs::write(path(&dir, "acme"), line.replacen(" n", "", 1)).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        std::fs::write(path(&dir, "acme"), &line).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(9));
        std::fs::write(path(&dir, "acme"), "1 0000").unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        closing(&dir, "acme", binding(&file).ok(), &file);
        assert!(!path(&dir, "acme").exists());
        assert_eq!(parse("0000000000000000"), None);
        assert_eq!(parse("00000000000000ab"), Some(0xab));
        assert_eq!(parse("ab"), None);
        let list_in = |body: &str| list_in(fennec_core::json::parse_object(body).unwrap());
        assert_eq!(
            list_in(r#"{"instances":["00000000000000ab","00000000000000cd"]}"#),
            Ok(vec![0xab, 0xcd])
        );
        assert!(list_in("{}").is_err());
        assert!(list_in(r#"{"instances":[1]}"#).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// No birth time, the inode: a file system that keeps none -- the
    /// drill's containers -- binds a file by it (the device written, and
    /// on Windows compared as the volume's serial), another file
    /// renamed into the place is another, and an identity put away as its
    /// file goes never comes back on a later one given the inode.
    #[test]
    fn a_file_system_keeping_no_birth_time_binds_the_inode() {
        use std::time::{Duration, UNIX_EPOCH};
        let unsupported = || Err(io::Error::from(io::ErrorKind::Unsupported));
        assert_eq!(birth(unsupported()), 0);
        assert_eq!(birth(Ok(UNIX_EPOCH)), 0);
        assert_eq!(birth(Ok(UNIX_EPOCH - Duration::from_secs(1))), 0);
        // Hundreds: Windows' clock counts 100 ns, and 7 ns there is none.
        assert_eq!(birth(Ok(UNIX_EPOCH + Duration::from_nanos(700))), 700);
        NO_BIRTH.with(|c| c.set(true));
        let dir = scratch("unborn");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        let made = stamp(&dir, "acme", &file, 5).unwrap();
        assert_eq!(made.2, 0);
        assert_eq!(carried(&dir, "acme", &file), Some(5));
        assert_eq!(held(&dir, "acme", Some(made)), Some(5));
        std::fs::write(&file, b"one two").unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(5));
        // Another file renamed into the place: another inode, none.
        let other = dir.join("other");
        std::fs::write(&other, b"one").unwrap();
        std::fs::rename(&other, &file).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        // A sidecar naming the inode the file there now has: what a later
        // file given a freed inode would meet, kept. Put away as a delete,
        // an install or a restore puts it away before the file goes, it
        // is never there to meet, and no close writes it back.
        let now = binding(&file).unwrap();
        write(&dir, "acme", 5, now, false).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(5));
        put_away_beside(&file).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        closing(&dir, "acme", Some(now), &file);
        assert!(!path(&dir, "acme").exists());
        // Through a link: beside the link, and beside the file it leads to.
        // On Windows a file's link needs `SeCreateSymbolicLinkPrivilege`,
        // which CI's account holds and a developer's may not: passed over
        // there (docs/design/windows.md, 7c).
        let linked = dir.join("linked.fennec");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(&file, &linked);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(&file, &linked);
        if let Err(e) = &made {
            // ERROR_PRIVILEGE_NOT_HELD
            assert!(cfg!(windows) && e.raw_os_error() == Some(1314), "{e}");
            println!("no symbolic link made here, the privilege not held: {e}");
        }
        if made.is_ok() {
            write(&dir, "acme", 6, now, false).unwrap();
            write(&dir, "linked", 6, now, false).unwrap();
            put_away_beside(&linked).unwrap();
            assert!(!path(&dir, "acme").exists() && !path(&dir, "linked").exists());
        }
        // Neither an inode nor a birth time names no file.
        write(&dir, "acme", 5, (now.0, 0, 0), false).unwrap();
        assert_eq!(held(&dir, "acme", Some((now.0, 0, 0))), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sidecar naming no birth time -- written by 0.2.0's Linux binary,
    /// musl, whose std reads none -- names its file to a node that reads
    /// one, by its inode, and one naming a birth time to a node
    /// that reads none: compared as written, 0 against a birth time was
    /// another file, and `compat.yml`'s f2 lost a tenant's hook secrets so.
    /// Where both name a birth time it is held as before, and a close
    /// leaves the sidecar as it was written, which 0.2.0 reads.
    #[test]
    fn a_binding_naming_no_birth_time_names_its_file_to_a_node_reading_one() {
        let (d, i) = (7, 11);
        assert!(same((d, i, 0), (d, i, 123)) && same((d, i, 123), (d, i, 0)));
        assert!(same((d, i, 0), (d, i, 0)) && same((d, i, 123), (d, i, 123)));
        assert!(!same((d, i, 123), (d, i, 124)), "a birth time each, two");
        assert!(!same((d, i, 0), (d, i + 1, 123)));
        assert!(!same((d, 0, 0), (d, 0, 123)) && !same((d, 0, 0), (d, 0, 0)));
        assert!(
            same((d, 0, 123), (d, 0, 123)),
            "a birth time alone, as before"
        );

        let dir = scratch("musl");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        let now = binding(&file).unwrap();
        if now.2 == 0 {
            println!("this file system keeps no birth time: both sides name none here");
        }
        // As 0.2.0's musl node wrote it: the file's device and inode, no
        // birth time.
        let line = format!("1 {} {} {} 0 n\n", text(5), now.0, now.1);
        std::fs::write(path(&dir, "acme"), &line).unwrap();
        assert_eq!(carried(&dir, "acme", &file), Some(5));
        assert_eq!(held(&dir, "acme", Some(now)), Some(5));
        closing(&dir, "acme", Some(now), &file);
        assert_eq!(std::fs::read_to_string(path(&dir, "acme")).unwrap(), line);
        // Its inode another file's: none, a birth time or not.
        let other = dir.join("other");
        std::fs::write(&other, b"one").unwrap();
        std::fs::rename(&other, &file).unwrap();
        assert_eq!(carried(&dir, "acme", &file), None);
        // Written by a node reading birth times, read by one reading none.
        let made = stamp(&dir, "acme", &file, 6).unwrap();
        NO_BIRTH.with(|c| c.set(true));
        assert_eq!(carried(&dir, "acme", &file), Some(6));
        assert_eq!(held(&dir, "acme", Some((made.0, made.1, 0))), Some(6));
        NO_BIRTH.with(|c| c.set(false));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A Unix device number is the boot's, not the file's -- a volume
    /// attached again, a disk probed in another order, btrfs, ZFS, NFS,
    /// overlayfs -- so a sidecar naming another device than the one its
    /// file is read on now names the file by its inode and birth time, and
    /// a close leaves it as written. Another inode is another file under
    /// either device, and so is another birth time where both name one: an
    /// inode given again (ext4) is told as it was, by its birth time, or by
    /// the sidecar put away before its file went. On Windows the device is
    /// the volume's serial, written as it was formatted, which no boot
    /// numbers anew: still compared.
    #[test]
    fn a_sidecar_names_its_file_under_another_device_number() {
        let (d, i) = (7, 11);
        assert_eq!(same((d, i, 123), (d + 1, i, 123)), cfg!(unix));
        assert_eq!(same((d, i, 0), (d + 1, i, 123)), cfg!(unix));
        assert!(!same((d, i, 0), (d + 1, i + 1, 0)), "another inode");
        assert!(!same((d, i, 123), (d + 1, i, 124)), "another birth time");
        assert!(!same((d, 0, 0), (d + 1, 0, 123)), "no inode, a birth time");

        let dir = scratch("device");
        let file = dir.join("acme.fennec");
        std::fs::write(&file, b"one").unwrap();
        let now = binding(&file).unwrap();
        let renumbered = (now.0 + 1, now.1, now.2);
        write(&dir, "acme", 5, renumbered, false).unwrap();
        #[cfg(unix)]
        {
            assert_eq!(carried(&dir, "acme", &file), Some(5));
            assert_eq!(held(&dir, "acme", Some(now)), Some(5));
            closing(&dir, "acme", Some(now), &file);
            let kept = read(&dir, "acme").unwrap();
            assert_eq!((kept.id, kept.file), (5, renumbered), "left as written");
        }
        #[cfg(windows)]
        assert_eq!(carried(&dir, "acme", &file), None);
        for dev in [now.0, now.0 + 1] {
            // Another inode, no birth time named: the inode alone tells.
            write(&dir, "acme", 6, (dev, now.1 + 1, 0), false).unwrap();
            assert_eq!(carried(&dir, "acme", &file), None);
            assert_eq!(held(&dir, "acme", Some(now)), None);
            // The inode given again, both naming a birth time.
            if now.2 != 0 {
                write(&dir, "acme", 6, (dev, now.1, now.2 + 1), false).unwrap();
                assert_eq!(carried(&dir, "acme", &file), None);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
