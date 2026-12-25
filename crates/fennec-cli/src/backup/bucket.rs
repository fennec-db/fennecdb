//! `fennec archive | backup | restore | verify | prune` over a bucket:
//! `s3://<bucket>[/<prefix>]` wherever an archive's directory is taken, a
//! line in the bucket under the prefix (`fennec_archive::bucket_line`), and
//! `s3://<bucket>[/<prefix>]/<name>.fennec` wherever a backup's file is --
//! one object, created once (docs/design/replication.md#an-archive-in-a-bucket).
//!
//! With `--tenants`, the prefix is a node's root
//! (`fennec_archive::bucket_line::root`): `archive` follows every tenant of
//! the node into it under one fence for the node
//! (`fennec_archive::node_archive::bucket`), and `restore`, `verify` and
//! `prune` take every tenant's line in it
//! (docs/design/replication.md#a-nodes-tenants-in-a-bucket).
//!
//! The address, the endpoint, the region and the credentials are read with
//! the line, before anything is fetched, made or locked ([`place`]); a
//! store is asked whether it honours `If-None-Match: *` before anything is
//! written to it ([`Bucket::probe`]).

use crate::exit::Code;
use fennec_archive::archive::{Target, Verified};
use fennec_archive::bucket_line::follow::{self, Archiving};
use fennec_archive::bucket_line::names::{self, Name};
use fennec_archive::bucket_line::read::{self, Selected, View};
use fennec_archive::bucket_line::records::{Kind, LineKind};
use fennec_archive::bucket_line::root::{self, Root, RootKey};
use fennec_archive::bucket_line::{fence::Options, prune, Line, Timings};
use fennec_archive::node_archive::bucket::{self as node_bucket, NodeArchiving};
use fennec_archive::node_archive::Restoring;
use fennec_archive::seal::Key;
use fennec_bucket::Bucket;
use fennec_http::objects::Objects;
use fennec_http::replication::Upstream;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Where a command's `s3://` argument points.
pub struct Place {
    pub bucket: Arc<Bucket>,
    /// As it was named.
    pub url: String,
    /// `<name>.fennec` under the prefix: a backup's object, not a line.
    pub object: Option<String>,
}

impl Place {
    pub fn objects(&self) -> Arc<dyn Objects> {
        Arc::clone(&self.bucket) as Arc<dyn Objects>
    }
}

/// `url` read as `command` takes it, with `--s3-endpoint`'s `endpoint`:
/// its address, where its store is, its region and the credentials the
/// environment names, refused in words -- nothing asked of the store yet.
pub fn place(
    command: &str,
    url: &str,
    endpoint: Option<&str>,
    tenants: bool,
) -> Result<Place, String> {
    let object = url
        .rsplit_once('/')
        .filter(|(head, name)| *head != "s3:/" && name.ends_with(".fennec"));
    let (line, object) = match object {
        Some((head, name)) => (head, Some(name.to_string())),
        None => (url, None),
    };
    if object.is_some() && (tenants || !matches!(command, "backup" | "restore")) {
        return Err(format!(
            "{url}: an archive in a bucket is a line under a prefix, not one object -- \
             s3://<bucket>/<prefix>; an object (<name>.fennec) is a backup's, which `fennec \
             backup` writes and `fennec restore` reads"
        ));
    }
    let var = |n: &str| std::env::var(n).ok();
    let bucket = Bucket::open(line, endpoint, &var)?.logging(|l| eprintln!("{l}"));
    Ok(Place {
        bucket: Arc::new(bucket),
        url: url.to_string(),
        object,
    })
}

/// Asks the store whether it keeps two writers of a line apart, before
/// anything is written to it.
fn probed(p: &Place) -> io::Result<()> {
    p.bucket.probe().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "{e}: a line in a bucket is written only to a store that honours \
                 If-None-Match: * (create-only writes)"
            ),
        )
    })
}

/// The line at `p`, refused where there is none.
fn line(p: &Place, key: Option<Key>) -> io::Result<Line> {
    Line::open(p.objects(), key)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{}: no line there (no fennec-line)", p.url),
        )
    })
}

/// What a claim of the shell's names.
fn options() -> Options {
    Options {
        kind: Kind::Archiver,
        host: follow::host_label(),
        version: env!("CARGO_PKG_VERSION").into(),
    }
}

