// What a Durable Object's first answer costs after it was evicted: `make
// cloudflare-bench`. The example Worker under `wrangler dev` -- workerd, as
// Cloudflare runs it -- is loaded with rows of a text, an int and a 128-dim
// vector under HNSW, 1 000 a request, each kept (`persist`) before it is
// answered; then the server is stopped and started again over the same
// storage, and the first `near` is timed -- the object made, the module
// instantiated, the database restored from its storage, the query run --
// against the ones after it -- as the writes left the storage, an image and
// the writes kept after it, and after a checkpoint wrote a new image with
// the graph. Median of five restarts a size. The example's alarm is off
// (`QUIET` 0), so the first column is the writes as they left the storage.
// Needs web/fennec.wasm (make wasm) and `npm ci` here.

import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { serve as dev } from './dev.mjs';

const DIM = 128;
const SIZES = (process.env.SIZES ?? '1000,10000,50000').split(',').map(Number);
const RESTARTS = 5;

async function serve(state) {
  const w = await dev('example', state, { QUIET: 0 });
  return {
    async query(tenant, sql, params = []) {
      const res = await fetch(`${w.url}/t/${tenant}/query`, { method: 'POST', body: JSON.stringify({ sql, params }) });
      const out = await res.json();
      if (out.error) throw new Error(out.error);
      return out;
    },
    async checkpoint(tenant) {
      await fetch(`${w.url}/t/${tenant}/checkpoint`, { method: 'POST' });
    },
    stop: w.stop,
  };
}

let seed = 7;
// The generator of memory.mjs, for its reason: the one before made 5 265
// vectors of 10 000, so an opening found the 3 000 written after the image in
// its graph already and linked none: 351 ms for the first `near` where these
// take 7 422, on one Mac under load.
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32 - 0.5;
}
const vector = () => Array.from({ length: DIM }, rand);
const median = (xs) => [...xs].sort((a, b) => a - b)[xs.length >> 1];

console.log(`rows x ${DIM}  load (rows/s)  first near: as written  after a checkpoint  near after it`);
for (const n of SIZES) {
  const state = await mkdtemp(join(tmpdir(), 'fennecdb-cold-'));
  try {
    let w = await serve(state);
    await w.query('t', `create collection docs (n int, title text, e vector<${DIM}> @hnsw(cosine))`);
    const t0 = performance.now();
    for (let i = 0; i < n; i += 1000) {
      const rows = Array.from({ length: Math.min(1000, n - i) }, (_, j) => `{n: ${i + j}, title: "doc ${i + j}", e: [${vector().map((x) => x.toFixed(5))}]}`);
      await w.query('t', `put docs [${rows.join(', ')}]`);
    }
    const load = n / ((performance.now() - t0) / 1000);
    await w.stop();
    const firsts = {};
    const warm = [];
    for (const when of ['as the writes left it', 'after a checkpoint']) {
    if (when === 'after a checkpoint') {
      w = await serve(state);
      await w.checkpoint('t');
      await w.stop();
    }
    const first = (firsts[when] = []);
    for (let r = 0; r < RESTARTS; r++) {
      w = await serve(state);
      const q = vector();
      let t = performance.now();
      const got = await w.query('t', 'get docs select n near e $1 limit 10', [q]);
      first.push(performance.now() - t);
      if (got.rows.length !== 10) throw new Error('fewer than ten rows');
      for (let k = 0; k < 20; k++) {
        t = performance.now();
        await w.query('t', 'get docs select n near e $1 limit 10', [vector()]);
        warm.push(performance.now() - t);
      }
      await w.stop();
    }
    }
    console.log(
      `${String(n).padStart(6)}  ${Math.round(load).toString().padStart(12)}  ${median(firsts['as the writes left it']).toFixed(0).padStart(14)} ms  ${median(firsts['after a checkpoint']).toFixed(0).padStart(16)} ms  ${median(warm).toFixed(2).padStart(10)} ms`,
    );
  } finally {
    await rm(state, { recursive: true, force: true });
  }
}
