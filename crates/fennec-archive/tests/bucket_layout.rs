//! A line in a bucket and a node's root, held by their layout rather than
//! by a round trip (docs/design/compatibility.md, rows *A line in a
//! bucket* and *A node's root in a bucket*): a round trip cannot see a key
//! or a record's field renamed on both the writing and the reading side.
//!
//! Two halves. The writing side: a scripted line -- three generations, a
//! handover asked for and a silent takeover, a passed-over holder's late
//! put after the next generation began -- and a scripted node's root --
//! two generations, four lines of three tenants, the presence notes, a
//! manifest whose lines say each word a tenant's last note may -- each
//! plain and sealed, written into the stand-in store by
//! the calls the archivers make, every key and record listed and held to
//! `tests/bucket_layout.golden` (`make bucket-layout-golden` writes it
//! again; a change to it that is not an addition is a break). The reading
//! side: `tests/bucket-v1/`, those four stores as this tree wrote them
//! before 1.0, read by every later build -- verified, restored to the end
//! and to moments, a root's every line's record and every generation's
//! manifest read, answering as `answers` says -- and never written again.
//!
//! The fence's records are put as the fence puts them (`fence::take` of a
//! `Name`'s key and the record's encoding), each form once, not by its
//! threads, whose renewals the clock numbers; the `.end` as its holder
//! puts it (`writer::put_record`), `after` and a later generation's start
//! read off the line as a holder reads them (`View::below`,
//! `read::line_end`). Ids are given, and every time is the script's clock,
//! 2100-01-01 on: an image is named by the latest write's time, never
//! before the clock's, so no name moves with the machine's.

use fennec_archive::archive::Target;
use fennec_archive::bucket_line::fence;
use fennec_archive::bucket_line::mem::MemObjects;
use fennec_archive::bucket_line::names::Name;
use fennec_archive::bucket_line::read::{self, View};
use fennec_archive::bucket_line::records::{
    Claim, End, Ended, Ends, Id, Kind, Note, Slot, Start, TenantLine, Want, Word,
};
use fennec_archive::bucket_line::root::{self, LineAt, Root};
use fennec_archive::bucket_line::writer::{put_record, LineWriter};
use fennec_archive::bucket_line::{Judged, Line};
use fennec_archive::node_archive::bucket::host_with_node;
use fennec_archive::node_archive::Restoring;
use fennec_archive::seal::{self, Key, Role};
use fennec_core::history::History;
use fennec_http::crypto::given_randomness;
use fennec_http::objects::Objects;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The script's clock: 2100-01-01T00:00:00Z, past any machine's.
const T0: u64 = 4_102_444_800_000;
/// What a lease claims, the server's 30 s.
const LEASE_MS: u64 = 30_000;
/// The version a claim names.
const VERSION: &str = "1.0.0";
/// The sealed stores' key.
const KEY_HEX: &str = "5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a";
/// The longest a create is sent again for.
const WITHIN: Duration = Duration::from_secs(20);
/// The history every database of the script is on: forked from the root
/// at change 0, as a primary's first replica forks it.
const HISTORY: u64 = 0x0123_4567_89ab_cdef;
/// The history of `beta`'s copy on the node once it no longer led from
/// its first line.
const DIVERGED: u64 = 0xfedc_ba98_7654_3210;
/// The fixture's four stores, each beside its name.
const STORES: [(&str, bool); 4] = [
    ("line", false),
    ("line-sealed", true),
    ("root", false),
    ("root-sealed", true),
];

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn key() -> Key {
    Key::from_hex(KEY_HEX).unwrap()
}

fn holder(b: u8) -> Id {
    [b; 16]
}

/// The records a database appends: what its stream would send.
#[derive(Clone, Default)]
struct Tap(Arc<Mutex<Vec<Vec<u8>>>>);

impl fennec_core::engine::Sink for Tap {
    fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> fennec_core::error::Result<()> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
        Ok(())
    }
}

/// A database in memory on [`HISTORY`], its writes' records taken as they
/// come.
struct Source {
    db: fennec_core::engine::Database,
    tap: Tap,
}