/// How an archiver of the shell's runs: `--image-every`, `--keep` and
/// `--archive-every` (1 s unless given, as a server's), at a server's
/// timings.
fn archiving(every: Duration, keep: Option<Duration>, put_every: Duration) -> Archiving {
    let o = options();
    Archiving {
        timings: Timings::SERVER,
        put_every,
        image_every: every,
        keep,
        settle: fennec_archive::bucket_line::root::SETTLED,
        host: o.host,
        version: o.version,
    }
}

/// `fennec archive <primary> s3://…`: the primary's stream into the line,
/// as a standby generation, until interrupted.
pub fn archive(
    p: &Place,
    key: Option<Key>,
    upstream: &Upstream,
    (every, keep, put_every): (Duration, Option<Duration>, Duration),
    stop: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    probed(p)?;
    let line = Arc::new(Line::open_or_make(p.objects(), key, now_ms())?);
    eprintln!(
        "archiving {} into {}; interrupt to stop",
        upstream.url(),
        p.url
    );
    let a = archiving(every, keep, put_every);
    follow::follow(line, upstream, &a, stop, &|l| eprintln!("{l}"))
}

/// `fennec archive --tenants <node> s3://…`: every tenant of the node into
/// the root at the prefix, a line each, as a standby generation of the
/// root, until interrupted. Images that come on the stream wait in the
/// system's temporary directory (`$TMPDIR`) for their puts. A root that
/// followed another node is refused ([`node_bucket::NodeMoved`]) unless
/// `moved` says the node now answers at this address.
pub fn archive_tenants(
    p: &Place,
    key: Option<Key>,
    upstream: &Upstream,
    (every, keep, put_every, moved): (Duration, Option<Duration>, Duration, bool),
    stop: &std::sync::atomic::AtomicBool,
) -> io::Result<()> {
    probed(p)?;
    eprintln!(
        "archiving every tenant of {} into the root {}; interrupt to stop",
        upstream.url(),
        p.url
    );
    let mut a = NodeArchiving::new(archiving(every, keep, put_every));
    a.node_moved = moved;
    node_bucket::follow(p.objects(), key, upstream, &a, stop, &|l| eprintln!("{l}"))
}

/// The node's root at `p`, refused where there is none.
fn root_at(p: &Place, key: Option<Key>) -> io::Result<Root> {
    Root::open(p.objects(), key)?.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            format!(
                "{}: no node's root there (no {}): `fennec archive --tenants` makes one",
                p.url,
                root::ROOT_LINE
            ),
        )
    })
}

/// A directory of this run's own in the system's temporary one.
fn temp_scratch(what: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "fennec-{what}-{}-{:016x}",
        std::process::id(),
        fennec_http::crypto::id_u64()
    ))
}

/// `fennec verify --tenants s3://…`: every line of the root that began,
/// each verified as one line is ([`root::verify_line`]), its objects
/// fetched into the system's temporary directory.
pub fn verify_tenants(p: &Place, key: Option<Key>) -> Code {
    let tmp = temp_scratch("verify");
    let checked = root_at(p, key).and_then(|r| root::verify_all(&r, &tmp));
    let _ = std::fs::remove_dir_all(&tmp);
    let all = match checked {
        Ok(all) => all,
        Err(e) => {
            eprintln!("fennec verify --tenants: {}: {e}", p.url);
            return Code::Failed;
        }
    };
    let iso = |t: u64| fennec_core::time::format_iso(t as i64);
    let mut failed = 0;
    for (label, v) in &all {
        match v {
            Ok(v) => println!(
                "{label}: changes {} to {}, from {} to {}{}",
                v.first,
                v.last,
                iso(v.from),
                v.to.map_or("its last image".into(), iso),
                match v.gaps.len() {
                    0 => String::new(),
                    n => format!(", {n} gaps"),
                }
            ),
            Err(e) => {
                eprintln!("{label}: {e}");
                failed += 1;
            }
        }
    }
    let tenants: std::collections::BTreeSet<String> = all
        .iter()
        .map(|(l, _)| root::parse_label(l).map_or_else(|| l.clone(), |(t, _)| t))
        .collect();
    println!(
        "{}: {} tenants in {} lines, {failed} failed",
        p.url,
        tenants.len(),
        all.len()
    );
    match failed {
        0 => Code::Ok,
        _ => Code::Failed,
    }
}

