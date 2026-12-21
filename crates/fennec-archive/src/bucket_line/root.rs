//! A node's root in a bucket: every tenant of a node archived under one
//! prefix, fenced by the root's one generation, each tenant's line a line
//! alone (docs/design/replication.md#a-nodes-tenants-in-a-bucket).
//!
//! ```text
//! .node/fennec-line                  the root's record: `kind node`
//! .node/gen/…, .node/lease/…         the root's generations, a line's fence
//! .node/lines/<t>.<n:06>             tenant t's n-th line, from 1, once
//! .node/ends/<g:010>                 every line's place at g's clean stop
//! .probe-<16 hex>                    the start's probe
//! <t>/…                              tenant t's first line, a line's keys
//! <t>.<n:06>/…, n >= 2               its n-th line
//! ```
//!
//! The root's own line holds no data: its fence (`fence::Fence`, as it
//! stands) runs on `.node/` through [`Under`], and a tenant's line takes the
//! root's generation numbers in its keys and its own `gen/<g>.start` and
//! `.end`, so `fennec restore`, `verify` and `prune` of `<t>/` read it as any
//! line ([`super::read`]). Which line of a tenant is followed is the
//! highest-numbered that began -- its `began`, put with its first image --
//! and which one a restore to a moment takes the one that began last by
//! then; a record whose line never began is no line yet.
//!
//! **No key under a root is a proper prefix of another**, so R2 lists a
//! root in byte order: the root's own keys begin with `.`, which no
//! tenant's name can; a label holds no `/` and a later line's number is
//! six digits after a `.`; a line record and a manifest end in a number of
//! a fixed width (`tests::no_root_key_is_a_proper_prefix_of_another`).
//! The root's record could not be `fennec-line` at the root itself: a
//! tenant named `fennec-line` has `fennec-line/fennec-line`.
//!
//! Every key and record here is a bucket's bytes, read strictly and fuzzed
//! (`bucket_names`, `bucket_records`).

use super::names::{self, Name, NUMBER_MOST};
use super::read::{self, View};
use super::records::{self, Ends, Id, LineKind, Note, TenantLine, Word, LINE_MOST};
use super::{damaged, fetch_small, prune, Line};
use crate::archive::{Target, Verified};
use crate::node_archive::Restoring;
use crate::seal::{self, Binding, Key, Role};
use fennec_http::objects::{Created, Objects};
use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

/// Where the root's own keys are.
pub const NODE: &str = ".node/";
/// The root's record.
pub const ROOT_LINE: &str = ".node/fennec-line";
/// Where each tenant's lines are recorded.
pub const LINES: &str = ".node/lines/";
/// Where the manifests of clean stops are.
pub const ENDS: &str = ".node/ends/";
/// The start's probe (`fennec_bucket::Bucket::probe`).
pub const PROBE: &str = ".probe-";

/// How long after its claim a holder settles every line once, and sweeps
/// the uploads earlier generations left once more: by then no record or
/// note of an earlier generation can still land. A put is sent again until
/// the client's patience is spent (`fennec_bucket::PATIENCE`, 120 s,
/// counted from before the call waits for its credentials, a container's
/// fetch within `container::FETCH`, 5 s, as a whole, and nothing sent
/// once that wait spent it), its last try's connection made within
/// `wire::CONNECT` (5 s: the lookup, every address and the handshake
/// together) and the try bounded by `wire::REQUEST` (10 s), and the
/// margin of 25 s is for a store applying what it received:
/// neither S3 nor R2 documents a bound, and one that applies a request
/// minutes later is the hostile bucket's residual
/// (docs/design/replication.md). The sum left the connect out, and the
/// credentials' wait came before the patience, until an outside review (20
/// December 2026): each step of a connect had 5 s afresh, and the margin
/// could be gone.
pub const SETTLED: Duration = Duration::from_secs(160);

/// The most a manifest's sealed object may be.
const ENDS_SEALED_MOST: u64 = (records::ENDS_MOST + seal::HEAD_MAX + (17 << 10)) as u64;
/// The most a note or a line record may be, sealed.
const SMALL_SEALED_MOST: u64 = (records::RECORD_MOST + seal::HEAD_MAX + 64) as u64;

/// Whether `t` is a tenant's name a root holds: shaped as a node holds
/// one, never a Windows device's.
fn tenant_ok(t: &str) -> bool {
    fennec_http::tenants::shaped(t) && !fennec_http::tenants::a_device(t)
}