impl Source {
    fn new(sql: &[&str]) -> Source {
        Source::on(HISTORY, sql)
    }

    fn on(history: u64, sql: &[&str]) -> Source {
        let tap = Tap::default();
        let mut db = fennec_core::engine::Database::new();
        db.set_sink(Box::new(tap.clone()));
        db.fork(history).unwrap();
        let mut s = Source { db, tap };
        for q in sql {
            s.run(q);
        }
        s
    }

    fn run(&mut self, sql: &str) -> Vec<u8> {
        self.db
            .execute(&fennec_ql::parse_one(sql).unwrap())
            .unwrap_or_else(|e| panic!("{sql}: {e}"));
        self.tap.0.lock().unwrap().pop().expect("a record")
    }

    fn at(&self) -> u64 {
        self.db.change_seq()
    }

    fn history(&self) -> History {
        self.db.history().clone()
    }
}

/// An image of `src` put, the stream going on after it.
fn put_image(w: &mut LineWriter, src: &Source) {
    let bytes = src.db.snapshot();
    w.images()
        .image(src.at(), bytes.len() as u64, &mut |out| {
            out.write_all(&bytes)
        })
        .unwrap();
    w.imaged(src.at()).unwrap();
}

/// A write of `src` put by `w` as one segment, at `time`.
fn put(w: &mut LineWriter, src: &mut Source, sql: &str, time: u64) {
    let first = src.at() + 1;
    let record = src.run(sql);
    w.segment(first, &[time], &record).unwrap();
}

/// A fence's key created as the fence creates it.
fn take(objects: &dyn Objects, name: Name, body: Vec<u8>) {
    assert_eq!(
        fence::take(objects, &name.key(), &body, WITHIN),
        Judged::Won,
        "{}",
        name.key()
    );
}

fn claim(line: &Line, gen: u64, holder: Id, kind: Kind, host: &str) {
    let body = Claim {
        holder,
        kind,
        host: host.into(),
        lease_ms: LEASE_MS,
        version: VERSION.into(),
    }
    .encode();
    take(&*line.objects, Name::Claim(gen), body);
}

/// What a holder of `gen` reads after its claim: the line's end, its time
/// and the head of the chain below it, which its `.start` names `after`.
fn read_after_claim(line: &Line, gen: u64) -> (u64, u64, u64) {
    let below = View::read(line).unwrap().below(gen);
    let (end, time) = read::line_end(line, &below).unwrap();
    (end, time, below.head().unwrap_or(0))
}