/// `fennec prune --tenants s3://… --keep`: every line of the root let go
/// of as one line is, and the root's own slots of ended generations and
/// its older manifests. Never a line's record, `fennec-line`, `.start`,
/// claim or `began`.
pub fn prune_tenants(p: &Place, key: Option<Key>, keep: Duration) -> Code {
    let keep = u64::try_from(keep.as_millis()).unwrap_or(u64::MAX);
    let pruned = match root_at(p, key).and_then(|r| root::prune_all(&r, keep, now_ms())) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("fennec prune --tenants: {}: {e}", p.url);
            return Code::Failed;
        }
    };
    let mut failed = 0;
    for (label, n) in &pruned.lines {
        match n {
            Ok(n) => println!(
                "{label}: let go of {} images, {} segments and rollups, {} slots and {} records",
                n.images, n.writes, n.slots, n.records
            ),
            Err(e) => {
                eprintln!("{label}: {e}");
                failed += 1;
            }
        }
    }
    println!(
        "{}: the root's {} slots and {} manifests let go of; {} lines, {failed} failed",
        p.url,
        pruned.root.slots,
        pruned.manifests,
        pruned.lines.len()
    );
    match failed {
        0 => Code::Ok,
        _ => Code::Failed,
    }
}

/// `fennec restore --tenants s3://… <out-dir>`: every tenant the node held
/// at `to` into `<out-dir>/<tenant>.fennec`, each from its line that began
/// last by then, fetched into a directory beside `out` and removed after.
pub fn restore_tenants(
    p: &Place,
    key: Option<Key>,
    to: Target,
    out: &Path,
) -> io::Result<Vec<(String, Restoring)>> {
    let root = root_at(p, key)?;
    let scratch = scratch_beside(out);
    let done = root::restore_all(&root, out, to, &scratch);
    let _ = std::fs::remove_dir_all(&scratch);
    done
}

/// Where `line`, a tenant's line of a node's root, is not its tenant's
/// newest: what a restore of it should know before it goes on -- a later
/// line of the tenant began, so its end is the tenant as it stood before
/// that. Read from the root at the line's parent prefix (`root_url`), the
/// one listing of the tenant's records and a `began` a later line each;
/// `None` where the line is no tenant's, its root is not there, or the
/// root cannot be read: a courtesy, never a refusal.
pub fn newer_line(
    p: &Place,
    root_url: &str,
    endpoint: Option<&str>,
    line: &Line,
) -> Option<String> {
    let LineKind::Tenant { tenant, node } = &line.record.kind else {
        return None;
    };
    let label = p.url.trim_end_matches('/').rsplit('/').next()?;
    let (named, n) = root::parse_label(label)?;
    if &named != tenant {
        return None;
    }
    let parent = place("verify", root_url, endpoint, true).ok()?;
    let r = Root::open(parent.objects(), line.key().cloned()).ok()??;
    if &r.id() != node {
        return None;
    }
    let mut later = Vec::new();
    r.objects
        .list(&format!("{}{tenant}.", root::LINES), "", &mut |k, _| {
            if let Some(RootKey::Record { tenant: t, n: m }) = RootKey::parse(k) {
                if &t == tenant && m > n {
                    later.push(m);
                }
            }
            true
        })
        .ok()?;
    let iso = |t: u64| fennec_core::time::format_iso(t as i64);
    for m in later.into_iter().rev() {
        let at = root::LineAt {
            tenant: tenant.clone(),
            n: m,
            label: root::label(tenant, m),
        };
        if let Ok(Some(began)) = r.began(&at) {
            return Some(format!(
                "{}: tenant `{tenant}`'s line {n}; its line {m} ({}) began at {}, so this line's \
                 end is the tenant as it stood before then -- `fennec verify --tenants {root_url}` \
                 lists every line, and `fennec restore --tenants {root_url} <dir>` takes each \
                 tenant's newest",
                p.url,
                at.label,
                iso(began)
            ));
        }
    }
    None
}

/// `fennec backup <primary> s3://…`: one object where the address names
/// `<name>.fennec`, a base image into the line otherwise.
pub fn backup(p: &Place, key: Option<&Key>, upstream: &Upstream) -> io::Result<()> {
    probed(p)?;
    let taking = fennec_archive::archive::backup_from(upstream)?;
    match &p.object {
        Some(name) => {
            let seq = fennec_archive::archive::backup_into_object(taking, &*p.bucket, name, key)?;
            println!("{}: the database at change {seq}", p.url);
        }
        None => {
            let line = Arc::new(Line::open_or_make(p.objects(), key.cloned(), now_ms())?);
            let b = follow::backup_into_line(line, taking, options())?;
            println!(
                "{}: an image of the database, {} (generation {})",
                p.url, b.key, b.gen
            );
        }
    }
    Ok(())
}