/// The digits of `s`, exactly `width` of them, as a number in `lo..=hi`.
fn number(s: &str, width: usize, lo: u64, hi: u64) -> Option<u64> {
    if s.len() != width || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<u64>().ok().filter(|n| (lo..=hi).contains(n))
}

/// Tenant `t`'s `n`-th line's label: the name bare for the first, numbered
/// from the second -- a bucket renames nothing, so a line keeps its prefix
/// for good, and a number is the order from one listing.
pub fn label(tenant: &str, n: u64) -> String {
    match n {
        1 => tenant.to_string(),
        n => format!("{tenant}.{n:06}"),
    }
}

/// What a label names: the tenant and the line's number.
pub fn parse_label(s: &str) -> Option<(String, u64)> {
    match s.split_once('.') {
        None => tenant_ok(s).then(|| (s.to_string(), 1)),
        Some((t, n)) => {
            let n = number(n, 6, 2, LINE_MOST)?;
            tenant_ok(t).then(|| (t.to_string(), n))
        }
    }
}

/// What a key under a root names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootKey {
    /// A key of the root's own line, under `.node/`: its record and fence.
    Root(Name),
    /// `.node/lines/<t>.<n:06>`: tenant `t`'s `n`-th line's record.
    Record { tenant: String, n: u64 },
    /// `.node/ends/<g:010>`: generation `g`'s manifest.
    Ends(u64),
    /// `.probe-<16 hex>`.
    Probe(u64),
    /// A key of tenant `t`'s `n`-th line.
    Tenant { tenant: String, n: u64, name: Name },
}

impl RootKey {
    /// The key, below the root's prefix.
    pub fn key(&self) -> String {
        match self {
            RootKey::Root(n) => format!("{NODE}{}", n.key()),
            RootKey::Record { tenant, n } => record_key(tenant, *n),
            RootKey::Ends(g) => ends_key(*g),
            RootKey::Probe(r) => format!("{PROBE}{r:016x}"),
            RootKey::Tenant { tenant, n, name } => format!("{}/{}", label(tenant, *n), name.key()),
        }
    }

    /// What `key` names, or `None`: a root key of a form the root's line
    /// does not hold (no data under `.node/`), a label out of shape, a
    /// tenant's line's fence key (a tenant's line has no claim, want or
    /// slot: the root fences it), a number not as wide as written.
    pub fn parse(key: &str) -> Option<RootKey> {
        if let Some(rest) = key.strip_prefix(NODE) {
            if let Some(r) = rest.strip_prefix("lines/") {
                let (t, n) = r.rsplit_once('.')?;
                let n = number(n, 6, 1, LINE_MOST)?;
                return tenant_ok(t).then(|| RootKey::Record {
                    tenant: t.to_string(),
                    n,
                });
            }
            if let Some(g) = rest.strip_prefix("ends/") {
                return number(g, 10, 1, NUMBER_MOST).map(RootKey::Ends);
            }
            return match Name::parse(rest)? {
                n @ (Name::Line
                | Name::Claim(_)
                | Name::Want(_)
                | Name::Start(_)
                | Name::End(_)
                | Name::Slot { .. }) => Some(RootKey::Root(n)),
                _ => None,
            };
        }
        if let Some(r) = key.strip_prefix(PROBE) {
            let hex = r.len() == 16 && r.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
            return hex
                .then(|| u64::from_str_radix(r, 16).ok())
                .flatten()
                .map(RootKey::Probe);
        }
        let (l, rest) = key.split_once('/')?;
        let (tenant, n) = parse_label(l)?;
        match Name::parse(rest)? {
            Name::Claim(_) | Name::Want(_) | Name::Slot { .. } => None,
            name => Some(RootKey::Tenant { tenant, n, name }),
        }
    }
}

/// Tenant `t`'s `n`-th line's record's key.
pub fn record_key(tenant: &str, n: u64) -> String {
    format!("{LINES}{tenant}.{n:06}")
}

/// Generation `g`'s manifest's key.
pub fn ends_key(g: u64) -> String {
    format!("{ENDS}{g:010}")
}

/// An `Objects` under a sub-prefix of another, sharing its connections:
/// the root's line under `.node/`, a tenant's under its label.
pub struct Under {
    inner: Arc<dyn Objects>,
    prefix: String,
}

impl Under {
    pub fn new(inner: Arc<dyn Objects>, prefix: impl Into<String>) -> Arc<Under> {
        Arc::new(Under {
            inner,
            prefix: prefix.into(),
        })
    }

    fn at(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }
}

