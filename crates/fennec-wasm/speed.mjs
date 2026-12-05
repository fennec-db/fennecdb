// How fast the browser module is, in Node: `make wasm-speed`, or
// `node crates/fennec-wasm/speed.mjs a.wasm b.wasm ...` to hold builds of it
// side by side -- a compiler option is taken only if it makes the module
// smaller without making it slower, and this is the slower half of that.
//
// Each module runs the same work in turn (workload.mjs, which a real
// browser's worker runs too: `make browser-speed`), and each figure is the
// best of its rounds, since what is compared is the code, not the
// machine's noise:
//   build   an HNSW graph of 10 000 x 128 clustered vectors, once
//   near    a query against it, `limit 10`
//   filter  a scan of 20 000 rows with a comparison and an order
//   match   BM25 over 20 000 short texts
//   json    a page of 200 768-dim vectors out of the module as JSON
//   put     1 000 128-dim rows put as text, and with a json field beside
import { readFile } from 'node:fs/promises';
import { measure } from './workload.mjs';

const paths = process.argv.slice(2);
if (paths.length === 0) paths.push(new URL('../../web/fennec.wasm', import.meta.url).pathname);
console.log('module'.padEnd(40), 'build ms'.padStart(9), 'near ms'.padStart(9), 'filter ms'.padStart(10), 'match ms'.padStart(9), 'json ms'.padStart(9), 'put ms'.padStart(8), 'put+json'.padStart(9));
for (const p of paths) {
  const m = await measure(await readFile(p));
  console.log(
    p.split('/').slice(-2).join('/').padEnd(40),
    m.build.toFixed(0).padStart(9),
    m.near.toFixed(3).padStart(9),
    m.filter.toFixed(2).padStart(10),
    m.match.toFixed(3).padStart(9),
    m.json.toFixed(2).padStart(9),
    m.put.toFixed(2).padStart(8),
    m.putJson.toFixed(2).padStart(9),
  );
}