/// One database's line, three generations: a server's first, handed over
/// when an archiver asked; the archiver's, passed over silent; a server's
/// that took the line, after which the archiver's late put landed.
fn script_line(objects: Arc<dyn Objects>, key: Option<Key>) {
    let line = Arc::new(given_randomness([0x0a; 32], || {
        Line::open_or_make(objects, key, T0).unwrap()
    }));
    let o = &*line.objects;
    let mut src = Source::new(&["create collection notes (n int)", "put notes {n: 1}"]);

    // Generation 1: the line's first, a server's.
    claim(&line, 1, holder(0xa1), Kind::Server, "server-a");
    let (end, _, after) = read_after_claim(&line, 1);
    assert_eq!((end, after), (0, 0));
    // An empty line's end has no time: the holder's clock is the script's.
    let start = Start {
        change: end,
        time: T0,
        history: src.history().current(),
        after,
    };
    let mut w1 = LineWriter::begin(Arc::clone(&line), 1, start, &src.history()).unwrap();
    put_image(&mut w1, &src);
    put(&mut w1, &mut src, "put notes {n: 3}", T0 + 1000);
    put(&mut w1, &mut src, "put notes {n: 4}", T0 + 2000);
    w1.roll().unwrap();
    put(&mut w1, &mut src, "put notes {n: 5}", T0 + 3000);
    w1.flush().unwrap();
    take(
        o,
        Name::Slot { gen: 1, n: 1 },
        Slot {
            holder: holder(0xa1),
            taken_for: None,
        }
        .encode(),
    );
    // An archiver starting asks the holder to hand over; it puts its end.
    take(o, Name::Want(1), Want { by: holder(0xb2) }.encode());
    let e = End {
        change: src.at(),
        time: T0 + 3000,
    };
    put_record(&line, Name::End(1), 1, &e.encode()).unwrap();

    // Generation 2: the archiver's, after the handover.
    claim(&line, 2, holder(0xb2), Kind::Archiver, "archiver-b");
    let (end, time, after) = read_after_claim(&line, 2);
    assert_eq!((end, time, after), (5, T0 + 3000, 1));
    let start = Start {
        change: end,
        time,
        history: HISTORY,
        after,
    };
    let mut w2 = LineWriter::begin(Arc::clone(&line), 2, start, &src.history()).unwrap();
    put(&mut w2, &mut src, "put notes {n: 6}", T0 + 4000);
    w2.flush().unwrap();
    // Its database's next write, which it puts only after the line moved
    // on without it.
    let mut late = Source::new(&[
        "create collection notes (n int)",
        "put notes {n: 1}",
        "put notes {n: 3}",
        "put notes {n: 4}",
        "put notes {n: 5}",
        "put notes {n: 6}",
    ]);
    assert_eq!(late.at(), src.at());
    let late_record = late.run("put notes {n: 7}");

    // Generation 3: a server's, the archiver silent past 1.1 leases: the
    // slot after the newest it saw, taken for 3, ends 2.
    take(
        o,
        Name::Slot { gen: 2, n: 1 },
        Slot {
            holder: holder(0xc3),
            taken_for: Some(3),
        }
        .encode(),
    );
    claim(&line, 3, holder(0xc3), Kind::Server, "server-c");
    let (end, time, after) = read_after_claim(&line, 3);
    assert_eq!((end, time, after), (6, T0 + 4000, 2));
    let start = Start {
        change: end,
        time,
        history: HISTORY,
        after,
    };
    let mut w3 = LineWriter::begin(Arc::clone(&line), 3, start, &src.history()).unwrap();
    // The passed-over archiver's late put: past where 3 began, read by no
    // one.
    w2.segment(7, &[T0 + 5000], &late_record).unwrap();
    w2.flush().unwrap();
    put(&mut w3, &mut src, "put notes {n: 70}", T0 + 6000);
    put_image(&mut w3, &src);
    put(&mut w3, &mut src, "put notes {n: 8}", T0 + 7000);
    w3.flush().unwrap();
    let e = End {
        change: src.at(),
        time: T0 + 7000,
    };
    put_record(&line, Name::End(3), 3, &e.encode()).unwrap();
}

/// A tenant's line under the root, begun by generation `gen` of it.
struct Tenant {
    at: LineAt,
    line: Arc<Line>,
    w: LineWriter,
    src: Source,
}

/// `tenant`'s `n`-th line, made at `made` by generation `gen` of `root`
/// and begun with an image of `src`.
fn begin_tenant(
    root: &Root,
    gen: u64,
    (tenant, n): (&str, u64),
    made: u64,
    id: u8,
    src: Source,
) -> Tenant {
    let rec = TenantLine {
        tenant: tenant.into(),
        made,
        gen,
        history: src.history().current(),
    };
    assert!(matches!(
        root.put_record(n, &rec).unwrap(),
        fennec_http::objects::Created::Created
    ));
    let at = LineAt {
        tenant: tenant.into(),
        n,
        label: root::label(tenant, n),
    };
    let line = Arc::new(given_randomness([id; 32], || {
        root.make_line(&at, made).unwrap()
    }));
    let start = Start {
        change: 0,
        time: made,
        history: src.history().current(),
        after: 0,
    };
    let mut w = LineWriter::begin_in_root(Arc::clone(&line), gen, start, &src.history()).unwrap();
    put_image(&mut w, &src);
    Tenant { at, line, w, src }
}