impl Objects for Under {
    fn create(&self, key: &str, body: &[u8]) -> io::Result<Created> {
        self.inner.create(&self.at(key), body)
    }

    fn create_with(
        &self,
        key: &str,
        len: u64,
        fill: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Created> {
        self.inner.create_with(&self.at(key), len, fill)
    }

    fn get(&self, key: &str, most: u64, out: &mut dyn Write) -> io::Result<u64> {
        self.inner.get(&self.at(key), most, out)
    }

    fn exists(&self, key: &str) -> io::Result<bool> {
        self.inner.exists(&self.at(key))
    }

    fn list(
        &self,
        prefix: &str,
        after: &str,
        each: &mut dyn FnMut(&str, u64) -> bool,
    ) -> io::Result<()> {
        let after = match after.is_empty() {
            true => String::new(),
            false => self.at(after),
        };
        let p = &self.prefix;
        self.inner.list(&self.at(prefix), &after, &mut |k, size| {
            each(k.strip_prefix(p.as_str()).unwrap_or(k), size)
        })
    }

    fn first(&self, prefix: &str) -> io::Result<Option<String>> {
        Ok(self.inner.first(&self.at(prefix))?.map(|k| {
            k.strip_prefix(self.prefix.as_str())
                .unwrap_or(&k)
                .to_string()
        }))
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        self.inner.delete(&self.at(key))
    }

    fn abort_uploads(&self, prefix: &str, stale: &dyn Fn(&str) -> bool) -> io::Result<usize> {
        let p = &self.prefix;
        self.inner.abort_uploads(&self.at(prefix), &|k| {
            k.strip_prefix(p.as_str()).is_some_and(stale)
        })
    }
}

/// A node's root: the bucket at its prefix, and its own line under
/// `.node/`.
#[derive(Clone)]
pub struct Root {
    pub objects: Arc<dyn Objects>,
    pub line: Arc<Line>,
}

/// One of a tenant's lines as the root records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineAt {
    pub tenant: String,
    pub n: u64,
    pub label: String,
}

impl Root {
    /// The root at `objects`, read: `None` where it has no record. A
    /// record of another kind is refused.
    pub fn open(objects: Arc<dyn Objects>, key: Option<Key>) -> io::Result<Option<Root>> {
        let under: Arc<dyn Objects> = Under::new(Arc::clone(&objects), NODE);
        let Some(line) = Line::open(under, key)? else {
            return Ok(None);
        };
        if line.record.kind != LineKind::Node {
            return Err(damaged(ROOT_LINE, "is not a node's root's record"));
        }
        Ok(Some(Root {
            objects,
            line: Arc::new(line),
        }))
    }

    /// The root at `objects`, made where there is none, as a writer opens
    /// it: refused, creating nothing, where the prefix holds one
    /// database's line -- looked for first, and again after a record made
    /// just now ([`Line::open_or_make_as`]).
    pub fn open_or_make(
        objects: Arc<dyn Objects>,
        key: Option<Key>,
        now_ms: u64,
    ) -> io::Result<Root> {
        let under: Arc<dyn Objects> = Under::new(Arc::clone(&objects), NODE);
        let outer = Arc::clone(&objects);
        let line = Line::open_or_make_as(under, key, now_ms, LineKind::Node, &move || {
            outer.exists(names::LINE)
        })?;
        Ok(Root {
            objects,
            line: Arc::new(line),
        })
    }

    /// The root's id, which every tenant's line names.
    pub fn id(&self) -> Id {
        self.line.record.archive
    }

    pub fn key(&self) -> Option<&Key> {
        self.line.key()
    }

    /// The bucket under a line's label.
    pub fn objects_of(&self, label: &str) -> Arc<dyn Objects> {
        Under::new(Arc::clone(&self.objects), format!("{label}/"))
    }

    /// Every tenant's lines as `.node/lines/` lists them, each tenant's in
    /// number order: a key there of no form is refused by name.
    pub fn lines(&self) -> io::Result<BTreeMap<String, Vec<LineAt>>> {
        let mut out: BTreeMap<String, Vec<LineAt>> = BTreeMap::new();
        let mut bad = None;
        self.objects
            .list(LINES, "", &mut |k, _| match RootKey::parse(k) {
                Some(RootKey::Record { tenant, n }) => {
                    out.entry(tenant.clone()).or_default().push(LineAt {
                        label: label(&tenant, n),
                        tenant,
                        n,
                    });
                    true
                }
                _ => {
                    bad = Some(k.to_string());
                    false
                }
            })?;
        match bad {
            Some(k) => Err(damaged(&k, "names no line of a root")),
            None => Ok(out),
        }
    }

