//! The bytes a row, pinned before 1.0 freezes the file format
//! (docs/design/storage.md#bytes-a-row): once a 1.x file only grows
//! (docs/design/compatibility.md), a byte a row can no longer be taken out
//! without a format change, so a fixed corpus's file is held here to its
//! exact length, the bytes each part of it takes, and a digest of it -- after
//! the writes, after a clean close and an open, and after `compact`.
//!
//! The corpus is the test's alone: documents from a seeded generator, the
//! engine's clock set (`set_clock`), written in blocks of a fixed size. What
//! else reaches the bytes is the format's and is the same everywhere: a
//! graph is linked in parallel into the graph it would link in turn, the
//! distance kernels give the scalar strips' bits on every target, levels
//! are drawn from a seeded generator, a claim counts in pages of 4 096
//! bytes whatever the system's page is, and nothing here is synced but
//! where the test asks -- the claims move only with a completed fsync.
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
/// `sparse` under `@inverted`, `@ttl`, a `json` field, an `int8` index and
/// an `f16` vector -- and writes over and deletes, so the file holds dead
/// versions, `del` frames and a graph's tombstones before the compact.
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
    Value::Object(vec![
        (
            "at".into(),
            Value::Timestamp(NOW - r.below(365) as i64 * day),
        ),
        ("e".into(), r.vector(32)),
        ("h".into(), r.vector(16)),
        (
            "loc".into(),
            Value::List(vec![Value::Float(lon), Value::Float(lat)]),
        ),
        ("meta".into(), meta),
        ("org".into(), Value::Int(r.below(20) as i64)),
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

impl Part {
    fn bytes(&self) -> u64 {
        self.framing + self.body + self.check
    }
}

/// A file at one point: its length, its digest and its parts, as the
/// full build writes it. A build without the graph (`vector`) writes the
/// same file without the graph's records: `len` less theirs, and
/// `without_graph` its digest.
#[derive(Clone, Copy, Debug)]
struct Pin {
    len: u64,
    digest: u64,
    without_graph: u64,
    parts: &'static [Part],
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

/// The record kinds by their numbers (`REC_*` in engine.rs), read here
/// from the bytes as the format lays them out, not through the engine:
/// `[kind][collection][length][body]`, a checked kind's claim (its width
/// in the kind's bits 5 and 6) and CRC32C inside the length, the change
/// counter's head a fixed 17 bytes.
fn parts(file: &[u8]) -> Vec<Part> {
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
    let mut out: Vec<Part> = vec![Part {
        what: "signature",
        count: 1,
        framing: 0,
        body: 8,
        check: 0,
    }];
    let mut add = |what: &'static str, count, framing, body, check| match out
        .iter_mut()
        .find(|p| p.what == what)
    {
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
    };
    assert_eq!(&file[..8], b"FENECDB\x01", "the signature");
    let mut at = 8;
    while at < file.len() {
        let kind = file[at];
        if kind == 6 {
            add("counter head", 1, 1, 16, 0);
            at += 17;
            continue;
        }
        let from = at;
        at += 1;
        let _collection = uvarint(file, &mut at);
        let len = uvarint(file, &mut at) as usize;
        let head = (at - from) as u64;
        let check = match kind & 0x80 {
            0 => 0,
            _ => (((kind & 0x60) >> 5) + 1) as usize + 4,
        };
        let body = &file[at..at + len - check];
        let what = NAMES.get((kind & 0x1f) as usize).copied().unwrap_or("?");
        if kind & 0x1f == 3 {
            // A data record's frames: `[op][id][length][payload]`.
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
            add("documents", frames, heads, body.len() as u64 - heads, 0);
            add(what, 1, head, 0, check as u64);
        } else {
            add(what, 1, head, body.len() as u64, check as u64);
        }
        at += len;
    }
    assert_eq!(at, file.len(), "a record runs past the file's end");
    out
}

/// The file at `path` held to `pin`, every figure as it now stands written
/// into `moved` where one moved.
fn held(stage: &str, path: &Path, pin: &Pin, moved: &mut String) {
    let file = std::fs::read(path).unwrap();
    let got = parts(&file);
    let sum: u64 = got.iter().map(Part::bytes).sum();
    assert_eq!(sum, file.len() as u64, "{stage}: the parts are the file");
    let graph = pin.parts.iter().filter(|p| p.what == "graph");
    let (want_len, want_digest) = match cfg!(feature = "vector") {
        true => (pin.len, pin.digest),
        false => (
            pin.len - graph.map(Part::bytes).sum::<u64>(),
            pin.without_graph,
        ),
    };
    let want: Vec<Part> = pin
        .parts
        .iter()
        .copied()
        .filter(|p| cfg!(feature = "vector") || p.what != "graph")
        .collect();
    let (len, d) = (file.len() as u64, digest(&file));
    if len != want_len || d != want_digest || got != want {
        moved.push_str(&format!(
            "{stage}: {len} bytes, digest {d:#018x}, pinned {want_len} and {want_digest:#018x} \
             in this build; now\n    len: {len},\n    digest: {d:#018x},\n    parts: &[\n",
        ));
        for p in &got {
            moved.push_str(&format!(
                "        Part {{ what: {:?}, count: {}, framing: {}, body: {}, check: {} }},\n",
                p.what, p.count, p.framing, p.body, p.check
            ));
        }
        moved.push_str("    ],\n");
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
        len: 6278956,
        digest: 0xa9ce420e330fb470,
        without_graph: 0xa9ce420e330fb470,
        parts: &[
            Part {
                what: "signature",
                count: 1,
                framing: 0,
                body: 8,
                check: 0,
            },
            Part {
                what: "schema",
                count: 1,
                framing: 3,
                body: 46,
                check: 5,
            },
            Part {
                what: "documents",
                count: 10000,
                framing: 49873,
                body: 6228921,
                check: 0,
            },
            Part {
                what: "data records",
                count: 10,
                framing: 50,
                body: 0,
                check: 50,
            },
        ],
    },
    reopened: Pin {
        len: 6680773,
        digest: 0x4673b5383dc9eeeb,
        without_graph: 0x39c3f48bdbc6733b,
        parts: &[
            Part {
                what: "signature",
                count: 1,
                framing: 0,
                body: 8,
                check: 0,
            },
            Part {
                what: "schema",
                count: 1,
                framing: 3,
                body: 46,
                check: 5,
            },
            Part {
                what: "documents",
                count: 10000,
                framing: 49873,
                body: 6228921,
                check: 0,
            },
            Part {
                what: "data records",
                count: 10,
                framing: 50,
                body: 0,
                check: 50,
            },
            Part {
                what: "graph",
                count: 1,
                framing: 5,
                body: 401799,
                check: 5,
            },
            Part {
                what: "closing mark",
                count: 1,
                framing: 3,
                body: 0,
                check: 5,
            },
        ],
    },
    compacted: Pin {
        len: 6720741,
        digest: 0x1e85fb93e0706e93,
        without_graph: 0x8a6cd3a0d6638ea7,
        parts: &[
            Part {
                what: "signature",
                count: 1,
                framing: 0,
                body: 8,
                check: 0,
            },
            Part {
                what: "counter head",
                count: 1,
                framing: 1,
                body: 16,
                check: 0,
            },
            Part {
                what: "schema",
                count: 1,
                framing: 3,
                body: 46,
                check: 5,
            },
            Part {
                what: "id counter and frame index",
                count: 1,
                framing: 5,
                body: 40038,
                check: 5,
            },
            Part {
                what: "documents",
                count: 10000,
                framing: 49873,
                body: 6228921,
                check: 0,
            },
            Part {
                what: "data records",
                count: 1,
                framing: 6,
                body: 0,
                check: 5,
            },
            Part {
                what: "graph",
                count: 1,
                framing: 5,
                body: 401799,
                check: 5,
            },
        ],
    },
};

#[cfg(feature = "geo")]
const KINDS_PINS: Pins = Pins {
    written: Pin {
        len: 189706,
        digest: 0x50cc3aa3a757482e,
        without_graph: 0x50cc3aa3a757482e,
        parts: &[
            Part {
                what: "signature",
                count: 1,
                framing: 0,
                body: 8,
                check: 0,
            },
            Part {
                what: "schema",
                count: 1,
                framing: 3,
                body: 99,
                check: 5,
            },
            Part {
                what: "documents",
                count: 675,
                framing: 3212,
                body: 186333,
                check: 0,
            },
            Part {
                what: "data records",
                count: 5,
                framing: 21,
                body: 0,
                check: 25,
            },
        ],
    },
    reopened: Pin {
        len: 216917,
        digest: 0x6bd10d76c82b5dea,
        without_graph: 0xd853024d1eaf2af9,
        parts: &[
            Part {
                what: "signature",
                count: 1,
                framing: 0,
                body: 8,
                check: 0,
            },
            Part {
                what: "schema",
                count: 1,
                framing: 3,
                body: 99,
                check: 5,
            },
            Part {
                what: "documents",
                count: 675,
                framing: 3212,
                body: 186333,
                check: 0,
            },
            Part {
                what: "data records",
                count: 5,
                framing: 21,
                body: 0,
                check: 25,
            },
            Part {
                what: "graph",
                count: 1,
                framing: 5,
                body: 27193,
                check: 5,
            },
            Part {
                what: "closing mark",
                count: 1,
                framing: 3,
                body: 0,
                check: 5,
            },
        ],
    },
    compacted: Pin {
        len: 193330,
        digest: 0x52a49208675eb1d1,
        without_graph: 0x123ebccf9b656832,
        parts: &[
            Part {
                what: "signature",
                count: 1,
                framing: 0,
                body: 8,
                check: 0,
            },
            Part {
                what: "counter head",
                count: 1,
                framing: 1,
                body: 16,
                check: 0,
            },
            Part {
                what: "schema",
                count: 1,
                framing: 3,
                body: 99,
                check: 5,
            },
            Part {
                what: "id counter and frame index",
                count: 1,
                framing: 4,
                body: 2345,
                check: 5,
            },
            Part {
                what: "documents",
                count: 577,
                framing: 2762,
                body: 164860,
                check: 0,
            },
            Part {
                what: "data records",
                count: 1,
                framing: 5,
                body: 0,
                check: 5,
            },
            Part {
                what: "graph",
                count: 1,
                framing: 5,
                body: 23202,
                check: 5,
            },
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

/// Every other kind a 1.0 file may hold, 600 rows in two blocks, a tenth
/// of them written over and a tenth deleted: the dead versions, the `del`
/// frames and the graph's tombstones the close keeps, then the compact
/// that reclaims them. A build without `geo` refuses `@geo` where it is
/// declared, so it leaves this corpus out.
#[cfg(feature = "geo")]
#[test]
fn every_kind_a_file_may_hold_is_the_bytes_it_was_pinned_to() {
    for (tag, open) in [("kinds", mapped as Open), ("kinds-in-memory", in_memory)] {
        run_corpus(tag, open, &KINDS_PINS, KINDS, |db| {
            let mut r = Rng(0x5EED_0000_0001_0053);
            for half in 0..2 {
                let docs: Vec<Value> = (0..KIND_ROWS / 2)
                    .map(|i| kind(&mut r, half * KIND_ROWS / 2 + i))
                    .collect();
                exec(db, "put kinds $1", &[Value::List(docs)]);
            }
            exec(db, "set kinds {org: org + 20} where org = 3", &[]);
            exec(db, "set kinds {e: $1} where org = 5", &[r.vector(32)]);
            exec(db, "del kinds where org = 7", &[]);
        });
    }
}