/// What `fennec restore s3://…` restores from, asked as far as it can
/// refuse before anything is written: the line, its image looked for; or
/// a backup's object fetched to disk beside the restore's file -- plain, as
/// it came; sealed, opened with its key as a sealed file is, whole.
pub enum From {
    Line(Box<Line>),
    Fetched(Fetched),
    Object(Vec<u8>),
}

/// A plain backup's object fetched into `file`, in a directory of this
/// run's own beside the restore's file, removed as it drops.
pub struct Fetched {
    dir: PathBuf,
    pub file: PathBuf,
}

impl Drop for Fetched {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// The object `name` streamed into a directory of its own beside `out`,
/// never held in memory: a backup is a whole database, and a bucket's
/// object as large as it lists.
fn fetch_object(p: &Place, name: &str, out: &Path) -> io::Result<Fetched> {
    let dir = scratch_beside(out);
    fennec_core::fs::create_dir_private(&dir)?;
    let fetched = Fetched {
        file: dir.join("backup.fennec"),
        dir,
    };
    let mut f = fennec_core::fs::create_private(&fetched.file)?;
    let mut w = io::BufWriter::new(&mut f);
    p.bucket
        .get(name, fennec_bucket::OBJECT_MOST, &mut w)
        .map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => {
                io::Error::new(e.kind(), format!("{}: no such object", p.url))
            }
            _ => e,
        })?;
    io::Write::flush(&mut w)?;
    drop(w);
    Ok(fetched)
}

/// [`From`] of `p`, for a restore to `to` into `out`. `key` comes with
/// whether `--key-file` gave it: the flag says the object is sealed, which
/// `FENNEC_KEY_FILE`, set for a machine's archives, does not.
pub fn restore_from(
    p: &Place,
    (key, asked): (Option<&Key>, bool),
    to: Target,
    out: &Path,
    endpoint: Option<&str>,
) -> io::Result<From> {
    let Some(name) = &p.object else {
        let line = line(p, key.cloned())?;
        // A tenant's line that is not its newest is restored as asked,
        // said first: a restore to a moment before the later line began
        // wants this one.
        if let LineKind::Tenant { .. } = line.record.kind {
            let url = p.url.trim_end_matches('/');
            if let Some((root_url, _)) = url.rsplit_once('/').filter(|(r, _)| *r != "s3:/") {
                if let Some(note) = newer_line(p, root_url, endpoint, &line) {
                    eprintln!("{note}");
                }
            }
        }
        let sel = read::select(&line, &View::read(&line)?, to)?;
        if sel.image.is_none() {
            return Err(io::Error::other(format!(
                "{}: the line holds no image to start from",
                p.url
            )));
        }
        return Ok(From::Line(Box::new(line)));
    };
    let fetched = fetch_object(p, name, out)?;
    // What it is, from its first bytes: as many as a sealed file's head
    // and first frame take, read before the rest.
    let mut first = Vec::new();
    io::Read::read_to_end(
        &mut io::Read::take(
            std::fs::File::open(&fetched.file)?,
            fennec_archive::seal::FIRST_MAX as u64,
        ),
        &mut first,
    )?;
    if first.starts_with(&fennec_core::engine::MAGIC[..]) {
        if asked {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("--key-file opens a sealed file, and {} is not one", p.url),
            ));
        }
        return Ok(From::Fetched(fetched));
    }
    if !fennec_archive::seal::is_sealed(&first) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: neither a sealed backup nor a database file", p.url),
        ));
    }
    let Some(key) = key else {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{}: a sealed backup opens with --key-file", p.url),
        ));
    };
    let corrupt = |e| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {e}", p.url));
    // Its key and what it is, held before the rest is read into memory.
    let vouched = fennec_archive::seal::vouched_in(key, &first).map_err(corrupt)?;
    let (plain, bound) = match vouched.filter(|b| b.role != fennec_archive::seal::Role::Backup) {
        Some(b) => (Vec::new(), Some(b)),
        None => fennec_archive::seal::open_whole(key, &std::fs::read(&fetched.file)?)
            .map_err(corrupt)?,
    };
    if let Some(b) = bound.filter(|b| b.role != fennec_archive::seal::Role::Backup) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{}: sealed as {}, not a backup: restore a line from its prefix",
                p.url,
                b.role.name()
            ),
        ));
    }
    Ok(From::Object(plain))
}