    /// The line `at`, read and held to its record: its `fennec-line` must
    /// say `kind tenant`, the record's tenant and this root's id, or it is
    /// refused by name -- a line copied in from another root, or edited.
    /// `None` where it has no `fennec-line` yet.
    pub fn open_line(&self, at: &LineAt) -> io::Result<Option<Line>> {
        let Some(line) = Line::open(self.objects_of(&at.label), self.key().cloned())? else {
            return Ok(None);
        };
        self.held(at, line).map(Some)
    }

    fn held(&self, at: &LineAt, line: Line) -> io::Result<Line> {
        let wanted = LineKind::Tenant {
            tenant: at.tenant.clone(),
            node: self.id(),
        };
        if line.record.kind != wanted {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!(
                    "tenant `{}`: {}/{} is not this root's line of the tenant: not archived",
                    at.tenant,
                    at.label,
                    names::LINE
                ),
            ));
        }
        Ok(line)
    }

    /// The line `at`, made where it has no `fennec-line`, as a writer
    /// makes one: passed over (`AlreadyExists`) where its label is another
    /// root's prefix -- `<label>/.node/fennec-line` looked for first, as a
    /// single writer would -- or its line is another kind's or another
    /// root's.
    pub fn make_line(&self, at: &LineAt, now_ms: u64) -> io::Result<Line> {
        let objects = self.objects_of(&at.label);
        let other = Arc::clone(&objects);
        let kind = LineKind::Tenant {
            tenant: at.tenant.clone(),
            node: self.id(),
        };
        let line = Line::open_or_make_as(objects, self.key().cloned(), now_ms, kind, &move || {
            other.exists(ROOT_LINE)
        })
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("tenant `{}`: {}/: {e}; not archived", at.tenant, at.label),
            ),
            _ => e,
        })?;
        self.held(at, line)
    }

    /// Whether the line `at` began: its `began`, put with its first image.
    /// When, where it did.
    pub fn began(&self, at: &LineAt) -> io::Result<Option<u64>> {
        let key = format!("{}/{}", at.label, names::BEGAN);
        let Some(bytes) = fetch_small(&*self.objects, &key, 64)? else {
            return Ok(None);
        };
        std::str::from_utf8(&bytes)
            .ok()
            .and_then(|t| t.trim().parse().ok())
            .map(Some)
            .ok_or_else(|| damaged(&key, "is not a time"))
    }

    /// The binding a root's record of a tenant is sealed under: the root's
    /// id, the tenant, the line's number.
    fn record_binding(&self, tenant: &str, n: u64) -> Binding {
        Binding {
            role: Role::History,
            archive: self.id(),
            change: n,
            time: 0,
            began: 0,
            tenant: tenant.to_string(),
        }
    }

    /// Tenant `t`'s `n`-th line's record, created once: sealed where the
    /// root is. How the create ended.
    pub fn put_record(&self, n: u64, rec: &TenantLine) -> io::Result<Created> {
        let plain = rec.encode();
        let bytes = match self.key() {
            Some(k) => seal::seal_whole(k, &self.record_binding(&rec.tenant, n), &plain)?,
            None => plain,
        };
        self.objects.create(&record_key(&rec.tenant, n), &bytes)
    }

    /// Tenant `t`'s `n`-th line's record, read: `None` where it is not
    /// there; refused by its key where it does not open, names another
    /// tenant, or is sealed as another's.
    pub fn record(&self, tenant: &str, n: u64) -> io::Result<Option<TenantLine>> {
        let key = record_key(tenant, n);
        let Some(bytes) = fetch_small(&*self.objects, &key, SMALL_SEALED_MOST)? else {
            return Ok(None);
        };
        let plain = match self.key() {
            None => bytes,
            Some(k) => {
                let (plain, bound) = seal::open_whole(k, &bytes).map_err(|e| damaged(&key, e))?;
                if bound != Some(self.record_binding(tenant, n)) {
                    return Err(damaged(&key, "sealed as another root's or tenant's record"));
                }
                plain
            }
        };
        let rec = TenantLine::parse(&plain).map_err(|e| damaged(&key, e))?;
        if rec.tenant != tenant {
            return Err(damaged(&key, format!("names tenant `{}`", rec.tenant)));
        }
        Ok(Some(rec))
    }

    /// Generation `g`'s manifest, put once after every put of it returned:
    /// sealed where the root is, as its generation's record is.
    pub fn put_ends(&self, g: u64, ends: &Ends) -> io::Result<()> {
        let key = format!("ends/{g:010}");
        let bytes = self.line.sealed_record(g, &ends.encode())?;
        match self.line.objects.create(&key, &bytes)? {
            Created::Created | Created::Ours => Ok(()),
            Created::Theirs => Err(damaged(&ends_key(g), "was there with other bytes")),
        }
    }

    /// Generation `g`'s manifest: `None` where there is none.
    pub fn ends(&self, g: u64) -> io::Result<Option<Ends>> {
        let key = format!("ends/{g:010}");
        let Some(plain) = self.line.read_record_at(&key, g, ENDS_SEALED_MOST)? else {
            return Ok(None);
        };
        Ends::parse(&plain)
            .map(Some)
            .map_err(|e| damaged(&ends_key(g), e))
    }
}