/// A node's root, two generations of its archiver: the first holds
/// `acme`'s line -- the node said it gone, then back -- `beta`'s and
/// `beta`'s second, begun once its copy no longer led from its first,
/// and `gamma`'s, which the node said gone, and stops clean, its manifest
/// -- `back`, `none` and `gone` its lines' words -- before its end; the
/// second goes on with `acme`'s line.
fn script_root(objects: Arc<dyn Objects>, key: Option<Key>) {
    let root = given_randomness([0x0b; 32], || Root::open_or_make(objects, key, T0).unwrap());
    let node = "http://127.0.0.1:7000";

    // Generation 1 of the root, the first.
    claim(
        &root.line,
        1,
        holder(0xd1),
        Kind::Archiver,
        &host_with_node("archiver-1", node),
    );
    let (_, _, after) = read_after_claim(&root.line, 1);
    let start = Start {
        change: 0,
        time: T0,
        history: 0,
        after,
    };
    put_record(&root.line, Name::Start(1), 1, &start.encode()).unwrap();

    let mut acme = begin_tenant(
        &root,
        1,
        ("acme", 1),
        T0,
        0x1a,
        Source::new(&["create collection notes (n int)", "put notes {n: 1}"]),
    );
    put(&mut acme.w, &mut acme.src, "put notes {n: 2}", T0 + 1000);
    put(&mut acme.w, &mut acme.src, "put notes {n: 3}", T0 + 2000);
    acme.w.roll().unwrap();
    let gone = Note {
        gone: true,
        at: T0 + 2500,
    };
    let back = Note {
        gone: false,
        at: T0 + 2600,
    };
    root::put_note(&acme.line, 1, 1, gone).unwrap();
    root::put_note(&acme.line, 2, 1, back).unwrap();
    put(&mut acme.w, &mut acme.src, "put notes {n: 4}", T0 + 3000);
    acme.w.flush().unwrap();

    let mut beta = begin_tenant(
        &root,
        1,
        ("beta", 1),
        T0,
        0x1b,
        Source::new(&["create collection notes (n int)", "put notes {n: 10}"]),
    );
    put(&mut beta.w, &mut beta.src, "put notes {n: 11}", T0 + 1500);
    beta.w.flush().unwrap();
    // `beta` restored to an earlier moment on the node: its copy no longer
    // leads from its line, and its second begins.
    let mut beta2 = begin_tenant(
        &root,
        1,
        ("beta", 2),
        T0 + 3500,
        0x1c,
        Source::on(
            DIVERGED,
            &["create collection notes (n int)", "put notes {n: 20}"],
        ),
    );
    put(&mut beta2.w, &mut beta2.src, "put notes {n: 21}", T0 + 4000);
    beta2.w.flush().unwrap();
    // `gamma`, said gone before the stop and never back: the manifest's
    // line for it says `gone`.
    let mut gamma = begin_tenant(
        &root,
        1,
        ("gamma", 1),
        T0,
        0x1d,
        Source::new(&["create collection notes (n int)", "put notes {n: 30}"]),
    );
    put(&mut gamma.w, &mut gamma.src, "put notes {n: 31}", T0 + 2200);
    gamma.w.flush().unwrap();
    let gone = Note {
        gone: true,
        at: T0 + 4500,
    };
    root::put_note(&gamma.line, 1, 1, gone).unwrap();

    // A clean stop: each line's end, the manifest, then the root's end.
    let mut lines = Vec::new();
    for (t, word, note, time) in [
        (&acme, Word::Back, 2, T0 + 3000),
        (&beta2, Word::None, 0, T0 + 4000),
        (&gamma, Word::Gone, 1, T0 + 2200),
    ] {
        let e = End {
            change: t.src.at(),
            time,
        };
        put_record(&t.line, Name::End(1), 1, &e.encode()).unwrap();
        lines.push(Ended {
            tenant: t.at.tenant.clone(),
            n: t.at.n,
            end: t.src.at(),
            time,
            image: true,
            head: 1,
            note,
            word,
            history: t.src.history().encode(),
        });
    }
    let e = End {
        change: beta.src.at(),
        time: T0 + 1500,
    };
    put_record(&beta.line, Name::End(1), 1, &e.encode()).unwrap();
    root.put_ends(1, &Ends { lines }).unwrap();
    put_record(
        &root.line,
        Name::End(1),
        1,
        &End {
            change: 0,
            time: T0 + 5000,
        }
        .encode(),
    )
    .unwrap();

    // Generation 2 of the root, after the clean stop: it renews once and
    // goes on with `acme`'s line.
    claim(
        &root.line,
        2,
        holder(0xd2),
        Kind::Archiver,
        &host_with_node("archiver-2", node),
    );
    let (_, _, after) = read_after_claim(&root.line, 2);
    assert_eq!(after, 1);
    let start = Start {
        change: 0,
        time: T0 + 5000,
        history: 0,
        after,
    };
    put_record(&root.line, Name::Start(2), 2, &start.encode()).unwrap();
    take(
        &*root.line.objects,
        Name::Slot { gen: 2, n: 1 },
        Slot {
            holder: holder(0xd2),
            taken_for: None,
        }
        .encode(),
    );
    let (end, time, after) = read_after_claim(&acme.line, 2);
    assert_eq!((end, time, after), (5, T0 + 3000, 1));
    let start = Start {
        change: end,
        time,
        history: HISTORY,
        after,
    };
    let mut w =
        LineWriter::begin_in_root(Arc::clone(&acme.line), 2, start, &acme.src.history()).unwrap();
    put(&mut w, &mut acme.src, "put notes {n: 5}", T0 + 6000);
    w.flush().unwrap();
}

