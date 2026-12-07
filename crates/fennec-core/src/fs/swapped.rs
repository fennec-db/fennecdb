//! An open that writes a database's file and finds no file at its name,
//! a swap's image beside it: the swap a cut left half done, finished where
//! the image reads whole, refused otherwise (docs/design/durability.md,
//! *A swap half done*).

use super::{Swept, LEFT_BESIDE};
use crate::error::{Error, Result};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// What a swap renames into a database's place, of [`LEFT_BESIDE`]: a
/// follower's image (`Sink::image_side`), a rewrite's (`rewrite_with`), a
/// compact's or an index's (`Sink::side`) and a `.save`'s (fennec-cli) or
/// a restore's (fennec-http's `Archive::restore`, `unseal`).
/// The scratch `.sorting` a compact sorts through is no image, and no swap
/// renames it in.
const SWAPPED_IN: [&str; 4] = ["taking", "compacting", "beside", "saving"];

/// The file a restore writes before it is done (fennec-http's
/// `Archive::restore`, `unseal`), renamed to `.saving` once it is: never
/// taken in, as it reads whole long before it is done -- an archive's
/// image, its head's length in it, then a record a write -- and looked at
/// only where the name is gone, so the open of a file that is there pays
/// nothing for it.
const RESTORING: &str = "restoring";

/// What the open that writes `path` does where no file has that name (its
/// open found none, under `<path>.lock`) and a writer's side file stands
/// beside it ([`LEFT_BESIDE`] -- a directory, a link and a file with a lock
/// file of its own beside it aside, as [`super::remove_left`] leaves them
/// be): `None` where none does, and the open makes a new database.
///
/// The one swap's image that reads whole ([`SWAPPED_IN`],
/// [`crate::engine::not_whole`] by every record's sum) -- alone, or beside
/// side files that do not -- is renamed into the file's place and the
/// rename made durable as a swap makes its own -- the directory synced, on
/// Windows the file flushed first (`windows::swap`) -- and said
/// ([`Swept::taken`]); what else is beside it is the open's ordinary sweep
/// after, each removal said. NTFS logs a rename over a file other handles
/// hold open in two steps, and a power cut between them on a disk that kept
/// the order of its writes left the database's name gone and a compact's
/// whole image beside it, every acknowledged write in it, which the open
/// made an empty database beside and then removed (the Windows power-cut
/// rig, run 47729852024; docs/design/windows.md, *torn-ntfs-log*). A swap
/// renames only an image it synced whole, so the image is the database as
/// the swap made it; and a part beside it is what another writer had not
/// finished as the cut came -- a compact beside the database writing its
/// `.beside`, a follower its `.taking`, with no lock held, while a swap
/// under the lock renamed its own image in -- never renamed, as no swap
/// renames a file it did not sync whole. Refused up to #778's edges, that
/// state kept a server from starting. A sync log or times beside the name
/// are left to the open after,
/// which applies a log and reads times only beside the file they name by
/// its inode (`synclog`, `times`): the retired file's never, the image's
/// own where a hand moved the file aside.
///
/// Anything else is refused, naming the file and each side file and
/// whether it reads whole -- and why not -- so a person told to rename one
/// knows which, nothing made and nothing removed: no image that reads
/// whole -- which no half swap leaves, so a crash cut it and the file went
/// by hand -- two that do, or a `.sorting` with no image. Made at once, an
/// empty database stood beside them, and its sweep removed them. A
/// restore's `.restoring` ([`RESTORING`]) is never taken in: with no image
/// beside it, a restore was cut before it was done, refused, where an
/// empty database was made beside it; beside the one image that reads
/// whole, it stays, as no sweep knows it, for the restore's next run.
pub fn finish_swap(path: &Path) -> Result<Option<Swept>> {
    let left = left_beside(path);
    if left.is_empty() {
        return Ok(None);
    }
    // Each image read whole or not, through a handle that follows no link;
    // the one that reads whole is renamed in only while the name is still
    // that file's (`still_named`), as a swap renames the image its writer's
    // handle wrote. A part's handle is let go of at once: the sweep after
    // removes it.
    let mut whole: Option<(File, usize)> = None;
    let mut wholes = 0;
    let mut said = Vec::with_capacity(left.len());
    for (i, (side, at, bytes)) in left.iter().enumerate() {
        let what = match SWAPPED_IN.contains(side) {
            false if *side == RESTORING => {
                "a restore's file, cut before it was done: never renamed in".to_string()
            }
            false => "a compact's scratch, no image".to_string(),
            true => {
                let image =
                    super::private_beside(std::fs::OpenOptions::new().read(true)).open(at)?;
                match not_whole(&image)? {
                    None => {
                        wholes += 1;
                        whole.get_or_insert((image, i));
                        "reads whole".to_string()
                    }
                    Some(why) => format!("does not read whole -- {why}"),
                }
            }
        };
        said.push(format!("{} ({bytes} bytes): {what}", at.display()));
    }
    let file = path.display();
    let rename = format!("rename the image that is the database to {file} to open it");
    let (why, what) = match (wholes, whole) {
        (1, Some((image, i))) => return taken_in(image, &left[i].1, path).map(Some),
        (0, _) if left.iter().any(|(side, ..)| *side == RESTORING) && no_image(&left) => (
            "A restore renames its file in only once it is done, as `.saving`",
            "run the restore again".to_string(),
        ),
        (0, _) if no_image(&left) => ("No swap renames a `.sorting` in", rename),
        (0, _) => (
            "None reads whole, and a swap renames only an image it synced whole",
            rename,
        ),
        _ => (
            "More than one reads whole, and a swap renames one image in, never two",
            rename,
        ),
    };
    Err(Error::Corrupt(format!(
        "{file} is not there, and beside it {sides}. {why}, so this open made no file there \
         and removed nothing: {what}, or remove what is beside it to begin a new one",
        sides = said.join("; "),
    )))
}