/// A note's binding: its line's, the tenant's, its number and generation.
fn note_binding(line: &Line, n: u64, gen: u64) -> Binding {
    line.binding(Role::Presence, n, gen, 0)
}

/// `note`, created as the `n`-th note of `line` by generation `gen`,
/// sealed where the line is. How the create ended.
pub fn put_note(line: &Line, n: u64, gen: u64, note: Note) -> io::Result<Created> {
    let plain = note.encode();
    let bytes = match line.key() {
        Some(k) => seal::seal_whole(k, &note_binding(line, n, gen), &plain)?,
        None => plain,
    };
    line.objects
        .create(&Name::Presence { n, gen }.key(), &bytes)
}

/// The `n`-th note of `line`, of generation `gen`: refused by its key where
/// it does not open or is sealed as another's.
pub fn read_note(line: &Line, n: u64, gen: u64) -> io::Result<Option<Note>> {
    let key = Name::Presence { n, gen }.key();
    let Some(bytes) = fetch_small(&*line.objects, &key, SMALL_SEALED_MOST)? else {
        return Ok(None);
    };
    let plain = match line.key() {
        None => bytes,
        Some(k) => {
            let (plain, bound) = seal::open_whole(k, &bytes).map_err(|e| damaged(&key, e))?;
            if bound != Some(note_binding(line, n, gen)) {
                return Err(damaged(&key, "sealed as another tenant's or note's"));
            }
            plain
        }
    };
    Note::parse(&plain).map(Some).map_err(|e| damaged(&key, e))
}

/// The notes of `line` as listed, `(n, gen)` in number order.
pub fn notes(line: &Line) -> io::Result<Vec<(u64, u64)>> {
    let mut out = Vec::new();
    let mut bad = None;
    line.objects
        .list(names::NOTES, "", &mut |k, _| match Name::parse(k) {
            Some(Name::Presence { n, gen }) => {
                out.push((n, gen));
                true
            }
            _ => {
                bad = Some(k.to_string());
                false
            }
        })?;
    match bad {
        Some(k) => Err(damaged(&k, "names nothing of a line")),
        None => Ok(out),
    }
}

/// The notes standing, in order: a note of generation `g` placed after a
/// note of a later generation is passed over -- an ended generation's note
/// landing late where the next holder wrote one.
pub fn standing(listed: &[(u64, u64)]) -> Vec<(u64, u64)> {
    let mut top = 0;
    let mut out = Vec::new();
    for &(n, gen) in listed {
        if gen < top {
            continue;
        }
        top = gen;
        out.push((n, gen));
    }
    out
}

/// The last note standing of `line`, and the highest number listed: what
/// a holder numbers on from.
pub fn last_word(line: &Line) -> io::Result<(Word, u64)> {
    let listed = notes(line)?;
    let highest = listed.iter().map(|n| n.0).max().unwrap_or(0);
    let Some(&(n, gen)) = standing(&listed).last() else {
        return Ok((Word::None, highest));
    };
    let note = read_note(line, n, gen)?
        .ok_or_else(|| damaged(&Name::Presence { n, gen }.key(), "was listed, then was not"))?;
    Ok((if note.gone { Word::Gone } else { Word::Back }, highest))
}

/// The followed line of each tenant: the highest-numbered that began, a
/// record whose line never began passed over.
pub fn followed(root: &Root) -> io::Result<BTreeMap<String, LineAt>> {
    let mut out = BTreeMap::new();
    for (tenant, lines) in root.lines()? {
        for at in lines.into_iter().rev() {
            if root.began(&at)?.is_some() {
                out.insert(tenant, at);
                break;
            }
        }
    }
    Ok(out)
}