/// A store written by its script.
fn scripted(name: &str, sealed: bool) -> MemObjects {
    let m = MemObjects::new();
    let key = sealed.then(key);
    match name.starts_with("root") {
        true => script_root(m.client(), key),
        false => script_line(m.client(), key),
    }
    m
}

/// A seal's role by the byte its head holds: a role a later build adds
/// fails to build here until the golden names it.
fn role(r: Role) -> &'static str {
    match r {
        Role::Segment => "segment (1)",
        Role::Image => "image (2)",
        Role::History => "history (3)",
        Role::Presence => "presence (4)",
        Role::Backup => "backup (5)",
    }
}

/// A manifest's word, as its record spells it.
fn word(w: Word) -> &'static str {
    match w {
        Word::None => "none",
        Word::Gone => "gone",
        Word::Back => "back",
    }
}

/// Where a restore is asked to stop, as `answers` says it.
fn target(t: Target) -> String {
    match t {
        Target::End => "the end".into(),
        Target::Time(ms) => format!("time {ms}"),
        Target::Change(c) => format!("change {c}"),
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

/// What an object holds, as the golden says it: a record's text line by
/// line, an image's or a segment's magic, other bytes in hex.
fn body(out: &mut String, b: &[u8]) {
    let text = b.ends_with(b"\n") && b.iter().all(|&c| c == b'\n' || (b' '..=b'~').contains(&c));
    if b.starts_with(b"FENECDB\x01") {
        out.push_str("    a database's image: FENECDB\\x01\n");
    } else if b.starts_with(b"FENECLG\x01") {
        out.push_str("    an archive's writes: FENECLG\\x01\n");
    } else if text {
        for l in std::str::from_utf8(b).unwrap().lines() {
            let _ = writeln!(out, "    {l}");
        }
    } else {
        let _ = writeln!(out, "    bytes {}", hex(b));
    }
}

/// Every key of `m` in byte order, each object as [`body`] says it -- a
/// sealed one opened with `key`, what its seal binds it to first.
fn layout(m: &MemObjects, key: Option<&Key>) -> String {
    let mut out = String::new();
    for k in m.keys() {
        let bytes = m.bytes(&k).unwrap();
        let _ = writeln!(out, "{k}");
        let plain = match key {
            Some(key) if bytes.starts_with(b"FENECSL") => {
                // Sealed whole, or -- a rollup -- its segments' frames
                // appended one after another.
                let (how, plain, bound) = match seal::open_whole(key, &bytes) {
                    Ok((plain, bound)) => ("whole", plain, bound),
                    Err(_) => {
                        let a = seal::open_appended(key, &bytes)
                            .unwrap_or_else(|e| panic!("{k}: does not open: {e}"));
                        assert_eq!(a.end, bytes.len(), "{k}: a frame cut short");
                        ("appended", a.plain, a.binding)
                    }
                };
                let b = bound.unwrap_or_else(|| panic!("{k}: sealed bound to nothing"));
                let _ = writeln!(
                    out,
                    "    sealed {how} as {}, archive {}, change {}, time {}, began {}, tenant `{}`",
                    role(b.role),
                    hex(&b.archive),
                    b.change,
                    b.time,
                    b.began,
                    b.tenant
                );
                plain
            }
            _ => bytes,
        };
        body(&mut out, &plain);
    }
    out
}

const GOLDEN_HEAD: &str = "\
# The keys and records a scripted line and a scripted node's root write
# (crates/fennec-archive/tests/bucket_layout.rs), each plain and sealed:
# every key in byte order, a record's text, an image's or a segment's
# magic, a history's bytes, and what a sealed object's seal binds it to.
# Written again by `make bucket-layout-golden`; a line of it changed or
# gone is a break of a frozen surface (docs/design/compatibility.md).
";

fn golden_text() -> String {
    let mut out = String::from(GOLDEN_HEAD);
    for (name, sealed) in STORES {
        let m = scripted(name, sealed);
        let _ = writeln!(out, "\n## {name}\n");
        let k = key();
        out.push_str(&layout(&m, sealed.then_some(&k)));
    }
    out
}

fn writing() -> bool {
    std::env::var("FENNEC_BUCKET_LAYOUT").is_ok_and(|v| v == "write")
}

/// The fixture's directory.
fn fixture() -> PathBuf {
    here().join("bucket-v1")
}

/// The keys of `m` written under `dir`, a file a key.
fn dump(m: &MemObjects, dir: &Path) {
    for k in m.keys() {
        let path = dir.join(&k);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, m.bytes(&k).unwrap()).unwrap();
    }
}

/// The files under `dir` as a store: each its path's key.
fn load(dir: &Path) -> MemObjects {
    fn walk(m: &MemObjects, base: &Path, at: &Path) {
        for e in std::fs::read_dir(at).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                walk(m, base, &path);
                continue;
            }
            let rel = path.strip_prefix(base).unwrap();
            let key: Vec<String> = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            m.put_raw(&key.join("/"), &std::fs::read(&path).unwrap());
        }
    }
    let m = MemObjects::new();
    walk(&m, dir, dir);
    m
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let d = std::env::temp_dir().join(format!(
            "fennec-bucket-layout-{tag}-{}-{:08x}",
            std::process::id(),
            fennec_http::crypto::id_u64() as u32
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Scratch(d)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The `n` of every row of `notes` in the file at `path`, ascending.
fn notes(path: &Path) -> Vec<i64> {
    let db = fennec_core::fs::open_read_only(path).unwrap();
    let r = db
        .query(&fennec_ql::parse_one("get notes").unwrap(), &[])
        .unwrap();
    let mut ns: Vec<i64> = r
        .rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| match &r.values[1] {
            fennec_core::prelude::Value::Int(n) => *n,
            v => panic!("{v:?}"),
        })
        .collect();
    ns.sort();
    ns
}

fn verified(v: &fennec_archive::archive::Verified) -> String {
    format!(
        "images {}, segments {}, first {} at {}, last {} at {:?}, torn {}, gaps {:?}, tenant {:?}",
        v.images, v.segments, v.first, v.from, v.last, v.to, v.torn, v.gaps, v.tenant
    )
}

/// The moments a restore of the fixture is asked for: before the first
/// image, at it, inside each generation and past the late put.
const MOMENTS: [u64; 8] = [
    T0 - 1,
    T0,
    T0 + 2000,
    T0 + 2550,
    T0 + 3000,
    T0 + 5000,
    T0 + 6000,
    T0 + 7000,
];

/// What this build reads of a store, as `answers` holds it: each line
/// verified, and restored to its end and to each of [`MOMENTS`] -- the
/// change it stands at and its rows, or the refusal; a root's every
/// generation's manifest and every line's record besides, each field.
fn answers(m: &MemObjects, name: &str, key: Option<Key>) -> String {
    let scratch = Scratch::new(name);
    let mut out = String::new();
    let targets: Vec<Target> = std::iter::once(Target::End)
        .chain(MOMENTS.iter().map(|&t| Target::Time(t)))
        .collect();
    if name.starts_with("root") {
        let root = Root::open(m.client(), key).unwrap().expect("a node's root");
        match root::verify_all(&root, &scratch.0.join("verify")) {
            Ok(all) => {
                for (label, v) in all {
                    let said = v.map_or_else(|_| "refused".to_string(), |v| verified(&v));
                    let _ = writeln!(out, "verify {label}: {said}");
                }
            }
            Err(_) => out.push_str("verify: refused\n"),
        }
        // Each generation's manifest, as a takeover reads it, and each
        // line's record: the fields a later build reads, one by one, so a
        // field it adds moves no answer.
        let newest = View::read(&root.line).unwrap().newest().unwrap_or(0);
        for g in 1..=newest {
            match root.ends(g) {
                Ok(Some(ends)) => {
                    for e in &ends.lines {
                        let _ = writeln!(
                            out,
                            "manifest {g}: `{}` line {}, end {} at {}, image {}, head {}, note {} \
                             {}, history {}",
                            e.tenant,
                            e.n,
                            e.end,
                            e.time,
                            e.image,
                            e.head,
                            e.note,
                            word(e.word),
                            hex(&e.history)
                        );
                    }
                }
                Ok(None) => {
                    let _ = writeln!(out, "manifest {g}: none");
                }
                Err(_) => {
                    let _ = writeln!(out, "manifest {g}: refused");
                }
            }
        }
        match root.lines() {
            Ok(lines) => {
                for (tenant, ats) in lines {
                    for at in ats {
                        let said = match root.record(&tenant, at.n) {
                            Ok(Some(r)) => format!(
                                "tenant `{}`, made {}, generation {}, history {:016x}",
                                r.tenant, r.made, r.gen, r.history
                            ),
                            Ok(None) => "none".to_string(),
                            Err(_) => "refused".to_string(),
                        };
                        let _ = writeln!(out, "record {}: {said}", at.label);
                    }
                }
            }
            Err(_) => out.push_str("lines: refused\n"),
        }
        for (k, to) in targets.iter().enumerate() {
            let dir = scratch.0.join(format!("to-{k}"));
            let Ok(done) = root::restore_all(&root, &dir, *to, &scratch.0.join(format!("s-{k}")))
            else {
                let _ = writeln!(out, "restore to {}: refused", target(*to));
                continue;
            };
            for (tenant, r) in done {
                // What each says, not in its words: a refusal's are no
                // part of the layout.
                let said = match &r {
                    Restoring::Restored(seq, label) => format!(
                        "change {seq} from {label}, notes {:?}",
                        notes(&dir.join(format!("{tenant}.fennec")))
                    ),
                    Restoring::Gone(at) => format!("gone since {at}"),
                    Restoring::NotYet => "not archived yet".to_string(),
                    Restoring::LetGo(oldest) => format!("let go of, the oldest image at {oldest}"),
                    Restoring::Failed(_) => "failed".to_string(),
                };
                let _ = writeln!(out, "restore to {} {tenant}: {said}", target(*to));
            }
        }
    } else {
        let line = Line::open(m.client(), key).unwrap().expect("a line");
        let v = root::verify_line(&line, &scratch.0.join("verify"));
        let said = v.map_or_else(|_| "refused".to_string(), |v| verified(&v));
        let _ = writeln!(out, "verify: {said}");
        for (k, to) in targets.iter().enumerate() {
            let file = scratch.0.join(format!("to-{k}.fennec"));
            let said = match read::restore(&line, &file, *to, &scratch.0.join(format!("s-{k}"))) {
                Ok(r) => format!(
                    "change {} from image {}, its last write at {:?}, notes {:?}",
                    r.seq,
                    r.image,
                    r.time,
                    notes(&file)
                ),
                Err(_) => "refused".to_string(),
            };
            let _ = writeln!(out, "restore to {}: {said}", target(*to));
        }
    }
    out
}

/// The keys and records the scripts write are the golden's: a key, a
/// record's field or a seal's binding renamed -- on both sides, which a
/// round trip passes -- moved or gone fails here. `FENNEC_BUCKET_LAYOUT=write`
/// writes the golden again, and the fixture where it is not there.
#[test]
fn a_line_and_a_root_write_the_golden_layout() {
    let golden = here().join("bucket_layout.golden");
    let made = golden_text();
    // The script's own layout twice: nothing in it moves with a run.
    assert_eq!(made, golden_text(), "the scripts wrote two layouts");
    if writing() {
        std::fs::write(&golden, &made).unwrap();
        // Each store of the fixture where it is not there: one written is
        // never written again.
        let dir = fixture();
        for (name, sealed) in STORES {
            if dir.join(name).exists() {
                continue;
            }
            let m = scripted(name, sealed);
            dump(&m, &dir.join(name));
            let said = answers(&m, name, sealed.then(key));
            std::fs::write(dir.join(format!("{name}.answers")), said).unwrap();
        }
        if !dir.join("key").exists() {
            std::fs::write(dir.join("key"), format!("{KEY_HEX}\n")).unwrap();
        }
        return;
    }
    let kept = std::fs::read_to_string(&golden).unwrap_or_default();
    if kept != made {
        let first = kept
            .lines()
            .zip(made.lines())
            .position(|(a, b)| a != b)
            .unwrap_or(kept.lines().count().min(made.lines().count()));
        panic!(
            "{}: the layout written differs from line {} on: was `{}`, is `{}` -- a key or a \
             record changed is a break; an addition is written by `make bucket-layout-golden`",
            golden.display(),
            first + 1,
            kept.lines().nth(first).unwrap_or("<the end>"),
            made.lines().nth(first).unwrap_or("<the end>"),
        );
    }
}

/// `tests/bucket-v1/`, a line and a node's root plain and sealed as this
/// tree wrote them before 1.0, is read by this build as it was then:
/// every line verified, every restore -- to the end, before the first
/// image, at it, inside each generation, at a moment the node said a
/// tenant gone, past a passed-over holder's late put -- standing at the
/// same change with the same rows, or refused alike. Never written again.
#[test]
fn every_later_build_reads_the_fixture_as_it_was_written() {
    let dir = fixture();
    let kept_key = std::fs::read_to_string(dir.join("key")).unwrap();
    let key = Key::from_hex(kept_key.trim()).unwrap();
    for (name, sealed) in STORES {
        let m = load(&dir.join(name));
        let want = std::fs::read_to_string(dir.join(format!("{name}.answers"))).unwrap();
        let got = answers(&m, name, sealed.then(|| key.clone()));
        assert_eq!(got, want, "{name}: read otherwise than it was written");
        if sealed {
            // Sealed, its lines open with its key alone.
            let other = Key::from_hex(&"a5".repeat(32)).unwrap();
            let scratch = Scratch::new("other");
            match name.starts_with("root") {
                true => {
                    let r = Root::open(m.client(), Some(other)).unwrap().unwrap();
                    let all = root::verify_all(&r, &scratch.0).unwrap();
                    assert!(!all.is_empty() && all.iter().all(|(_, v)| v.is_err()));
                }
                false => {
                    let line = Line::open(m.client(), Some(other)).unwrap().unwrap();
                    assert!(root::verify_line(&line, &scratch.0).is_err(), "{name}");
                }
            }
        }
    }
}
