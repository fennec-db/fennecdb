//! The bytes a row, pinned before 1.0 freezes the file format
//! (docs/design/storage.md#bytes-a-row): once a 1.x file only grows
//! (docs/design/compatibility.md), a byte a row can no longer be taken out
//! without a format change, so a fixed corpus's file is held here to its
//! exact length, the bytes each part of it takes, and a digest of it -- after
//! the writes, after a clean close and an open, and after `compact`.
//!
//! The corpus is the test's alone: documents from a seeded generator, the
//! engine's clock set (`set_clock`), written in blocks of a fixed size. What
//! else reaches the bytes is the format's and is the same everywhere but
//! for one machine's core count: a graph is linked in parallel into the
//! graph it would link in turn on two cores or more, while on one a batch
//! past 1 024 nodes links a node at a time into another graph, pinned beside
//! (`one_core`); the distance kernels give the scalar strips' bits on every
//! target, levels are drawn from a seeded generator, a claim counts in
//! pages of 4 096 bytes whatever the system's page is, and nothing here is
//! synced but where the test asks -- the claims move only with a completed
//! fsync.
//! What a platform does on its own is left out of the sequence: a drop
//! writes the closing mark only where every byte is durable, and Linux's
//! fsyncs the file as it lets its sync log go where macOS's and Windows' do
//! not, so the close syncs first, as `fennec_close` does, and every
//! platform writes the mark.
//!
//! A change that moves a length owes the new pins in the same pull request
//! and its reason in storage.md's table: a failure prints every pin as it
//! now stands, to be pasted over the old ones once the change is meant.

#![cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]

use fennec_core::prelude::*;
use std::path::{Path, PathBuf};

/// The engine's clock for every statement: nothing written may read the
/// machine's (a `@ttl` row's expiry is judged against it).
const NOW: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z

/// The main corpus: 10 000 documents of one shape, ten blocks of 1 000.
const ROWS: usize = 10_000;
const BLOCK: usize = 1_000;
const DIM: usize = 128;

const ITEMS: &str = "create collection items (
    sku text @hash,
    price int @sorted,
    body text @text,
    v vector<128> @hnsw(cosine, m=8, ef_construction=16)
)";

/// The kinds a 1.0 file may hold that `items` leaves out, in a second,
/// small collection: `@unique`, an index over several fields, `@geo`,
/// `sparse` under `@inverted`, `@ttl`, a `json` field, an `int8` index, an
/// `f16` vector, a `float`, `bytes`, `bool` and list field, a null, a text
/// collated, compared by its case fold and under `@text` beside a `@hash`,
/// and a field dropped -- with writes over and deletes, so the file holds
/// dead versions, `del` frames and a graph's tombstones before the compact.
/// What it leaves out, and why: docs/design/storage.md#bytes-a-row.
#[cfg(feature = "geo")]
const KINDS: &str = "create collection kinds (
    slug text @unique,
    org int,
    at timestamp,
    loc geo @geo,
    terms sparse<1000> @inverted,
    seen timestamp @ttl(1d),
    meta json,
    e vector<32> @hnsw(cosine, quant=int8),
    h vector<16, f16>,
    score float,
    blob bytes,
    flag bool,
    labels [text],
    title text collate tr nocase @hash @text,
    retired int,
    @sorted(org, at desc)
)";
#[cfg(feature = "geo")]
const KIND_ROWS: usize = 600;

/// splitmix64: the corpus's only source of numbers.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// A number in [-1, 1) an `f32` holds exactly: 24 bits over 2^23.
    fn unit(&mut self) -> f32 {
        ((self.next() >> 40) as i64 - (1 << 23)) as f32 / (1 << 23) as f32
    }

    fn vector(&mut self, dim: usize) -> Value {
        Value::Vector((0..dim).map(|_| self.unit()).collect())
    }
}

const WORDS: [&str; 48] = [
    "river", "stone", "light", "north", "garden", "silver", "market", "winter", "copper", "forest",
    "harbor", "window", "signal", "bridge", "candle", "meadow", "orbit", "pepper", "quiet",
    "rocket", "saddle", "timber", "velvet", "wander", "yellow", "anchor", "basket", "cotton",
    "desert", "engine", "falcon", "glacier", "hollow", "island", "jungle", "kettle", "lantern",
    "mirror", "nectar", "oyster", "pillow", "quartz", "ribbon", "summit", "tunnel", "umber",
    "violet", "walnut",
];

