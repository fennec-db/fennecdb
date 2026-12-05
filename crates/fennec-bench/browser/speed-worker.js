// `make browser-speed`'s worker: one step of speed.py's plan, handed over by
// speed.html, which loads itself again after each. A page keeps its
// database in a dedicated worker, so this is where it is measured.
//
//   speed    the work `make wasm-speed` runs in Node (workload.mjs)
//   image    file-bench's rows (image.js) to about `mb` MB, kept in
//            IndexedDB by `persist` and in an OPFS file by `openFile`
//   restore  that image brought back in this fresh page: the clock starts
//            once `Fennec.open` has instantiated an empty module, as
//            `restore` or `openFile` is called, and stops when the first
//            query, `get docs count`, has answered
//   empty    both stores emptied

import { Fennec, persist, restore, openFile } from '/web/fennec.js';
import { cells, measure, SIZES } from '/crates/fennec-wasm/workload.mjs';
import { image, rowsFor } from './image.js';

const MODULE = '/web/fennec.wasm';
const DIM = 128;
const now = () => performance.now();
const key = (mb) => `browser-speed-${mb}`;
const file = (mb) => `browser-speed-${mb}.fennec`;

async function empty(mbs) {
  await new Promise((res) => {
    const req = indexedDB.deleteDatabase('fennecdb');
    req.onsuccess = req.onerror = req.onblocked = () => res();
  });
  const root = await navigator.storage.getDirectory();
  for (const mb of mbs) {
    for (const name of [file(mb), `${file(mb)}~`]) await root.removeEntry(name).catch(() => {});
  }
}

const steps = {
  async speed({ size }) {
    // The module as bytes, as Node's speed.mjs hands it over.
    const bytes = new Uint8Array(await (await fetch(MODULE)).arrayBuffer());
    return { cells: cells(await measure(bytes, SIZES[size]), SIZES[size]) };
  },

  async image({ mb, mbs }) {
    await empty(mbs);
    const rows = rowsFor(mb);
    let t = now();
    const bytes = await image(MODULE, rows, DIM);
    const built = now() - t;
    let db = await Fennec.open(MODULE);
    db.load(bytes);
    t = now();
    await persist(db, key(mb));
    const persisted = now() - t;
    db.close();
    db = await Fennec.open(MODULE);
    db.load(bytes);
    t = now();
    const kept = await openFile(db, file(mb));
    const written = now() - t;
    kept.close();
    db.close();
    const { usage, quota } = await navigator.storage.estimate();
    return { rows, bytes: bytes.length, built, persisted, written, usage, quota };
  },

  async restore({ store, mb }) {
    const rows = rowsFor(mb);
    const db = await Fennec.open(MODULE);
    let kept = null;
    const t = now();
    if (store === 'idb') await restore(db, key(mb));
    else kept = await openFile(db, file(mb));
    const count = db.rows('get docs count')[0].count;
    const ms = now() - t;
    kept?.close();
    db.close();
    if (count !== rows) throw new Error(`${count} rows restored of ${rows}`);
    return { ms, rows: count };
  },

  async empty({ mbs }) {
    await empty(mbs);
    return {};
  },
};

onmessage = async ({ data: step }) => {
  try {
    const result = await steps[step.kind](step);
    postMessage({ result: { ...result, agent: navigator.userAgent } });
  } catch (e) {
    postMessage({ error: { name: e?.name ?? 'Error', message: String(e?.stack ?? e) } });
  }
};
