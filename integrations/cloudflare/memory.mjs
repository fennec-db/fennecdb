// What a restore holds at its peak: `make cloudflare-bench`. A Worker's
// isolate has 128 MB, the module's memory in it, so a restore that reads
// the image into the page whole -- then joined, then copied into the
// module -- needs room for it two and three times over. Here, in Node: a
// database of rows of a text, an int and a 128-dim vector under HNSW,
// written 1 000 a persist (an image, then the writes after it, as an
// object's requests leave them), kept in the stand-ins of fakes.js -- a
// SQLite-backed object's rows in a node:sqlite file, a key-value backed
// object's values in a file read back in -- and then restored, each in a
// process of its own: the module's memory after it, and the most the
// JavaScript heap and the array buffers held above where they stood
// before, what is still reachable at every copy of a part
// (`Uint8Array.prototype.set`), and the most the process held resident.
// ROWS sets the rows (25 000 by default, an image of 15 MB). Then
// maintenance, in a process of its own: the same rows with three in five
// past their time, swept by `maintain` 10 000 an alarm, an image written
// once half of storage is dead; then the rows left written over 1 000 a
// request, `maintain` run whenever it comes due, as an alarm would, until
// it asks for a reload, and a new module restored -- the module's memory
// after each step, and the most the JavaScript heap and the array buffers
// held at any storage call of it. Then what the module holds of a database by
// its size, for the docs' tables (SIZES="10000x128 3000x768"): restored;
// written, 100 rows a request (BATCH: 1 000 of 768 dimensions are 9 MB of
// JSON, which the module held beside the rows, 66 MB for 39); then a
// checkpoint; and, up to 20 000 vectors, the most as every row is written
// over, 50 a request, kept as an object keeps it, `maintain` run whenever it
// is due -- a vector's row given another vector, a plain one and an
// application's, its four indexes read at each opening, another text. Each
// part alone by `node --expose-gc memory.mjs restores`, `maintain` or `held`.
// Needs web/fennec.wasm (make wasm).

import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { serialize, deserialize } from 'node:v8';
import { DatabaseSync } from 'node:sqlite';
import * as kept from './index.js';
import { Rows, Values } from './fakes.js';

const web = new URL('../../web/', import.meta.url);
const ROWS = Number(process.env.ROWS ?? 25_000);
const DIM = 128;
const MB = 1e6;

// The module's memory, which `Fennec` keeps to itself: the last one made.
let memory = null;
const instantiate = WebAssembly.instantiate;
WebAssembly.instantiate = async (...a) => {
  const out = await instantiate(...a);
  memory = (out instanceof WebAssembly.Instance ? out : out.instance).exports.memory;
  return out;
};
const { Fennec } = await import(new URL('fennec.js', web));
const wasm = readFileSync(new URL('fennec.wasm', web));

// 32 bits of arithmetic (mulberry32): the generator before multiplied past
// 2^53 and went round after 14 470 numbers, so 50 000 vectors of 128
// dimensions were 5 265, and the engine keeps a vector written again once: the
// module held 42 MB of 20 000 rows that hold 57.
let seed = 7;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32 - 0.5;
}
const vector = (d) => Array.from({ length: d }, rand);

const [, , phase, kind, dir] = process.argv;