fn words(r: &mut Rng, from: u64, to: u64) -> String {
    let n = from + r.below(to - from + 1);
    let mut s = String::new();
    for i in 0..n {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(WORDS[r.below(WORDS.len() as u64) as usize]);
    }
    s
}

fn item(r: &mut Rng) -> Value {
    let sku = format!("sku-{:08x}", r.next() as u32);
    let price = 100 + r.below(99_900) as i64;
    let body = words(r, 6, 20);
    let v = r.vector(DIM);
    Value::Object(vec![
        ("body".into(), Value::Text(body)),
        ("price".into(), Value::Int(price)),
        ("sku".into(), Value::Text(sku)),
        ("v".into(), v),
    ])
}

#[cfg(feature = "geo")]
fn kind(r: &mut Rng, n: usize) -> Value {
    let day = 86_400_000;
    let mut terms: Vec<(u32, f32)> = Vec::new();
    for _ in 0..1 + r.below(12) {
        let at = r.below(1000) as u32;
        if !terms.iter().any(|(i, _)| *i == at) {
            terms.push((at, 0.25 + (r.below(64) as f32) / 16.0));
        }
    }
    terms.sort_by_key(|t| t.0);
    // A json value's members ascending by key, as `Value::Object` keeps
    // them.
    let tags = Value::List(vec![Value::Text(words(r, 1, 3))]);
    let meta = Value::Object(vec![
        ("n".into(), Value::Int(n as i64)),
        ("ok".into(), Value::Bool(r.below(2) == 0)),
        ("tags".into(), tags),
    ]);
    let lon = (r.below(360_000) as f64) / 1000.0 - 180.0;
    let lat = (r.below(180_000) as f64) / 1000.0 - 90.0;
    let mut blob = Vec::new();
    for _ in 0..r.below(9) {
        blob.push(r.next() as u8);
    }
    let labels = (0..1 + r.below(3))
        .map(|_| Value::Text(words(r, 1, 1)))
        .collect();
    // A quotient IEEE 754 rounds the same everywhere; every seventh row's
    // is a null.
    let score = Value::Float(r.below(1_000_000) as f64 / 1000.0);
    // The fields ascending by name, as `Value::Object` keeps them.
    Value::Object(vec![
        (
            "at".into(),
            Value::Timestamp(NOW - r.below(365) as i64 * day),
        ),
        ("blob".into(), Value::Bytes(blob)),
        ("e".into(), r.vector(32)),
        ("flag".into(), Value::Bool(r.below(2) == 0)),
        ("h".into(), r.vector(16)),
        ("labels".into(), Value::List(labels)),
        (
            "loc".into(),
            Value::List(vec![Value::Float(lon), Value::Float(lat)]),
        ),
        ("meta".into(), meta),
        ("org".into(), Value::Int(r.below(20) as i64)),
        ("retired".into(), Value::Int(r.below(1000) as i64)),
        (
            "score".into(),
            if n.is_multiple_of(7) {
                Value::Null
            } else {
                score
            },
        ),
        // An hour to a day ahead of the clock: no row expires under it.
        (
            "seen".into(),
            Value::Timestamp(NOW + 3_600_000 + r.below(80_000_000) as i64),
        ),
        (
            "slug".into(),
            Value::Text(format!("{}-{n}", words(r, 1, 2).replace(' ', "-"))),
        ),
        ("terms".into(), Value::Sparse(1000, terms)),
        ("title".into(), Value::Text(words(r, 2, 4))),
    ])
}

/// A row of `notes`, the collection a block writes beside `kinds`.
#[cfg(feature = "geo")]
fn note(r: &mut Rng, n: usize) -> Value {
    Value::Object(vec![
        ("body".into(), Value::Text(words(r, 3, 8))),
        ("n".into(), Value::Int(n as i64)),
    ])
}

