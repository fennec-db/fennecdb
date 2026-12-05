// The browser module's speed workload, one copy for both of its hosts:
// Node's `make wasm-speed` (speed.mjs) and a real browser's worker
// (crates/fennec-bench/browser/speed-worker.js, `make browser-speed`). It
// imports nothing either host lacks, and is handed the module as bytes, as
// each reads its own file.
//
// Each figure is the best of its rounds, since what is compared is the
// code, not the machine's noise:
//   build    an HNSW graph of 10 000 x 128 clustered vectors, once
//   near     a query against it, `limit 10`
//   filter   a scan of 20 000 rows with a comparison and an order
//   match    BM25 over 20 000 short texts
//   json     a page of 200 768-dim vectors out of the module as JSON
//   put      1 000 128-dim rows put as text
//   putJson  the same into a collection with a json field beside the vector
import { Fennec } from '../../web/fennec.js';

/**
 * The sizes the workload runs at: `full` is the published one, the only
 * one `make wasm-speed` runs; `short` is the browser harness's run of every
 * cell at a size of seconds, which measures nothing.
 */
export const SIZES = {
  full: { vectors: 10000, dim: 128, queries: 200, nearRounds: 5, rows: 20000, rounds: 10, page: 200, pageDim: 768, puts: 1000 },
  short: { vectors: 1000, dim: 128, queries: 50, nearRounds: 5, rows: 2000, rounds: 10, page: 50, pageDim: 768, puts: 100 },
};

/**
 * Each figure `measure` returns: its key, its name in a results cell, and
 * what it ran over at `size`.
 */
export const OPERATIONS = [
  ['build', 'build', (s) => `${s.vectors}x${s.dim}`],
  ['near', 'near', (s) => `${s.vectors}x${s.dim}`],
  ['filter', 'filter', (s) => `${s.rows}_rows`],
  ['match', 'match', (s) => `${s.rows}_rows`],
  ['json', 'json', (s) => `${s.page}x${s.pageDim}`],
  ['put', 'put', (s) => `${s.puts}x${s.dim}`],
  ['putJson', 'put_json', (s) => `${s.puts}x${s.dim}`],
];

function rng(seed) {
  let x = BigInt(seed);
  return () => {
    x ^= x << 13n; x &= 0xffffffffn;
    x ^= x >> 17n;
    x ^= x << 5n; x &= 0xffffffffn;
    return Number(x) / 4294967296;
  };
}

function vectors(n, dim, next) {
  // Clustered, as embeddings are: 32 centres and a spread around each.
  const centres = Array.from({ length: 32 }, () => Array.from({ length: dim }, () => next() - 0.5));
  return Array.from({ length: n }, () => {
    const c = centres[Math.floor(next() * 32)];
    return Float32Array.from(c, (v) => v + (next() - 0.5) * 0.3);
  });
}

function best(rounds, f) {
  let b = Infinity;
  for (let r = 0; r < rounds; r++) {
    const t = performance.now();
    f();
    b = Math.min(b, performance.now() - t);
  }
  return b;
}

/**
 * Every figure, in ms, the module `bytes` (a BufferSource) gives at `size`:
 * `build` the whole build, `near` a query, the others an operation.
 */
export async function measure(bytes, size = SIZES.full) {
  const out = {};

  let db = await Fennec.open(bytes);
  const next = rng(0x2545f491);
  const vs = vectors(size.vectors, size.dim, next);
  db.run(`create collection docs (n int, embed vector<${size.dim}> @hnsw(cosine))`);
  let t = performance.now();
  for (let i = 0; i < vs.length; i += 500) {
    await db.from('docs').insert(vs.slice(i, i + 500).map((embed, j) => ({ n: i + j, embed })));
  }
  out.build = performance.now() - t;
  const qs = vectors(size.queries, size.dim, rng(7));
  out.near = best(size.nearRounds, () => {
    for (const q of qs) db.run('get docs near embed $1 limit 10', [Array.from(q)]);
  }) / qs.length;

  db = await Fennec.open(bytes);
  db.run('create collection rows (n int, score float, title text @text)');
  const words = ['vector', 'index', 'search', 'browser', 'module', 'query', 'text', 'graph', 'order', 'match'];
  const tn = rng(11);
  for (let i = 0; i < size.rows; i += 1000) {
    await db.from('rows').insert(Array.from({ length: 1000 }, (_, j) => ({
      n: i + j,
      score: tn(),
      title: Array.from({ length: 6 }, () => words[Math.floor(tn() * 10)]).join(' '),
    })));
  }
  out.filter = best(size.rounds, () => db.run(`get rows where n > ${size.rows / 4} and score < 0.5 order score desc limit 20`));
  out.match = best(size.rounds, () => db.run('get rows match title "vector graph order" limit 10'));

  db = await Fennec.open(bytes);
  db.run(`create collection page (embed vector<${size.pageDim}>)`);
  const pn = rng(13);
  await db.from('page').insert(Array.from({ length: size.page }, () => ({ embed: Float32Array.from({ length: size.pageDim }, () => pn() - 0.5) })));
  out.json = best(size.rounds, () => db.run(`get page limit ${size.page}`));

  // A put of 1 000 128-dim rows as text, into a collection with a json
  // field beside the vector: what a list of numbers is read as is asked of
  // the schema there, and nowhere else.
  const pv = rng(17);
  const text = 'put t [' + Array.from({ length: size.puts }, (_, i) =>
    `{n: ${i}, embed: [${Array.from({ length: size.dim }, () => pv() - 0.5).join(', ')}]}`).join(', ') + ']';
  for (const [key, schema] of [['put', ''], ['putJson', ', meta json']]) {
    out[key] = best(size.rounds, () => {
      const d = db;
      d.run('drop collection if exists t');
      d.run(`create collection t (n int, embed vector<${size.dim}>${schema})`);
      d.run(text);
    });
  }
  return out;
}

/** `measure`'s figures as results cells: `[operation, size, ms]`. */
export function cells(out, size = SIZES.full) {
  return OPERATIONS.map(([key, name, over]) => [name, over(size), out[key]]);
}