if (phase === 'maintain') {
  // A clock moved by hand: the rows written an hour and a half ago are past
  // their time by more than the grace.
  const clock = { now: Date.now() };
  const storage = new Rows(DatabaseSync);
  const use = () => {
    globalThis.gc();
    const m = process.memoryUsage();
    return m.heapUsed + m.arrayBuffers;
  };
  // The most the JavaScript held at any storage call of a step, above
  // what it held as the step began: the rows of an image pass through it.
  let peak = 0;
  const exec = storage.sql.exec;
  storage.sql.exec = (...a) => {
    peak = Math.max(peak, use());
    return exec(...a);
  };
  let from = use();
  const step = (what, db, extra = '') => {
    console.log(`${what.padEnd(34)}  ${(memory.buffer.byteLength / MB).toFixed(1).padStart(6)} MB  ${(Math.max(0, peak - from) / MB).toFixed(1).padStart(6)} MB  ${extra}`);
    from = peak = use();
  };
  console.log('step                                module    JS peak  done');
  {
    const db = await Fennec.open(wasm);
    db.now = () => clock.now;
    db.run(`create collection docs (n int, at timestamp @ttl(1h), title text, e vector<${DIM}> @hnsw(cosine))`);
    for (let i = 0; i < ROWS; i += 1000) {
      const docs = Array.from({ length: Math.min(1000, ROWS - i) }, (_, j) => ({
        n: i + j,
        at: new Date(clock.now - ((i + j) % 5 < 3 ? 5_400_000 : 0)).toISOString(),
        title: `doc ${i + j}`,
        e: vector(DIM),
      }));
      db.run('put docs $1', [docs]);
      await kept.persist(db, storage);
    }
    db.close();
  }
  /** A new module, restored from what storage holds: what a reload is. */
  const opened = async () => {
    const db = await Fennec.open(wasm);
    db.now = () => clock.now;
    await kept.restore(db, storage);
    return db;
  };
  let db = await opened();
  step(`${ROWS} x ${DIM} restored, 3/5 expired`, db);
  /** `maintain`, as an alarm runs it, and the reload it asks for. */
  const maintained = async (what) => {
    const r = await kept.maintain(db, storage);
    const st = db.stats()[0];
    const done = [
      r.swept && `${r.swept} swept`,
      r.image ? `an image of ${(r.image / MB).toFixed(1)} MB` : 'no image',
      `${(st.dead_bytes / MB).toFixed(1)} MB dead of ${(st.bytes / MB).toFixed(1)}`,
      r.reload && 'a reload',
    ];
    step(what, db, done.filter(Boolean).join(', '));
    if (r.reload) {
      db.close();
      db = await opened();
      step('reloaded: a new module restored', db);
    }
    return r;
  };
  while ((await maintained('maintained')).more);
  // The live rows written over, a request at a time -- 2 500 numbers, of
  // which the sweep left 1 000 -- `maintain` run each time it is due, as an
  // alarm would, until it has asked for a reload.
  let reloads = 0;
  for (let round = 0; reloads === 0; round++) {
    for (let i = 0; i < ROWS && reloads === 0; i += 2500) {
      db.run('set docs {title: $1} where n >= $2 and n < $3', [`${round} `.repeat(10), i, i + 2500]);
      await kept.persist(db, storage);
      if (kept.due(db, storage) > clock.now) continue;
      reloads += (await maintained(`written over ${(round + (i + 2500) / ROWS).toFixed(2)} times`)).reload;
    }
  }
} else if (phase === 'held') {
  const BATCH = Number(process.env.BATCH ?? 100);
  // As long as an embedding API writes them.
  const embedding = (d) => vector(d).map((x) => Math.round(x * 1e8) / 1e8);
  const words = 'river stone cloud amber field north paper glass honey maple ocean pearl quiet raven solar tiger umbra velvet winter yellow'.split(' ');
  const note = () => Array.from({ length: 12 }, () => words[Math.floor((rand() + 0.5) * words.length)]).join(' ');
  /** The rows of `what`, and what a write over one sets. */
  const kindOf = (what) => {
    if (what === 'plain') return { schema: 'n int @unique, s text', doc: (n) => ({ n, s: 'x'.repeat(1000) }), over: (n) => ({ s: `${n}`.padEnd(1000, 'y') }), field: 's' };
    if (what === 'app') {
      return {
        schema: 'n int @unique, customer text @hash, status text, at timestamp @sorted, note text @text',
        doc: (n) => ({ n, customer: `c${n % 5000}`, status: 'open', at: new Date(1.76e12 + n * 60_000).toISOString(), note: note() }),
        over: () => ({ note: note() }),
        field: 'note',
        // Built at the first read of each after an opening, not by it.
        reads: ["customer = 'c7'", "at >= '2026-01-01T00:00:00Z' order at limit 20"].map((q) => `get docs where ${q}`).concat("get docs match note 'river honey' limit 10"),
      };
    }
    const dim = Number(what);
    return { schema: `n int @unique, title text, e vector<${dim}> @hnsw(cosine)`, doc: (n) => ({ n, title: `doc ${n}`, e: embedding(dim) }), over: () => ({ e: embedding(dim) }), field: 'e' };
  };
  const mb = () => (memory.buffer.byteLength / MB).toFixed(0).padStart(4);
  console.log('rows x what      restored  written  checkpoint  the image  written over once, the most');
  for (const size of (process.env.SIZES ?? '10000x128 20000x128 30000x128 50000x128 60000x128 3000x768 5000x768 10000x768 12000x768 10000xplain 30000xplain 60000xapp').split(' ')) {
    const [n, what] = [Number(size.split('x')[0]), size.slice(size.indexOf('x') + 1)];
    const { schema, doc, over, field, reads = [] } = kindOf(what);
    const storage = new Rows(DatabaseSync);
    const clock = { now: Date.now() };
    const opened = async () => {
      const db = await Fennec.open(wasm);
      db.now = () => clock.now;
      if (await kept.restore(db, storage)) await kept.schedule(db, storage);
      if (db.stats().length > 0) for (const q of reads) db.run(q);
      return db;
    };
    let db = await opened();
    db.run(`create collection docs (${schema})`);
    for (let i = 0; i < n; i += BATCH) {
      db.run('put docs $1', [Array.from({ length: Math.min(BATCH, n - i) }, (_, j) => doc(i + j))]);
      await kept.persist(db, storage);
    }
    const written = mb();
    const image = (await kept.checkpoint(db, storage, { min: 0 })) || storage.db.prepare(`SELECT sum(length(data)) AS n FROM "${storage.tables()[0]}"`).get().n;
    const imaged = mb();
    db.close();
    db = await opened();
    const restored = mb();
    let most = 0;
    for (let i = 0; i < (what > 0 && n > 20_000 ? 0 : n); i += 50) {
      await db.batch(Array.from({ length: 50 }, (_, j) => [`set docs {${field}: $1} where n = $2`, [over(i + j)[field], ((i + j) * 7919) % n]]));
      await kept.persist(db, storage);
      await kept.schedule(db, storage);
      most = Math.max(most, memory.buffer.byteLength);
      // A request a quarter of a second.
      clock.now += 250;
      if (storage.alarm === null || storage.alarm > clock.now) continue;
      storage.alarm = null;
      const { reload } = await kept.maintain(db, storage);
      most = Math.max(most, memory.buffer.byteLength);
      if (reload) {
        await kept.release(db);
        db.close();
        db = await opened();
      }
    }
    db.close();
    console.log(`${`${n} x ${what}`.padEnd(15)}  ${restored} MB  ${written} MB    ${imaged} MB   ${(image / MB).toFixed(0).padStart(4)} MB  ${most ? `${(most / MB).toFixed(0).padStart(4)} MB` : '   -'}`);
  }
} else if (phase === 'measure') {
  // Each value a buffer of its own, as a value read out of storage is: as
  // deserialized they are views of one, which a clone copies whole.
  const own = (v) => (v instanceof Uint8Array ? v.slice() : v);
  const storage =
    kind === 'sql'
      ? new Rows(DatabaseSync, join(dir, 'rows.sqlite'))
      : Object.assign(new Values(), { map: new Map([...deserialize(readFileSync(join(dir, 'values.bin')))].map(([k, v]) => [k, own(v)])) });
  const db = await Fennec.open(wasm);
  globalThis.gc();
  const use = () => {
    const m = process.memoryUsage();
    return m.heapUsed + m.arrayBuffers;
  };
  const base = use();
  const wasmBefore = memory.buffer.byteLength;
  // What is still reachable, a collection forced first: a part read and
  // copied is garbage, which V8 collects before an isolate runs out --
  // left to it, the rows of one restore piled up to the image's size here.
  let peak = base;
  const set = Uint8Array.prototype.set;
  Uint8Array.prototype.set = function (...a) {
    globalThis.gc();
    peak = Math.max(peak, use());
    return set.apply(this, a);
  };
  const rssBefore = process.memoryUsage().rss;
  if (!(await kept.restore(db, storage))) throw new Error('nothing kept');
  Uint8Array.prototype.set = set;
  peak = Math.max(peak, use());
  const wasmAfter = memory.buffer.byteLength;
  const maxRss = process.resourceUsage().maxRSS * 1024;
  const count = db.rows('get docs count')[0].count;
  console.log(JSON.stringify({ kind, count, wasmBefore, wasmAfter, js: peak - base, rss: maxRss - rssBefore }));
} else {
  const dir = mkdtempSync(join(tmpdir(), 'fennecdb-memory-'));
  try {
    // Kept the way requests keep it, a thousand rows a persist.
    const rows = new Rows(DatabaseSync, join(dir, 'rows.sqlite'));
    const values = new Values();
    const db = await Fennec.open(wasm);
    db.run(`create collection docs (n int, title text, e vector<${DIM}> @hnsw(cosine))`);
    const twin = await Fennec.open(wasm);
    twin.run(`create collection docs (n int, title text, e vector<${DIM}> @hnsw(cosine))`);
    for (let i = 0; i < ROWS; i += 1000) {
      const docs = Array.from({ length: Math.min(1000, ROWS - i) }, (_, j) => ({ n: i + j, title: `doc ${i + j}`, e: vector(DIM) }));
      db.run('put docs $1', [docs]);
      twin.run('put docs $1', [docs]);
      // A version from before the SQL layout has the key-value one alone.
      if (kept.ROW) await kept.persist(db, rows);
      await kept.persist(twin, values);
    }
    const image = db.snapshot().length;
    rows.db.close();
    writeFileSync(join(dir, 'values.bin'), serialize(values.map));
    console.log(`${ROWS} rows x ${DIM}: an image of ${(image / MB).toFixed(1)} MB`);
    console.log('kept as   module before  module after  JS reachable above  max RSS above');
    for (const k of kept.ROW ? ['sql', 'values'] : ['values']) {
      const out = execFileSync(process.execPath, ['--expose-gc', '--no-warnings', new URL(import.meta.url).pathname, 'measure', k, dir], { encoding: 'utf8' });
      const r = JSON.parse(out.trim().split('\n').at(-1));
      if (r.count !== ROWS) throw new Error(`${k}: ${r.count} rows came back`);
      console.log(
        `${k.padEnd(7)}  ${(r.wasmBefore / MB).toFixed(1).padStart(10)} MB  ${(r.wasmAfter / MB).toFixed(1).padStart(9)} MB  ${(r.js / MB).toFixed(1).padStart(15)} MB  ${(r.rss / MB).toFixed(1).padStart(10)} MB`,
      );
    }
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
  for (const next of kept.maintain && phase !== 'restores' ? ['maintain', 'held'] : []) {
    console.log('');
    execFileSync(process.execPath, ['--expose-gc', '--no-warnings', new URL(import.meta.url).pathname, next], { stdio: 'inherit' });
  }
}