/// What [`restore_all`] restores a tenant from, and where it is restored.
fn restore_line(root: &Root, at: &LineAt, file: &Path, to: Target, scratch: &Path) -> Restoring {
    let failed = |e: io::Error| Restoring::Failed(format!("{}: {e}", at.label));
    if file.exists() {
        return Restoring::Failed(format!(
            "{} is there already: restore into an empty directory",
            file.display()
        ));
    }
    let line = match root.open_line(at) {
        Ok(Some(l)) => l,
        Ok(None) => return Restoring::Failed(format!("{}: no line there", at.label)),
        Err(e) => return failed(e),
    };
    match read::restore(&line, file, to, scratch) {
        Ok(r) => Restoring::Restored(r.seq, at.label.clone()),
        Err(e) => failed(e),
    }
}

/// When the tenant `line` is of was away at `at` by the notes standing --
/// the last noted by then -- `None` where it was there.
fn away_at(line: &Line, at: u64) -> io::Result<Option<u64>> {
    let mut away = None;
    for (n, gen) in standing(&notes(line)?) {
        let Some(note) = read_note(line, n, gen)? else {
            continue;
        };
        if note.at <= at {
            away = note.gone.then_some(note.at);
        }
    }
    Ok(away)
}

/// The oldest image of `line` a restore may start from: its time.
fn oldest_image(line: &Line, view: &View) -> io::Result<Option<u64>> {
    let mut images = Vec::new();
    line.objects.list(names::IMAGES, "", &mut |k, _| {
        if let Some(Name::Image { seq, time, gen }) = Name::parse(k) {
            images.push((seq, time, gen));
        }
        true
    })?;
    let mut oldest: Option<(u64, u64)> = None;
    for (seq, time, gen) in images {
        if view.holds_image(gen, seq)? && oldest.is_none_or(|o| (seq, time) < o) {
            oldest = Some((seq, time));
        }
    }
    Ok(oldest.map(|o| o.1))
}

/// Every tenant of the root as it stood at `to` -- the end, or a moment --
/// into `<out>/<tenant>.fennec`: the tenants the node held then, each from
/// its line that began last by then (its followed line at the end), as a
/// directory's node archive restores (`node_archive::restore_all`). A
/// tenant whose last note standing then says gone is passed over, and so
/// is one archived only after the moment; one whose moment its line let go
/// of is refused. A change names one database's, and is refused.
pub fn restore_all(
    root: &Root,
    out: &Path,
    to: Target,
    scratch: &Path,
) -> io::Result<Vec<(String, Restoring)>> {
    if let Target::Change(_) = to {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a change names one database's: a node's tenants are restored to a moment",
        ));
    }
    fennec_core::fs::create_dir_private(out)?;
    let mut done = Vec::new();
    for (tenant, lines) in root.lines()? {
        let file = out.join(format!("{tenant}.fennec"));
        let mut began = Vec::new();
        for at in &lines {
            began.push((at.clone(), root.began(at)?));
        }
        let outcome = (|| -> io::Result<Restoring> {
            let chosen = match to {
                Target::Time(t) => began
                    .iter()
                    .filter(|(_, b)| b.is_some_and(|b| b <= t))
                    .max_by_key(|(at, b)| (*b, at.n)),
                _ => began
                    .iter()
                    .filter(|(_, b)| b.is_some())
                    .max_by_key(|(at, _)| at.n),
            };
            let Some((at, _)) = chosen else {
                return Ok(match to {
                    Target::Time(_) => Restoring::NotYet,
                    _ => Restoring::Failed("no line of it began".into()),
                });
            };
            let line = root
                .open_line(at)?
                .ok_or_else(|| damaged(&at.label, "holds no line"))?;
            match to {
                Target::Time(t) => {
                    if let Some(gone) = away_at(&line, t)? {
                        return Ok(Restoring::Gone(gone));
                    }
                    let view = View::read(&line)?;
                    if let Some(first) = oldest_image(&line, &view)? {
                        if first > t {
                            return Ok(Restoring::LetGo(first));
                        }
                    }
                }
                _ => {
                    if let (Word::Gone, _) = last_word(&line)? {
                        let listed = standing(&notes(&line)?);
                        let at_ms = match listed.last() {
                            Some(&(n, g)) => read_note(&line, n, g)?.map_or(0, |n| n.at),
                            None => 0,
                        };
                        return Ok(Restoring::Gone(at_ms));
                    }
                }
            }
            Ok(restore_line(root, at, &file, to, &scratch.join(&at.label)))
        })();
        done.push((
            tenant,
            outcome.unwrap_or_else(|e| Restoring::Failed(e.to_string())),
        ));
    }
    Ok(done)
}