/// A directory of this run's own beside `out`, for what a restore fetches:
/// on the disk the file is written to, named so nothing is there before.
pub fn scratch_beside(out: &Path) -> PathBuf {
    let name = out
        .file_name()
        .map_or("restore".into(), |n| n.to_string_lossy().into_owned());
    let dir = match out.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    dir.join(format!(
        ".{name}.fetch-{:016x}",
        fennec_http::crypto::id_u64()
    ))
}

/// The oldest image a restore may start from: its time.
fn oldest_image(line: &Line, view: &View) -> io::Result<Option<u64>> {
    let mut images = Vec::new();
    line.objects.list(names::IMAGES, "", &mut |k, _| {
        if let Some(Name::Image { seq, time, gen }) = Name::parse(k) {
            images.push((seq, time, gen));
        }
        true
    })?;
    // Each image's generation's range read down the line's chain.
    let mut oldest: Option<(u64, u64)> = None;
    for (seq, time, gen) in images {
        if view.holds_image(gen, seq)? && oldest.is_none_or(|o| (seq, time) < o) {
            oldest = Some((seq, time));
        }
    }
    Ok(oldest.map(|o| o.1))
}

/// `fennec verify s3://…`: the objects a restore from the line's oldest
/// image to its end reads -- that image, every rollup and segment after
/// it, the history -- and its newest image, fetched into a directory of
/// the system's temporary one, each held to its listed size and its range,
/// and the directory's own verify run on them.
pub fn verify(p: &Place, key: Option<Key>) -> Code {
    let tmp = std::env::temp_dir().join(format!(
        "fennec-verify-{}-{:016x}",
        std::process::id(),
        fennec_http::crypto::id_u64()
    ));
    let checked = (|| -> io::Result<(Verified, usize)> {
        let line = line(p, key.clone())?;
        let view = View::read(&line)?;
        let newest = read::select(&line, &view, Target::End)?;
        let Some(oldest) = oldest_image(&line, &view)? else {
            return Err(io::Error::other("the line holds no image to start from"));
        };
        let sel = read::select(&line, &view, Target::Time(oldest))?;
        let mut objects = read::fetch(&line, &sel, &tmp)?.objects;
        if newest.image != sel.image {
            let alone = Selected {
                image: newest.image.clone(),
                writes: Vec::new(),
                history: None,
                began: None,
            };
            let beside = tmp.join("newest");
            objects += read::fetch(&line, &alone, &beside)?.objects;
            for e in std::fs::read_dir(&beside)? {
                let e = e?;
                std::fs::rename(e.path(), tmp.join(e.file_name()))?;
            }
            std::fs::remove_dir(&beside)?;
        }
        let v = read::scratch_archive(&line, &tmp)?.verify()?;
        Ok((v, objects))
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    let iso = |t: u64| fennec_core::time::format_iso(t as i64);
    match checked {
        Ok((v, objects)) => {
            println!(
                "{}: {objects} objects fetched and checked -- the oldest image and the newest, \
                 and every write after the oldest",
                p.url
            );
            println!(
                "  restores changes {} to {}, from {} to {}",
                v.first,
                v.last,
                iso(v.from),
                v.to.map_or("its last image".into(), iso)
            );
            for (a, b) in &v.gaps {
                println!(
                    "  changes {a} to {b} are in no segment: no restore to a moment among them"
                );
            }
            Code::Ok
        }
        Err(e) => {
            eprintln!("fennec verify: {}: {e}", p.url);
            Code::Failed
        }
    }
}

/// `fennec prune s3://… --keep`: what no restore within `keep` needs let
/// go of, and the slots of generations that are over. It holds no lease:
/// what it deletes is decided by facts that never change back.
pub fn prune(p: &Place, key: Option<Key>, keep: Duration) -> Code {
    let pruned = line(p, key).and_then(|l| {
        prune::prune(
            &l,
            u64::try_from(keep.as_millis()).unwrap_or(u64::MAX),
            now_ms(),
        )
    });
    match pruned {
        Ok(n) => {
            println!(
                "{}: let go of {} images, {} segments and rollups, {} slots and {} records",
                p.url, n.images, n.writes, n.slots, n.records
            );
            Code::Ok
        }
        Err(e) => {
            eprintln!("fennec prune: {}: {e}", p.url);
            Code::Failed
        }
    }
}