/// What is beside `path` under the names the open of a name gone looks at
/// -- [`LEFT_BESIDE`]'s and a restore's [`RESTORING`] -- each a regular
/// file no lock beside it holds: its side name, where it is and its bytes.
fn left_beside(path: &Path) -> Vec<(&'static str, PathBuf, u64)> {
    let mut left = Vec::new();
    // One buffer for every name, as `sweep_beside` makes them: where
    // nothing is beside a new database, its one call to the allocator.
    let longest = LEFT_BESIDE.iter().map(|s| s.len()).max().unwrap_or(0);
    let longest = longest.max(RESTORING.len());
    let mut name = std::ffi::OsString::with_capacity(path.as_os_str().len() + 1 + longest);
    for side in LEFT_BESIDE.into_iter().chain([RESTORING]) {
        name.clear();
        name.push(path);
        name.push(".");
        name.push(side);
        let at = Path::new(&name);
        let Ok(meta) = std::fs::symlink_metadata(at) else {
            continue;
        };
        if meta.is_file() && std::fs::symlink_metadata(super::beside(at, "lock")).is_err() {
            left.push((side, at.to_path_buf(), meta.len()));
        }
    }
    left
}

/// A restore's file ([`RESTORING`]) where it is all that is beside `path`,
/// which no file has, and its bytes: what a restore run again writes anew
/// unasked, as [`finish_swap`]'s refusal of it tells its reader to ("run
/// the restore again"). It is that restore's own scratch, never a database
/// and never taken in, so nothing of it waits for a person; refused as the
/// open refuses it, a restore killed and run again exited 2 until given
/// `--force` -- the flag that writes over a database -- where the restore
/// before #782 wrote over its `<stem>.restoring` unasked. `None` beside an
/// image or a compact's scratch, which a refusal keeps for a person.
pub fn restore_left_alone(path: &Path) -> Option<(PathBuf, u64)> {
    let mut left = left_beside(path);
    match left.as_slice() {
        [(side, ..)] if *side == RESTORING => left.pop().map(|(_, at, bytes)| (at, bytes)),
        _ => None,
    }
}

/// Whether anything [`finish_swap`] would meet is beside `path`, asked
/// with no lock held: where nothing is, it answers `None`, and a caller
/// that would take `<path>.lock` only to look (fennec-http's promotion of
/// a name it has no file of) answers without it, leaving no lock file
/// beside a name it never held -- a lock file is never removed. Where
/// something is, the caller looks again under the lock.
pub fn anything_beside(path: &Path) -> bool {
    !left_beside(path).is_empty()
}

/// Whether nothing among `left` is a swap's image ([`SWAPPED_IN`]).
fn no_image(left: &[(&str, PathBuf, u64)]) -> bool {
    left.iter().all(|(side, ..)| !SWAPPED_IN.contains(side))
}

/// Why the file `image` is open on is no image whole, read a window at a
/// time ([`crate::engine::not_whole`]); `None` where it is.
fn not_whole(image: &File) -> Result<Option<String>> {
    let meta = image.metadata()?;
    if !meta.is_file() {
        return Ok(Some("it is no file".into()));
    }
    let Ok(len) = usize::try_from(meta.len()) else {
        return Ok(Some("it is larger than this build reads".into()));
    };
    let mut read = |buf: &mut [u8], at: u64| {
        let mut f = image;
        f.seek(SeekFrom::Start(at))?;
        f.read(buf)
    };
    crate::engine::not_whole(&mut read, len)
}