/// One line verified as a restore reads it: the objects from its oldest
/// image to its end fetched into `scratch`, each held to its size and
/// range, and the directory's verify run on them.
pub fn verify_line(line: &Line, scratch: &Path) -> io::Result<Verified> {
    let view = View::read(line)?;
    let Some(oldest) = oldest_image(line, &view)? else {
        return Err(io::Error::other("the line holds no image to start from"));
    };
    let sel = read::select(line, &view, Target::Time(oldest))?;
    let _ = std::fs::remove_dir_all(scratch);
    let done = (|| {
        read::fetch(line, &sel, scratch)?;
        read::scratch_archive(line, scratch)?.verify()
    })();
    let _ = std::fs::remove_dir_all(scratch);
    done
}

/// Every line of the root verified ([`verify_line`]), by label: a record
/// whose line never began -- an ended generation's landing late, or a
/// crash between the record and the image -- passed over, as every reader
/// passes it over, for it is no line.
pub fn verify_all(root: &Root, scratch: &Path) -> io::Result<Vec<(String, io::Result<Verified>)>> {
    let mut out = Vec::new();
    for at in root.lines()?.into_values().flatten() {
        let v = match root.began(&at) {
            Ok(None) => continue,
            Ok(Some(_)) => match root.open_line(&at) {
                Ok(Some(line)) => verify_line(&line, &scratch.join(&at.label)),
                Ok(None) => Err(io::Error::other(
                    "its `began` is there and its `fennec-line` is not",
                )),
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        };
        out.push((at.label, v));
    }
    Ok(out)
}

/// What [`prune_all`] let go of.
#[derive(Debug, Default)]
pub struct PrunedRoot {
    /// Each line's, by label.
    pub lines: Vec<(String, io::Result<prune::Pruned>)>,
    /// The root's own: the slots of its ended generations.
    pub root: prune::Pruned,
    pub manifests: usize,
}

/// Every line let go of under `keep_ms` ([`prune::prune`]), the root's
/// ended generations' slots, and every manifest but the newest ended
/// generation's. Never a line record, a `fennec-line`, a `.start`, a
/// claim or `began`.
pub fn prune_all(root: &Root, keep_ms: u64, now_ms: u64) -> io::Result<PrunedRoot> {
    let mut out = PrunedRoot::default();
    for at in root.lines()?.into_values().flatten() {
        let p = match root.open_line(&at) {
            Ok(Some(line)) => prune::prune(&line, keep_ms, now_ms),
            Ok(None) => continue,
            Err(e) => Err(e),
        };
        out.lines.push((at.label, p));
    }
    out.root = prune::prune(&root.line, keep_ms, now_ms)?;
    let view = View::read(&root.line)?;
    let newest_ended = view.gens.keys().rev().find(|&&g| view.ended(g)).copied();
    let mut gone = Vec::new();
    root.objects.list(ENDS, "", &mut |k, _| {
        if let Some(RootKey::Ends(g)) = RootKey::parse(k) {
            if newest_ended.is_some_and(|n| g < n) {
                gone.push(k.to_string());
            }
        }
        true
    })?;
    for k in &gone {
        root.objects.delete(k)?;
    }
    out.manifests = gone.len();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bucket_line::names::{HISTORY_MOST, TIME_MOST};
    use fennec_http::objects::Order;

    /// Every key a root and its lines write, of every form at its numbers'
    /// bounds -- the root's record, fence and manifests, line records,
    /// tenants named as the root's own words and as each other's
    /// beginnings, later lines, notes -- none a proper prefix of another,
    /// so R2 lists a root in byte order. Mutations: the root's record at
    /// `fennec-line`, a line record without its number, a manifest without
    /// its generation.
    #[test]
    fn no_root_key_is_a_proper_prefix_of_another() {
        let gens = [1, NUMBER_MOST];
        let tenants = [
            "a",
            "a-eu",
            "a_1",
            "a2",
            "acme",
            "acme-eu",
            "gen",
            "lease",
            "lines",
            "node",
            "ends",
            "fennec-line",
            "began",
            "presence",
            "z",
            "0",
            "9",
            "_",
            "-",
        ];
        let mut keys = vec![
            ROOT_LINE.to_string(),
            RootKey::Probe(0).key(),
            RootKey::Probe(u64::MAX).key(),
        ];
        for g in gens {
            for n in [Name::Claim(g), Name::Want(g), Name::Start(g), Name::End(g)] {
                keys.push(RootKey::Root(n).key());
            }
            for n in [1, NUMBER_MOST] {
                keys.push(RootKey::Root(Name::Slot { gen: g, n }).key());
            }
            keys.push(RootKey::Ends(g).key());
        }
        for t in tenants {
            for n in [1, 2, LINE_MOST] {
                keys.push(
                    RootKey::Record {
                        tenant: t.into(),
                        n,
                    }
                    .key(),
                );
                let mut names = vec![Name::Line, Name::Began];
                for g in gens {
                    names.extend([Name::Start(g), Name::End(g)]);
                    for h in [1, HISTORY_MOST] {
                        names.push(Name::History { gen: g, n: h });
                    }
                    for p in [1, NUMBER_MOST] {
                        names.push(Name::Presence { n: p, gen: g });
                    }
                    for seq in [0, u64::MAX] {
                        names.push(Name::Image {
                            seq,
                            time: TIME_MOST,
                            gen: g,
                        });
                    }
                    for first in [1, u64::MAX] {
                        names.push(Name::Segment { first, gen: g });
                        names.push(Name::Rollup {
                            first,
                            last: u64::MAX,
                            gen: g,
                        });
                    }
                }
                for name in names {
                    let k = RootKey::Tenant {
                        tenant: t.into(),
                        n,
                        name,
                    };
                    assert_eq!(RootKey::parse(&k.key()), Some(k.clone()), "{}", k.key());
                    keys.push(k.key());
                }
            }
        }
        for k in &keys {
            assert!(RootKey::parse(k).is_some(), "{k} names nothing of a root");
        }
        for a in &keys {
            for b in &keys {
                assert!(
                    a == b || !b.starts_with(a.as_str()),
                    "{a} is a proper prefix of {b}"
                );
            }
        }
        let mut bytes = keys.clone();
        bytes.sort();
        let mut r2 = keys;
        r2.sort_by(|a, b| Order::R2.cmp(a, b));
        assert_eq!(r2, bytes);
        // The layouts refused, by R2's order: a record without its number,
        // the root's record at the root, a manifest without its number.
        for pair in [
            [".node/lines/acme", ".node/lines/acme.000002"],
            ["fennec-line", "fennec-line/fennec-line"],
            [".node/ends", ".node/ends/0000000001"],
        ] {
            let mut r2 = pair.to_vec();
            r2.sort_by(|a, b| Order::R2.cmp(a, b));
            assert_ne!(r2, pair.to_vec(), "{pair:?}");
        }
    }

    #[test]
    fn a_key_out_of_a_roots_shape_names_nothing() {
        for key in [
            ".node/lines/acme",
            ".node/lines/acme.000000",
            ".node/lines/acme.1",
            ".node/lines/Acme.000001",
            ".node/lines/con.000001",
            ".node/ends/0000000000",
            ".node/ends/1",
            ".node/image-00000000000000000001-0000000000001.g0000000001.fennec",
            ".node/presence-0000000001.g0000000001",
            ".probe-0123",
            ".probe-0123456789ABCDEF",
            "acme.000001/fennec-line",
            "acme.1/fennec-line",
            "acme.0000002/fennec-line",
            "con/fennec-line",
            "Acme/fennec-line",
            "acme/gen/0000000001.claim",
            "acme/gen/0000000001.want",
            "acme/lease/0000000001/9999999998",
            "acme/x",
            "acme",
            "/fennec-line",
            "",
        ] {
            assert_eq!(RootKey::parse(key), None, "{key}");
        }
        assert_eq!(parse_label("acme.000002"), Some(("acme".into(), 2)));
        assert_eq!(parse_label("acme"), Some(("acme".into(), 1)));
        assert_eq!(label("acme", 1), "acme");
        assert_eq!(label("acme", 12), "acme.000012");
    }

    #[test]
    fn a_note_of_an_ended_generation_after_a_later_ones_is_passed_over() {
        assert_eq!(standing(&[(1, 1), (2, 2), (3, 1)]), [(1, 1), (2, 2)]);
        assert_eq!(standing(&[(5, 1), (5, 2), (6, 1)]), [(5, 1), (5, 2)]);
        assert_eq!(standing(&[(1, 3), (2, 3)]), [(1, 3), (2, 3)]);
        assert!(standing(&[]).is_empty());
    }
}