fn exec(db: &mut Database, sql: &str, params: &[Value]) {
    db.execute_with(&fennec_ql::parse_one(sql).expect("parse"), params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A directory of the test's own, the file and whatever goes beside it.
fn tmp(tag: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("fennecdb-file-bytes-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("data.fennec")
}

fn gone(path: &Path) {
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// A clean close as the native library makes one (`fennec_close`): each
/// graph appended to the file's tail, the file synced, the database
/// dropped -- whose sink then marks every byte before it durable.
fn close(mut db: Database) {
    db.set_graph_saves(1, 3);
    let (_, durable) = db.save_graphs().expect("save the graphs");
    if let Some(d) = durable {
        d().expect("the graphs' durability");
    }
    db.sync().expect("sync");
    drop(db);
}

/// FNV-1a, 64 bits: a digest the test computes itself, in no crate.
fn digest(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// What holds a file's bytes: `count` of them (records, or a data record's
/// frames for the documents), their heads (`framing`), what they carry
/// (`body`) and their claims and checksums (`check`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    what: &'static str,
    count: u64,
    framing: u64,
    body: u64,
    check: u64,
}

/// A [`Part`], written on one line in the pins.
const fn part(what: &'static str, count: u64, framing: u64, body: u64, check: u64) -> Part {
    Part {
        what,
        count,
        framing,
        body,
        check,
    }
}

impl Part {
    fn bytes(&self) -> u64 {
        self.framing + self.body + self.check
    }
}

/// A file at one point: its length, its digest and its parts, as the
/// full build writes it on two cores or more. A build without the graph
/// (`vector`) writes the same file without the graph's records: `len` less
/// theirs, and `without_graph` its digest. On one core a batch past 1 024
/// nodes links a node at a time, each into the graph of every node before
/// it, and another graph comes of it (docs/design/storage.md#bytes-a-row):
/// where one does, `one_core` is that graph's record and the file's digest.
#[derive(Clone, Copy, Debug)]
struct Pin {
    len: u64,
    digest: u64,
    without_graph: u64,
    one_core: Option<(Part, u64)>,
    parts: &'static [Part],
}

/// Whether the engine links a batch here as on one core: `threads` in
/// fennec-core reads the same count (on Linux a container's quota and the
/// affinity mask among it), and nothing in a test binary asks it for one
/// thread (`one_thread` is the fuzzer's).
fn one_core() -> bool {
    std::thread::available_parallelism().map_or(1, |n| n.get()) < 2
}

fn uvarint(b: &[u8], at: &mut usize) -> u64 {
    let (mut v, mut shift) = (0u64, 0);
    loop {
        let byte = b[*at];
        *at += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte < 0x80 {
            return v;
        }
        shift += 7;
    }
}

/// The record kinds by their numbers (`REC_*` in engine.rs).
const NAMES: [&str; 15] = [
    "?",
    "schema",
    "drop",
    "data records",
    "graph",
    "index",
    "counter head",
    "id counter and frame index",
    "history",
    "block",
    "spill",
    "land",
    "fields",
    "statement",
    "closing mark",
];

/// `n` more of `what`, in the part of that name, pushed in the order a
/// file first holds each.
fn add(out: &mut Vec<Part>, what: &'static str, count: u64, framing: u64, body: u64, check: u64) {
    match out.iter_mut().find(|p| p.what == what) {
        Some(p) => {
            p.count += count;
            p.framing += framing;
            p.body += body;
            p.check += check;
        }
        None => out.push(Part {
            what,
            count,
            framing,
            body,
            check,
        }),
    }
}

/// The parts of a file, read here from the bytes as the format lays them
/// out, not through the engine: `[kind][collection][length][body]`, a
/// checked kind's claim (its width in the kind's bits 5 and 6) and CRC32C
/// inside the length, the change counter's head a fixed 17 bytes.
fn parts(file: &[u8]) -> Vec<Part> {
    let mut out = vec![part("signature", 1, 0, 8, 0)];
    assert_eq!(&file[..8], b"FENECDB\x01", "the signature");
    let mut at = 8;
    while at < file.len() {
        if file[at] == 6 {
            add(&mut out, "counter head", 1, 1, 16, 0);
            at += 17;
            continue;
        }
        record(file, &mut at, &mut out);
    }
    assert_eq!(at, file.len(), "a record runs past the file's end");
    out
}

/// The record at `at`, added to `out`: a data record's frames as the
/// documents, and a block's records -- unchecked, inside its own check --
/// each as its kind.
fn record(b: &[u8], at: &mut usize, out: &mut Vec<Part>) {
    let kind = b[*at];
    let from = *at;
    *at += 1;
    let _collection = uvarint(b, at);
    let len = uvarint(b, at) as usize;
    let head = (*at - from) as u64;
    let check = match kind & 0x80 {
        0 => 0,
        _ => (((kind & 0x60) >> 5) + 1) as usize + 4,
    };
    let body = &b[*at..*at + len - check];
    let what = NAMES.get((kind & 0x1f) as usize).copied().unwrap_or("?");
    match kind & 0x1f {
        // A data record's frames: `[op][id][length][payload]`.
        3 => {
            let (mut p, mut frames, mut heads) = (0, 0, 0);
            while p < body.len() {
                let f = p;
                p += 1;
                uvarint(body, &mut p);
                let n = uvarint(body, &mut p) as usize;
                heads += (p - f) as u64;
                p += n;
                frames += 1;
            }
            add(
                out,
                "documents",
                frames,
                heads,
                body.len() as u64 - heads,
                0,
            );
            add(out, what, 1, head, 0, check as u64);
        }
        9 => {
            let mut p = 0;
            while p < body.len() {
                record(body, &mut p, out);
            }
            add(out, what, 1, head, 0, check as u64);
        }
        _ => add(out, what, 1, head, body.len() as u64, check as u64),
    }
    *at += len;
}

/// The file at `path` held to `pin`, every figure as it now stands written
/// into `moved` where one moved, under the field of the pin this build and
/// this machine give it.
fn held(stage: &str, path: &Path, pin: &Pin, moved: &mut String) {
    let file = std::fs::read(path).unwrap();
    let got = parts(&file);
    let sum: u64 = got.iter().map(Part::bytes).sum();
    assert_eq!(sum, file.len() as u64, "{stage}: the parts are the file");
    let is_graph = |p: &&Part| p.what == "graph";
    let pinned = pin.parts.iter().find(is_graph).copied();
    // The graph's record this build writes here, and the file's digest.
    let (graph, want_digest) = match (cfg!(feature = "vector"), pin.one_core) {
        (false, _) => (None, pin.without_graph),
        (true, Some((g, d))) if one_core() => (Some(g), d),
        (true, _) => (pinned, pin.digest),
    };
    let want: Vec<Part> = pin
        .parts
        .iter()
        .filter_map(|p| match p.what {
            "graph" => graph,
            _ => Some(*p),
        })
        .collect();
    let want_len = pin.len - pinned.map_or(0, |p| p.bytes()) + graph.map_or(0, |p| p.bytes());
    let (len, d) = (file.len() as u64, digest(&file));
    if len == want_len && d == want_digest && got == want {
        return;
    }
    moved.push_str(&format!(
        "{stage}: {len} bytes, digest {d:#018x}, pinned {want_len} and {want_digest:#018x} \
         in this build; now\n",
    ));
    let list = |moved: &mut String, indent: &str| {
        moved.push_str(&format!("{indent}parts: &[\n"));
        for p in &got {
            moved.push_str(&format!(
                "{indent}    part({:?}, {}, {}, {}, {}),\n",
                p.what, p.count, p.framing, p.body, p.check
            ));
        }
        moved.push_str(&format!("{indent}],\n"));
    };
    let now = got.iter().find(is_graph);
    if !cfg!(feature = "vector") {
        moved.push_str(&format!(
            "    without_graph: {d:#018x},\n    // `len`, `digest` and `parts` are the full \
             build's; this one's, its graph's record left out:\n",
        ));
        list(moved, "    // ");
    } else if let (true, Some(g)) = (one_core(), now) {
        moved.push_str(&format!(
            "    one_core: Some((part({:?}, {}, {}, {}, {}), {d:#018x})),\n    // `len`, \
             `digest` and `parts` are two cores' or more; this one's:\n",
            g.what, g.count, g.framing, g.body, g.check
        ));
        list(moved, "    // ");
    } else {
        moved.push_str(&format!("    len: {len},\n    digest: {d:#018x},\n"));
        list(moved, "    ");
    }
}

/// Three points of one file: written, closed and opened again, compacted.
struct Pins {
    written: Pin,
    reopened: Pin,
    compacted: Pin,
}

/// How a corpus's file is opened: mapped, as `fs::open` opens one where
/// the target maps files, or read into memory, as it opens one on a volume
/// it does not map (`fs::mappable`). Both write the same bytes.
type Open = fn(&Path) -> fennec_core::error::Result<Database>;

fn mapped(path: &Path) -> fennec_core::error::Result<Database> {
    fennec_core::fs::open(path)
}

#[cfg(feature = "geo")]
fn in_memory(path: &Path) -> fennec_core::error::Result<Database> {
    fennec_core::fs::open_in_memory(path)
}

fn run_corpus(tag: &str, open: Open, pins: &Pins, schema: &str, load: impl Fn(&mut Database)) {
    let path = tmp(tag);
    let mut db = open(&path).expect("open");
    db.set_clock(Some(NOW));
    exec(&mut db, schema, &[]);
    load(&mut db);
    // On disk, and nothing synced before: every record claims nothing, the
    // open having found no byte past the signature durable.
    db.sync().expect("sync");
    let mut moved = String::new();
    held("written", &path, &pins.written, &mut moved);
    close(db);
    let closed = std::fs::read(&path).unwrap();
    let mut db = open(&path).expect("open again");
    db.set_clock(Some(NOW));
    // The open writes nothing: no record, no cut.
    assert!(
        std::fs::read(&path).unwrap() == closed,
        "{tag}: an open wrote"
    );
    held("closed and opened again", &path, &pins.reopened, &mut moved);
    exec(&mut db, "compact", &[]);
    held("compacted", &path, &pins.compacted, &mut moved);
    drop(db);
    gone(&path);
    assert!(moved.is_empty(), "{tag}'s file moved:\n{moved}");
}

const ITEMS_PINS: Pins = Pins {
    written: Pin {
        len: 6_278_956,
        digest: 0xa9ce420e330fb470,
        without_graph: 0xa9ce420e330fb470,
        one_core: None,
        parts: &[
            part("signature", 1, 0, 8, 0),
            part("schema", 1, 3, 46, 5),
            part("documents", 10000, 49873, 6228921, 0),
            part("data records", 10, 50, 0, 50),
        ],
    },
    reopened: Pin {
        len: 6_680_773,
        digest: 0x4673b5383dc9eeeb,
        without_graph: 0x39c3f48bdbc6733b,
        one_core: Some((part("graph", 1, 5, 403423, 5), 0xdf8f9483cfa63421)),
        parts: &[
            part("signature", 1, 0, 8, 0),
            part("schema", 1, 3, 46, 5),
            part("documents", 10000, 49873, 6228921, 0),
            part("data records", 10, 50, 0, 50),
            part("graph", 1, 5, 401799, 5),
            part("closing mark", 1, 3, 0, 5),
        ],
    },
    compacted: Pin {
        len: 6_720_741,
        digest: 0x1e85fb93e0706e93,
        without_graph: 0x8a6cd3a0d6638ea7,
        one_core: Some((part("graph", 1, 5, 403423, 5), 0xc25864cc19ebac77)),
        parts: &[
            part("signature", 1, 0, 8, 0),
            part("counter head", 1, 1, 16, 0),
            part("schema", 1, 3, 46, 5),
            part("id counter and frame index", 1, 5, 40038, 5),
            part("documents", 10000, 49873, 6228921, 0),
            part("data records", 1, 6, 0, 5),
            part("graph", 1, 5, 401799, 5),
        ],
    },
};

#[cfg(feature = "geo")]
const KINDS_PINS: Pins = Pins {
    written: Pin {
        len: 235_853,
        digest: 0x56749078f4c30c39,
        without_graph: 0x56749078f4c30c39,
        one_core: None,
        parts: &[
            part("signature", 1, 0, 8, 0),
            part("schema", 3, 10, 195, 15),
            part("documents", 736, 3424, 230339, 0),
            part("data records", 345, 1339, 0, 25),
            part("block", 1, 5, 0, 5),
            part("index", 1, 4, 164, 5),
            part("fields", 1, 4, 165, 5),
            part("drop", 1, 3, 0, 5),
            part("statement", 1, 4, 124, 5),
        ],
    },
    reopened: Pin {
        len: 263_728,
        digest: 0x7bd9fed8a3a2eb1c,
        without_graph: 0xcbee26562b5903da,
        one_core: None,
        parts: &[
            part("signature", 1, 0, 8, 0),
            part("schema", 3, 10, 195, 15),
            part("documents", 736, 3424, 230339, 0),
            part("data records", 345, 1339, 0, 25),
            part("block", 1, 5, 0, 5),
            part("index", 1, 4, 164, 5),
            part("fields", 1, 4, 165, 5),
            part("drop", 1, 3, 0, 5),
            part("statement", 1, 4, 124, 5),
            part("graph", 1, 5, 27857, 5),
            part("closing mark", 1, 3, 0, 5),
        ],
    },
    compacted: Pin {
        len: 224_309,
        digest: 0x474713357b787863,
        without_graph: 0xa76b97ea6f024541,
        one_core: None,
        parts: &[
            part("signature", 1, 0, 8, 0),
            part("counter head", 1, 1, 16, 0),
            part("schema", 2, 7, 175, 10),
            part("id counter and frame index", 2, 8, 2475, 10),
            part("documents", 611, 2855, 195974, 0),
            part("data records", 2, 9, 0, 10),
            part("graph", 1, 5, 22608, 5),
            part("statement", 1, 4, 124, 5),
        ],
    },
};

/// 10 000 documents of one shape -- a key under `@hash`, a price under
/// `@sorted`, a text under `@text` and 128 dimensions under HNSW -- in ten
/// blocks: the file's bytes after each, and after a close and a compact,
/// are the ones pinned. Run in every build: one without the graph writes
/// the same file but for the graph's records, and one without the other
/// indexes the same file, none of them persisted.
#[test]
fn a_fixed_corpus_is_the_bytes_it_was_pinned_to() {
    run_corpus("items", mapped, &ITEMS_PINS, ITEMS, |db| {
        let mut r = Rng(0x5EED_0000_0000_0053);
        for _ in 0..ROWS / BLOCK {
            let docs: Vec<Value> = (0..BLOCK).map(|_| item(&mut r)).collect();
            exec(db, "put items $1", &[Value::List(docs)]);
        }
    });
}

/// The kinds `items` leaves out ([`KINDS`]), 600 rows in two blocks, the
/// second with a second collection's rows (a block record, its data records
/// inside), then the rows of one `org` of 20 written over, another's given
/// one vector (a node and its aliases) and a third's deleted: the dead
/// versions, the `del` frames and the graph's tombstones the close keeps,
/// then the compact that reclaims them. Before it, the records no row
/// writes: an index added, a field dropped, a collection created and
/// dropped, a named statement. Opened mapped and read into memory, to the
/// same bytes. A build without `geo` refuses `@geo` where it is declared,
/// so it leaves this corpus out.
#[cfg(feature = "geo")]
#[test]
fn the_kinds_items_leaves_out_are_the_bytes_they_were_pinned_to() {
    for (tag, open) in [("kinds", mapped as Open), ("kinds-in-memory", in_memory)] {
        run_corpus(tag, open, &KINDS_PINS, KINDS, |db| {
            let mut r = Rng(0x5EED_0000_0001_0053);
            let half = |r: &mut Rng, which: usize| {
                let docs = (0..KIND_ROWS / 2).map(|i| kind(r, which * KIND_ROWS / 2 + i));
                Value::List(docs.collect())
            };
            exec(db, "put kinds $1", &[half(&mut r, 0)]);
            exec(db, "create collection notes (n int @hash, body text)", &[]);
            let (kinds, notes) = (
                fennec_ql::parse_one("put kinds $1").unwrap(),
                fennec_ql::parse_one("put notes $1").unwrap(),
            );
            let both = [
                half(&mut r, 1),
                Value::List((0..40).map(|n| note(&mut r, n)).collect()),
            ];
            db.execute_block(&[(&kinds, &both[..1]), (&notes, &both[1..])])
                .unwrap_or_else(|(_, e)| panic!("the block: {e}"));
            exec(db, "set kinds {org: org + 20} where org = 3", &[]);
            exec(db, "set kinds {e: $1} where org = 5", &[r.vector(32)]);
            exec(db, "del kinds where org = 7", &[]);
            exec(db, "create index on kinds (org) @hash", &[]);
            exec(db, "alter collection kinds drop field retired", &[]);
            exec(db, "create collection gone (n int)", &[]);
            exec(db, "put gone {n: 1}", &[]);
            exec(db, "drop collection gone", &[]);
            exec(
                db,
                "create statement bump($o int) public as set kinds {flag: true} where org = $o",
                &[],
            );
        });
    }
}