/// `image`, the side file at `at`, renamed into the place of `path`, which
/// no file has, and the rename made durable as a swap's is.
fn taken_in(image: File, at: &Path, path: &Path) -> Result<Swept> {
    let bytes = image.metadata()?.len();
    #[cfg(test)]
    if let Some(meanwhile) = MEANWHILE.with(|m| m.borrow_mut().take()) {
        meanwhile(at);
    }
    #[cfg(any(unix, windows))]
    super::still_named(&image, at)?;
    // Windows' swap opens the file again itself, once this handle is
    // closed, as `swap_in` hands it the name alone.
    #[cfg(windows)]
    {
        drop(image);
        drop(super::windows::swap(at, path)?);
    }
    // The image's mode is the file's it replaced: a swap gives it that
    // before its rename begins (`mode_like`, `create_like`), and no file
    // is left to take one from.
    #[cfg(not(windows))]
    {
        std::fs::rename(at, path)?;
        drop(image);
        super::sync_dir(path)?;
    }
    Ok(Swept {
        path: at.to_path_buf(),
        bytes,
        kept: false,
        taken: true,
    })
}

/// What another process does to the image's name between its read and its
/// rename, as a test asks.
#[cfg(test)]
type Meanwhile = Box<dyn FnOnce(&Path)>;

