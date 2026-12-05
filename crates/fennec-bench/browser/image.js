// The database whose image the browser benches keep: rows of a title and a
// 128-dim vector, put as text 500 at a time, the same rows from the same
// seed wherever it is built. 61 000 rows are file-bench's 32 MB image
// (file-worker.js); speed-worker.js builds 32 and 100 MB of them to
// restore (`make browser-speed`).

import { Fennec } from '/web/fennec.js';

/** A linear congruential generator: the same numbers for the same seed. */
export function rng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (Math.imul(s, 1664525) + 1013904223) >>> 0;
    return s / 2 ** 32;
  };
}

/** The rows an image of about `mb` megabytes holds: file-bench's 61 000 a 32. */
export const rowsFor = (mb) => Math.round((mb * 61000) / 32);

/** The image of a database of `rows` rows of `vector<dim>`, its module `module`. */
export async function image(module, rows, dim) {
  const db = await Fennec.open(module);
  db.run(`create collection docs (title text, v vector<${dim}>)`);
  const r = rng(1);
  for (let at = 0; at < rows; at += 500) {
    const batch = [];
    for (let i = at; i < Math.min(rows, at + 500); i++) {
      const v = Array.from({ length: dim }, () => (r() * 2 - 1).toFixed(4));
      batch.push(`{title: "row ${i}", v: [${v.join(',')}]}`);
    }
    db.run(`put docs [${batch.join(',')}]`);
  }
  const bytes = db.snapshot();
  db.close();
  return bytes;
}