#[cfg(test)]
thread_local! {
    static MEANWHILE: std::cell::RefCell<Option<Meanwhile>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Database, MAGIC};
    use crate::fs::{beside, open, open_in_memory, open_read_only, open_serving};
    use crate::query::{Expr, Statement};
    use crate::schema::{Field, Schema};
    use crate::value::{DataType, Value};

    /// A directory of the test's own, empty.
    fn dir(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("fennecdb-swapped-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(db: &mut Database, a: &str) {
        db.execute(&Statement::Put {
            collection: "t".into(),
            docs: vec![vec![("a".into(), Expr::Lit(Value::Text(a.into())))]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        })
        .unwrap();
    }

    /// Every row's text, in id order.
    fn rows(db: &Database) -> Vec<String> {
        let c = db.collection("t").unwrap();
        let mut ids: Vec<_> = c.store.iter_ids().collect();
        ids.sort_unstable();
        ids.into_iter()
            .map(|id| {
                let doc = c.store.read(&c.schema, id).unwrap().unwrap();
                match doc.fields.iter().find(|(f, _)| f == "a") {
                    Some((_, Value::Text(a))) => a.clone(),
                    other => format!("{other:?}"),
                }
            })
            .collect()
    }

    /// A database at `path` holding `before` in its image -- a checkpoint
    /// rewrote it -- and `after` appended past the image, closed.
    fn written(path: &Path, before: &[&str], after: &[&str]) {
        let mut db = open(path).unwrap();
        let schema = Schema::new("t", vec![Field::new("a", DataType::Text)]).unwrap();
        db.execute(&Statement::CreateCollection {
            schema,
            if_not_exists: false,
        })
        .unwrap();
        for a in before {
            put(&mut db, a);
        }
        db.checkpoint().unwrap();
        for a in after {
            put(&mut db, a);
        }
        db.sync().unwrap();
    }

    type Open = fn(&Path) -> Result<Database>;
    const OPENS: [(&str, Open); 3] = [
        ("mapped", |p| open(p)),
        ("in memory", |p| open_in_memory(p)),
        ("a server's", |p| open_serving(p, true, Box::new(Ok))),
    ];

    /// NTFS logs a rename over a file other handles hold open in two steps:
    /// a power cut between them, on a disk that kept the order of its
    /// writes, left the database's name gone and the compact's whole image
    /// beside it, and the open made an empty database there, then removed
    /// the image -- every acknowledged write gone (the Windows power-cut
    /// rig, run 47729852024). Built here by hand for each side file a swap
    /// renames in, on every platform: the open that writes the file renames
    /// the image in and says so, every write there, and the open after is
    /// a plain one. A tool that only looks finds no file and leaves the
    /// image. Without `finish_swap`, each open made an empty database and
    /// removed the image. A file of its own each time: on Windows a name
    /// removed may stay taken while a scanner holds it.
    #[test]
    fn an_open_finishes_a_swap_a_cut_left_half_done() {
        let d = dir("finished");
        let all = ["one", "two", "three", "four"];
        for side in SWAPPED_IN {
            for (how, open) in OPENS {
                let path = d.join(format!("{side}-{}.fennec", how.replace(' ', "-")));
                written(&path, &all[..2], &all[2..]);
                let image = std::fs::read(&path).unwrap();
                let at = beside(&path, side);
                std::fs::rename(&path, &at).unwrap();
                assert!(open_read_only(&path).is_err(), "{side}, {how}: a look");
                assert_eq!(std::fs::read(&at).unwrap(), image, "{side}, {how}: a look");
                let db = open(&path).unwrap();
                assert_eq!(rows(&db), all, "{side}, {how}: the writes");
                let taken = Swept {
                    path: at.clone(),
                    bytes: image.len() as u64,
                    kept: false,
                    taken: true,
                };
                assert_eq!(db.swept_on_open(), [taken], "{side}, {how}: what it said");
                assert!(!at.exists(), "{side}, {how}: the image left beside");
                drop(db);
                let again = open(&path).unwrap();
                assert!(
                    again.swept_on_open().is_empty(),
                    "{side}, {how}: the open after"
                );
                assert_eq!(rows(&again), all, "{side}, {how}: the open after");
            }
        }
        let _ = std::fs::remove_dir_all(d);
    }

    /// The very file a compact beside the database renamed over it -- its
    /// image, and the writes made while it ran, after its image was
    /// written, which it copied in before its rename -- left at its side
    /// name with the database's name gone, as the cut at the rig left it,
    /// with what else stood there: the lock file, which stays, and a
    /// compact's scratch `.sorting`, removed after the image is taken in
    /// as beside any file. Every write is there.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn the_writes_a_compact_copied_in_are_there_once_its_image_is_taken_in() {
        let d = dir("compacted");
        let path = d.join("db.fennec");
        written(&path, &["kept", "deleted"], &[]);
        let db = std::sync::RwLock::new(open(&path).unwrap());
        {
            let mut db = db.write().unwrap();
            db.execute(&Statement::Delete {
                collection: "t".into(),
                filter: Some(Expr::Cmp(
                    crate::query::CmpOp::Eq,
                    Box::new(Expr::Field("a".into())),
                    Box::new(Expr::Lit(Value::Text("deleted".into()))),
                )),
                require: None,
                pick: None,
            })
            .unwrap();
        }
        let mut during = 0;
        let mut meanwhile = Vec::new();
        Database::maintain_with(&db, &Statement::Compact(None), &mut || {
            during += 1;
            let a = format!("meanwhile {during}");
            put(&mut db.write().unwrap(), &a);
            meanwhile.push(a);
        })
        .unwrap()
        .unwrap();
        assert!(!meanwhile.is_empty(), "no write while the compact ran");
        drop(db);
        let at = beside(&path, "beside");
        std::fs::rename(&path, &at).unwrap();
        let bytes = std::fs::metadata(&at).unwrap().len();
        let (sorting, lock) = (beside(&path, "sorting"), beside(&path, "lock"));
        std::fs::write(&sorting, b"records a compact sorted").unwrap();
        std::fs::write(&lock, b"").unwrap();
        let db = open(&path).unwrap();
        let mut want = vec!["kept".to_string()];
        want.extend(meanwhile);
        assert_eq!(rows(&db), want, "the writes");
        let said = [
            Swept {
                path: at,
                bytes,
                kept: false,
                taken: true,
            },
            Swept {
                path: sorting.clone(),
                bytes: 24,
                kept: false,
                taken: false,
            },
        ];
        assert_eq!(db.swept_on_open(), said, "what it said");
        assert!(!sorting.exists(), "the scratch file left");
        assert!(lock.exists(), "the lock file removed");
        drop(db);
        let _ = std::fs::remove_dir_all(d);
    }

    /// What another writer leaves beside a swap's image where a power cut
    /// halves the swap's rename: a compact beside the database writing its
    /// `.beside` -- its head not yet patched, as a writer puts the length
    /// last -- or a follower streaming its primary's image into `.taking`,
    /// cut short; each with no lock held, while a swap under the lock
    /// renamed its own image in. The pairs a swap and another writer can
    /// leave, each with a compact's `.sorting` and without: the image that
    /// reads whole is the swap's, taken in, every write there; the parts and
    /// the scratch file removed after it and said, the open after a plain
    /// one. Refused before, the server did not start.
    #[test]
    fn the_one_image_that_reads_whole_among_parts_is_taken_in() {
        let d = dir("among-parts");
        let all = ["one", "two", "three"];
        let pairs = [
            ("compacting", "beside"),
            ("compacting", "taking"),
            ("beside", "taking"),
            ("taking", "beside"),
        ];
        for (swapped, part) in pairs {
            for sorting in [false, true] {
                for (how, open) in OPENS {
                    let name = format!("{swapped}-{part}-{sorting}-{}", how.replace(' ', "-"));
                    let path = d.join(format!("{name}.fennec"));
                    written(&path, &all[..2], &all[2..]);
                    let image = std::fs::read(&path).unwrap();
                    let cut = match part {
                        // A compact's image as it is written: its head says
                        // no length yet.
                        "beside" => {
                            let mut i = image[..image.len() * 2 / 3].to_vec();
                            i[MAGIC.len() + 9..MAGIC.len() + 17].fill(0);
                            i
                        }
                        // A primary's image as it streams in: its head says
                        // the whole body, and part of it is there.
                        _ => image[..image.len() / 2].to_vec(),
                    };
                    let at = beside(&path, swapped);
                    std::fs::rename(&path, &at).unwrap();
                    let mut sides = vec![(beside(&path, part), cut)];
                    if sorting {
                        sides.push((beside(&path, "sorting"), b"sorted records".to_vec()));
                    }
                    for (side, bytes) in &sides {
                        std::fs::write(side, bytes).unwrap();
                    }
                    let db = open(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
                    assert_eq!(rows(&db), all, "{name}: the writes");
                    let mut said = vec![Swept {
                        path: at.clone(),
                        bytes: image.len() as u64,
                        kept: false,
                        taken: true,
                    }];
                    // The sweep after, in its order.
                    for s in LEFT_BESIDE {
                        if let Some((side, bytes)) =
                            sides.iter().find(|(p, _)| *p == beside(&path, s))
                        {
                            said.push(Swept {
                                path: side.clone(),
                                bytes: bytes.len() as u64,
                                kept: false,
                                taken: false,
                            });
                        }
                    }
                    assert_eq!(db.swept_on_open(), said, "{name}: what it said");
                    for (side, _) in &sides {
                        assert!(!side.exists(), "{name}: {} left", side.display());
                    }
                    assert!(!at.exists(), "{name}: the image left beside");
                    drop(db);
                    let again = open(&path).unwrap();
                    assert!(again.swept_on_open().is_empty(), "{name}: the open after");
                    assert_eq!(rows(&again), all, "{name}: the open after");
                }
            }
        }
        let _ = std::fs::remove_dir_all(d);
    }

    /// The state built through the engine, as the review's probe met it: a
    /// compact beside the database has begun its `.beside`, and a checkpoint
    /// -- a swap under the lock, `.compacting` renamed over the file -- runs
    /// while it does (`maintain_with`'s `during`). The cut comes in the
    /// checkpoint's rename: the name gone, the checkpoint's image at
    /// `.compacting`, the compact's `.beside` as it stood. The image is taken
    /// in, every write acknowledged before the cut there, the compact's part
    /// removed and said.
    #[cfg(all(any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_checkpoint_cut_while_a_compact_beside_wrote_is_finished() {
        let d = dir("checkpoint-in-compact");
        let path = d.join("db.fennec");
        written(&path, &["before"], &["after"]);
        let db = std::sync::RwLock::new(open(&path).unwrap());
        let at_cut: std::cell::RefCell<Option<(Vec<u8>, Vec<u8>)>> = Default::default();
        // Met once the compact has begun its file: its first `during` comes
        // before, as its graphs are looked at.
        let compacted = Database::maintain_with(&db, &Statement::Compact(None), &mut || {
            if at_cut.borrow().is_some() || !beside(&path, "beside").exists() {
                return;
            }
            let mut g = db.write().unwrap();
            put(&mut g, "meanwhile");
            g.checkpoint().unwrap();
            let image = std::fs::read(&path).unwrap();
            let part = std::fs::read(beside(&path, "beside")).unwrap();
            *at_cut.borrow_mut() = Some((image, part));
        });
        // What the compact answered after is no matter: the cut came first.
        drop(compacted);
        drop(db);
        let (image, part) = at_cut.take().expect("the checkpoint never ran");
        let mut read = |b: &mut [u8], at: u64| (&image[at as usize..]).read(b);
        let whole = crate::engine::not_whole(&mut read, image.len()).unwrap();
        assert_eq!(whole, None, "the checkpoint's image");
        std::fs::remove_file(&path).unwrap();
        let (taken, cut) = (beside(&path, "compacting"), beside(&path, "beside"));
        std::fs::write(&taken, &image).unwrap();
        std::fs::write(&cut, &part).unwrap();
        let db = open(&path).unwrap();
        assert_eq!(rows(&db), ["before", "after", "meanwhile"], "the writes");
        let said: Vec<_> = db
            .swept_on_open()
            .iter()
            .map(|s| (s.path.clone(), s.taken))
            .collect();
        assert_eq!(
            said,
            [(taken.clone(), true), (cut.clone(), false)],
            "what it said"
        );
        assert!(!taken.exists() && !cut.exists(), "left beside");
        drop(db);
        let _ = std::fs::remove_dir_all(d);
    }

    /// The take-in is made durable as a swap's rename is, and held to the
    /// file it read: once the image is renamed in, its directory is synced
    /// -- on Windows the renamed file flushed, then its directory
    /// (`windows::swap`) -- once, and nothing is synced where nothing is
    /// beside a name. Another file put at the image's name after the image
    /// read whole is not renamed in (`still_named`): the open refuses, that
    /// file where it was, no file made. With no sync, a power cut could
    /// bring the half state back after the open said the swap was finished;
    /// with no look, a file never read went in as the database.
    #[cfg(any(unix, windows))]
    #[test]
    fn the_take_in_is_durable_and_held_to_the_file_it_read() {
        let d = dir("durable");
        let path = d.join("db.fennec");
        written(&path, &["one"], &["two"]);
        std::fs::rename(&path, beside(&path, "compacting")).unwrap();
        let before = crate::fs::synced_here();
        let taken = finish_swap(&path).unwrap();
        assert!(taken.is_some_and(|s| s.taken), "taken in");
        let want = match cfg!(windows) {
            true => (before.0 + 1, before.1 + 1),
            false => (before.0 + 1, before.1),
        };
        assert_eq!(crate::fs::synced_here(), want, "the rename made durable");
        assert_eq!(rows(&open(&path).unwrap()), ["one", "two"]);
        let before = crate::fs::synced_here();
        assert!(finish_swap(&d.join("new.fennec")).unwrap().is_none());
        assert_eq!(crate::fs::synced_here(), before, "nothing beside a name");

        let path = d.join("replaced.fennec");
        written(&path, &["one"], &[]);
        let at = beside(&path, "beside");
        std::fs::rename(&path, &at).unwrap();
        let other = d.join("other");
        std::fs::write(&other, b"never read").unwrap();
        MEANWHILE.with(|m| {
            *m.borrow_mut() = Some(Box::new(move |at: &Path| {
                std::fs::rename(&other, at).unwrap();
            }))
        });
        let e = match open(&path) {
            Ok(_) => panic!("opened"),
            Err(e) => e.to_string(),
        };
        assert!(e.contains("is no longer the file written"), "{e}");
        assert_eq!(std::fs::read(&at).unwrap(), b"never read");
        assert!(!path.exists(), "a file made");
        let _ = std::fs::remove_dir_all(d);
    }

    /// Where the side file beside a name gone cannot be shown whole --
    /// which no half swap leaves, as a swap renames only an image it synced
    /// whole: a crash cut it, and the file went by hand -- the open refuses,
    /// naming the file and every side file, and makes no file and removes
    /// none: a person decides, told of each side file whether it reads
    /// whole and why not. Before, it made an empty database there and
    /// removed them.
    #[test]
    fn a_side_file_not_shown_whole_beside_a_name_gone_is_refused() {
        let d = dir("refused");
        let whole = d.join("whole.fennec");
        written(&whole, &["one", "two"], &["three"]);
        let image = std::fs::read(&whole).unwrap();
        let head = MAGIC.len() + 9;
        let unpatched = {
            let mut i = image.clone();
            i[head..head + 8].fill(0);
            i
        };
        let zeroed = {
            let mut i = image.clone();
            let mid = i.len() / 2;
            i[mid..mid + 64].fill(0);
            i
        };
        let flipped = {
            let mut i = image.clone();
            let last = i.len() - 1;
            i[last] ^= 1;
            i
        };
        // What is beside the name gone: each side file's name and bytes.
        type Left = Vec<(&'static str, Vec<u8>)>;
        let cases: [(&str, Left, &str); 11] = [
            (
                "cut short",
                vec![("beside", image[..image.len() / 2].to_vec())],
                "head says",
            ),
            (
                "its head never patched",
                vec![("compacting", unpatched)],
                "no length",
            ),
            (
                "zeros inside it",
                vec![("taking", zeroed)],
                "the record at byte",
            ),
            ("a byte flipped", vec![("saving", flipped)], "fails its sum"),
            (
                "empty",
                vec![("beside", Vec::new())],
                "does not begin as an image",
            ),
            (
                "no image",
                vec![("saving", b"part of a .save".to_vec())],
                "does not begin",
            ),
            (
                "two images",
                vec![("beside", image.clone()), ("compacting", image.clone())],
                "never two",
            ),
            (
                "two images and a part",
                vec![
                    ("taking", image[..image.len() / 2].to_vec()),
                    ("compacting", image.clone()),
                    ("beside", image.clone()),
                ],
                "never two",
            ),
            (
                "a scratch file alone",
                vec![("sorting", b"sorted records".to_vec())],
                "`.sorting`",
            ),
            // A restore cut as it wrote: an archive's image and the writes
            // copied so far, which reads whole long before it is done.
            (
                "a restore cut as it wrote",
                vec![("restoring", image.clone())],
                "only once it is done, as `.saving`, so this open made no file there and \
                 removed nothing: run the restore again",
            ),
            (
                "a restore's file beside a part",
                vec![
                    ("beside", image[..image.len() / 2].to_vec()),
                    ("restoring", image.clone()),
                ],
                "None reads whole",
            ),
        ];
        for (what, left, why) in cases {
            // A name of its own each: on Windows a name removed may stay
            // taken while a scanner holds it.
            let path = d.join(format!("{}.fennec", what.replace(' ', "-")));
            for (side, bytes) in &left {
                std::fs::write(beside(&path, side), bytes).unwrap();
            }
            for (how, open) in OPENS {
                let e = match open(&path) {
                    Ok(_) => panic!("{what}, {how}: opened"),
                    Err(e) => e.to_string(),
                };
                assert!(
                    e.contains(&path.display().to_string()),
                    "{what}, {how}: {e}"
                );
                assert!(e.contains(why), "{what}, {how}: {e}");
                for (side, bytes) in &left {
                    let at = beside(&path, side);
                    // Each said whole or not, so a person told to rename
                    // one knows which.
                    let verdict = match (*side, bytes == &image) {
                        ("sorting", _) => "a compact's scratch, no image",
                        ("restoring", _) => {
                            "a restore's file, cut before it was done: never renamed in"
                        }
                        (_, true) => "reads whole",
                        _ => "does not read whole -- ",
                    };
                    let it = format!("{} ({} bytes): {verdict}", at.display(), bytes.len());
                    assert!(e.contains(&it), "{what}, {how}: {e}");
                    assert_eq!(
                        &std::fs::read(&at).unwrap(),
                        bytes,
                        "{what}, {how}: .{side}"
                    );
                }
                assert!(!path.exists(), "{what}, {how}: a file made");
            }
        }
        let _ = std::fs::remove_dir_all(d);
    }

    /// A restore's file alone beside a name gone is what a restore run
    /// again writes anew ([`restore_left_alone`]): named with its bytes
    /// there, and not beside anything a refusal keeps for a person -- an
    /// image, whole or a part, or a compact's scratch -- nor where the
    /// name has nothing beside it.
    #[test]
    fn a_restores_file_alone_is_its_next_runs_to_write_anew() {
        let d = dir("restore-alone");
        let path = d.join("a.fennec");
        written(&path, &["one"], &["two"]);
        let image = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(restore_left_alone(&path), None, "nothing beside it");
        let restoring = beside(&path, "restoring");
        std::fs::write(&restoring, &image[..image.len() / 2]).unwrap();
        let alone = Some((restoring.clone(), (image.len() / 2) as u64));
        assert_eq!(restore_left_alone(&path), alone, "alone");
        // The open still refuses it: only its restore writes it anew.
        let why = finish_swap(&path).unwrap_err().to_string();
        assert!(why.contains("run the restore again"), "{why}");
        for (side, bytes) in [
            ("compacting", &image[..]),
            ("beside", &image[..image.len() / 2]),
            ("sorting", &image[..8]),
        ] {
            let at = beside(&path, side);
            std::fs::write(&at, bytes).unwrap();
            assert_eq!(restore_left_alone(&path), None, "beside a .{side}");
            std::fs::remove_file(&at).unwrap();
        }
        assert_eq!(restore_left_alone(&path), alone, "alone again");
        assert!(!path.exists(), "a file made by the asking");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A restore's `.restoring` is never taken in, though it reads whole --
    /// a restore copies an archive's image, its head's length in it, then
    /// a record a write, and a restore cut between two of them left a file
    /// that read whole and held a part of what it restored (the review of
    /// #782, a restore killed at 1.5 MB answering 89 704 rows of 300 000).
    /// Beside the one image that reads whole, that image is the database,
    /// taken in, and the restore's file stays where it is, byte for byte,
    /// for the restore's next run: no sweep knows it, and the open after,
    /// of a file that is there, does not look at it.
    #[test]
    fn a_restores_file_is_never_taken_in() {
        let d = dir("restoring");
        let all = ["one", "two", "three"];
        for (how, open) in OPENS {
            let path = d.join(format!("{}.fennec", how.replace(' ', "-")));
            written(&path, &all[..2], &all[2..]);
            let image = std::fs::read(&path).unwrap();
            let at = beside(&path, "compacting");
            std::fs::rename(&path, &at).unwrap();
            let restoring = beside(&path, "restoring");
            std::fs::write(&restoring, &image).unwrap();
            let db = open(&path).unwrap_or_else(|e| panic!("{how}: {e}"));
            assert_eq!(rows(&db), all, "{how}: the writes");
            let said = vec![Swept {
                path: at.clone(),
                bytes: image.len() as u64,
                kept: false,
                taken: true,
            }];
            assert_eq!(db.swept_on_open(), said, "{how}: what it said");
            drop(db);
            assert_eq!(std::fs::read(&restoring).unwrap(), image, "{how}: kept");
            let again = open(&path).unwrap();
            assert!(again.swept_on_open().is_empty(), "{how}: the open after");
            drop(again);
            assert!(restoring.exists(), "{how}: swept by a file there");
        }
        let _ = std::fs::remove_dir_all(d);
    }

    /// What no half swap is changes nothing: a new database with nothing
    /// beside it is made as before; a side file with a lock file of its own
    /// beside it -- a database a user named so -- is no image of this one,
    /// and stays, said kept, the new database made beside it; a file there
    /// has what is beside it removed, an image too, never taken in.
    #[test]
    fn what_no_half_swap_is_opens_as_before() {
        let d = dir("before");
        let path = d.join("new.fennec");
        let db = open(&path).unwrap();
        assert!(db.swept_on_open().is_empty(), "a new database");
        drop(db);
        assert!(
            std::fs::read(&path).unwrap().starts_with(MAGIC),
            "a new database"
        );

        let path = d.join("beside-another.fennec");
        let named = beside(&path, "beside");
        written(&named, &["another database"], &[]);
        std::fs::write(beside(&named, "lock"), b"").unwrap();
        let theirs = std::fs::read(&named).unwrap();
        let db = open(&path).unwrap();
        let kept = Swept {
            path: named.clone(),
            bytes: theirs.len() as u64,
            kept: true,
            taken: false,
        };
        assert_eq!(db.swept_on_open(), [kept], "a database a user named so");
        assert!(db.collection("t").is_err(), "taken in");
        drop(db);
        assert_eq!(
            std::fs::read(&named).unwrap(),
            theirs,
            "a database a user named so"
        );

        let path = d.join("there.fennec");
        written(&path, &["the file's own"], &[]);
        std::fs::rename(&named, beside(&path, "compacting")).unwrap();
        let db = open(&path).unwrap();
        assert_eq!(rows(&db), ["the file's own"], "a file there");
        assert!(!db.swept_on_open()[0].taken, "an image beside a file there");
        assert!(
            !beside(&path, "compacting").exists(),
            "an image beside a file there"
        );
        drop(db);
        let _ = std::fs::remove_dir_all(d);
    }

    /// [`anything_beside`] says whether [`finish_swap`] would meet
    /// anything, with no lock and nothing made: nothing beside a name, or a
    /// database a user named so beside it, is nothing -- `finish_swap`
    /// answers `None` -- and each side name it looks at is something, a
    /// part of no image included. Said nothing beside a side file there,
    /// a promotion answered "no tenant" over a copy its look would have
    /// finished.
    #[test]
    fn anything_beside_is_what_the_look_of_a_name_gone_meets() {
        let d = dir("anything");
        let path = d.join("db.fennec");
        assert!(!anything_beside(&path), "nothing beside");
        let named = beside(&path, "beside");
        std::fs::write(&named, b"another database").unwrap();
        std::fs::write(beside(&named, "lock"), b"").unwrap();
        assert!(!anything_beside(&path), "a database a user named so");
        assert!(finish_swap(&path).unwrap().is_none());
        let path = d.join("parts.fennec");
        for side in LEFT_BESIDE.into_iter().chain([RESTORING]) {
            let at = beside(&path, side);
            std::fs::write(&at, b"no image").unwrap();
            assert!(anything_beside(&path), ".{side}");
            std::fs::remove_file(&at).unwrap();
        }
        assert!(!path.exists() && !beside(&path, "lock").exists(), "made");
        let _ = std::fs::remove_dir_all(d);
    }

    /// A link is never an image a swap renamed: one at a side file's name
    /// beside a name gone is unlinked as before -- the file it names as it
    /// was -- the new database made. Where the database's name is a link
    /// whose file is gone, its image beside that file -- where every
    /// rewrite renames it, through the link -- is taken in there, the link
    /// a link.
    #[cfg(unix)]
    #[test]
    fn links_open_as_before_and_a_linked_files_image_is_taken_in_where_it_was_written() {
        let d = dir("links");
        let path = d.join("db.fennec");
        let other = d.join("other");
        std::fs::write(&other, b"another file").unwrap();
        std::os::unix::fs::symlink(&other, beside(&path, "beside")).unwrap();
        let db = open(&path).unwrap();
        assert_eq!(db.swept_on_open().len(), 1, "the link");
        assert!(!db.swept_on_open()[0].taken, "the link");
        drop(db);
        assert_eq!(std::fs::read(&other).unwrap(), b"another file");
        assert!(std::fs::symlink_metadata(beside(&path, "beside")).is_err());
        std::fs::remove_file(&path).unwrap();

        let real = d.join("real.fennec");
        written(&real, &["through the link"], &[]);
        std::os::unix::fs::symlink(&real, &path).unwrap();
        std::fs::rename(&real, beside(&real, "beside")).unwrap();
        let db = open(&path).unwrap();
        assert_eq!(rows(&db), ["through the link"]);
        assert!(db.swept_on_open()[0].taken);
        drop(db);
        assert!(std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(real.is_file());
        let _ = std::fs::remove_dir_all(d);
    }
}
