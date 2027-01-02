// End-to-end tests for the sync layer: a **real** server, real wasm.
//
// No mocks. Only a real stream can answer the questions asked here: does an
// optimistic row reconcile with the server id, is a row that leaves the
// shape deleted, is the local side really rolled back when the server
// rejects a write.
//
// Skipped when `web/fennec.wasm` (make wasm) or the `fennec-server` binary
// (cargo build) is missing.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { readFile, access, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { inspect } from 'node:util';
import { Fennec, sync, connect, from, inc, raw, restore, putState, unpersist, FennecError } from './fennec.js';
import { fennecTable, text, integer, index, rename } from './schema.js';
import { installIndexedDB } from './idb.fake.js';
import * as client from './client.js';
import { needs } from './ci-prereq.mjs';

const wasm = await readFile(new URL('./fennec.wasm', import.meta.url)).catch(() => null);
async function binary(name) {
  for (const p of [`../target/debug/${name}`, `../target/release/${name}`]) {
    const url = new URL(p, import.meta.url);
    try {
      await access(url);
      return url.pathname;
    } catch {
      /* not there */
    }
  }
  return null;
}
const bin = await binary('fennec-server');
const shardBin = await binary('fennec-shard');
needs(['web/fennec.wasm', wasm, 'make wasm'], ['fennec-server', bin, 'cargo build'], ['fennec-shard', shardBin, 'cargo build']);

const skip = !wasm
  ? 'no web/fennec.wasm (make wasm)'
  : !bin
    ? 'no fennec-server binary (cargo build)'
    : false;

// A test that times out never reaches its `finally`; that server would be
// left behind. Live ones are tracked here and killed for certain as the
// process exits.
const alive = new Set();
process.on('exit', () => {
  for (const p of alive) p.kill('SIGKILL');
});

/** Spawns a server binary and reads its HTTP address off stderr. */
async function listening(path, args, name) {
  const proc = spawn(path, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  alive.add(proc);
  const url = await new Promise((res, rej) => {
    let buf = '';
    // A bound only for a server that never starts, and it is killed then:
    // left running, its stderr kept the process from ever exiting, and a
    // run whose server started late -- 10 s on a starved machine -- hung
    // rather than fail.
    const timer = setTimeout(() => {
      alive.delete(proc);
      proc.kill('SIGKILL');
      rej(new Error(`server did not start: ${buf}`));
    }, 30000);
    proc.stderr.on('data', (d) => {
      buf += d;
      // A pattern that guarantees the line is **complete**. Matching only
      // `(http:\/\/\S+)` would match a half-written address
      // (`http://127.0.0.`) when stderr arrives in pieces -- and the URL
      // parser silently turns that into `127.0.0.0:80`, followed by a 10 s
      // connection timeout. The closing bracket says the line has ended.
      const m = buf.match(new RegExp(`${name} \\S+ listening on: (http://\\S+)\\s+\\[[^\\]]*\\]`));
      if (m) {
        clearTimeout(timer);
        res(m[1]);
      }
    });
    proc.on('exit', (c) => {
      clearTimeout(timer);
      rej(new Error(`server exited with ${c}: ${buf}`));
    });
  });
  const close = () => {
    alive.delete(proc);
    proc.kill('SIGKILL');
  };
  return { url, close };
}

/** Brings up an in-memory `fennec-server --http`; reads the address off stderr. */
async function server(extra = []) {
  const { url, close } = await listening(
    bin,
    ['--http', '127.0.0.1:0', ...extra],
    'fennec-http',
  );

  const run = async (query, params = []) => {
    const res = await fetch(`${url}/query`, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ query, params }),
    });
    const body = await res.json();
    if (!res.ok) throw new Error(body.error);
    return body;
  };

  await run(
    'create collection tasks (key text @hash, title text, status text @hash, priority int)',
  );
  await run(
    `put tasks [
       {key: "a", title: "one",   status: "open",   priority: 1},
       {key: "b", title: "two",   status: "open",   priority: 5},
       {key: "c", title: "three", status: "closed", priority: 3}
     ]`,
  );
  return { url, run, close };
}

async function open(url, opts = {}) {
  return sync({
    url,
    local: await Fennec.open(wasm),
    leader: false, // Node has no BroadcastChannel/locks; keep it simple
    shapes: [{ collection: 'tasks', where: { status: 'open' }, key: 'key' }],
    ...opts,
  });
}

/** Waits until the condition holds; fails with the last value if it never does. */
async function until(fn, what, ms = 5000) {
  const end = Date.now() + ms;
  let last;
  for (;;) {
    last = await fn();
    if (last) return last;
    if (Date.now() > end) assert.fail(`never happened: ${what} (last: ${JSON.stringify(last)})`);
    await new Promise((r) => setTimeout(r, 25));
  }
}

const opts = { skip, concurrency: false };

test('the seed fills the local replica with the shape', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    const rows = await db.from('tasks').order('priority').rows();
    assert.deepEqual(
      rows.map((r) => r.title),
      ['one', 'two'],
      'only what matches the shape (status = open)',
    );
    // Reads are local: they work with the server down too.
    s.close();
    assert.equal(await db.from('tasks').count(), 2);
  } finally {
    db.close();
    s.close();
  }
});

// A wait at the close or after it -- `pushed()` with a write unanswered,
// `ready()` before the seed -- is refused, where it waited for good. The
// runner's timeout stands for the hang the test is about.
test('a wait at the close or after it is refused', { ...opts, timeout: 60_000 }, async () => {
  const s = await server();
  const db = await open(s.url);
  // Port 0, where nothing listens: its seed never comes.
  const unseeded = await open('http://127.0.0.1:0');
  const closed = (p) => p.then(() => 'answered', (e) => e.message);
  try {
    await db.ready();
    db.setOnline(false);
    db.from('tasks').insert({ key: 'p', title: 'pending', status: 'open', priority: 9 }).catch(() => {});
    assert.equal(db.status()[0].pending, 1);
    const at = closed(db.pushed());
    const seed = closed(unseeded.ready());
    db.close();
    unseeded.close();
    assert.deepEqual(
      [await at, await closed(db.pushed()), await seed, await closed(unseeded.ready())],
      [
        'closed before its writes were answered',
        'closed before its writes were answered',
        'closed before every shape was seeded',
        'closed before every shape was seeded',
      ],
    );
    assert.equal(db.status()[0].pending, 1);
  } finally {
    db.close();
    unseeded.close();
    s.close();
  }
});

// A seed past a mebibyte comes in parts, each held aside until the last
// lands them in one block: a live query over the shape is handed none of
// the rows or all of them, never a part, and `subscribe` hands each part on
// with its number.
test('a seed in parts lands whole, and a live query never sees part of it', opts, async () => {
  const s = await server();
  const N = 12_000;
  for (let i = 0; i < N; i += 2_000) {
    const docs = [];
    for (let j = i; j < i + 2_000; j++) docs.push({ key: `k${j}`, title: `${'t'.repeat(120)}${j}`, status: 'open', priority: j });
    await s.run('put tasks $1', [docs]);
  }
  const parts = [];
  const remote = connect(s.url);
  const unsubscribe = remote.subscribe('tasks', { status: 'eq.open' }, (ev) => ev.type === 'seed' && parts.push(ev));
  const db = await open(s.url);
  const seen = [];
  let stop = () => {};
  try {
    // Looking from the moment the replica holds the collection, made from
    // the server's schema before the stream opens.
    await until(() => db.local.schemas().some((c) => c.name === 'tasks'), 'the collection made');
    stop = db.live(db.from('tasks'), (rows) => seen.push(rows.length));
    await db.ready();
    await until(() => seen.at(-1) === N + 2, 'the live query handed the whole seed');
    assert.ok(seen.every((n) => n === 0 || n === N + 2), JSON.stringify(seen));
    assert.equal(await db.from('tasks').count(), N + 2);
    await until(() => parts.at(-1)?.more === false, 'every part subscribed to');
    assert.ok(parts.length >= 2, `${parts.length} parts`);
    assert.deepEqual(parts.map((p) => p.part), parts.map((_, i) => i));
    assert.equal(parts.reduce((n, p) => n + p.rows.length, 0), N + 2);
    // A write after it comes as a change over the rows it landed.
    await s.run('put tasks {key: "z", title: "after", status: "open", priority: 0}');
    await until(async () => (await db.from('tasks').count()) === N + 3, 'the change after the seed');
  } finally {
    stop();
    unsubscribe();
    db.close();
    s.close();
  }
});

// A page that ended while a seed of several parts landed -- a replica in a
// file holds each statement as it lands -- left its shape's row saying so:
// opened again, the shape reads none of its rows before anything reads it,
// the row of a write not yet answered kept, and is no longer seeded, so its
// stream opens for the whole shape.
test('a landing of parts cut short empties the shape as the replica opens', opts, async () => {
  const s = await server();
  let db = await open(s.url);
  let bytes;
  try {
    await db.ready();
    assert.equal(await db.from('tasks').count(), 2);
    s.close();
    // Applied at once; its promise waits for a server that is gone.
    db.from('tasks').insert({ key: 'p', title: 'pending', status: 'open' }).catch(() => {});
    const [shape] = db.local.run('get _sync_shapes').rows;
    db.local.run('put _sync_shapes {id: $1, collection: $2, shape: $3, cursor: -1, seeded: false}', [shape.id, shape.collection, shape.shape]);
    bytes = db.local.snapshot();
  } finally {
    db.close();
  }
  const local = await Fennec.open(wasm);
  local.load(bytes);
  // The server it names is not there: nothing comes before the reads.
  db = await sync({ url: 'http://127.0.0.1:1', local, leader: false, shapes: [{ collection: 'tasks', where: { status: 'open' }, key: 'key' }] });
  try {
    assert.deepEqual((await db.from('tasks').rows()).map((r) => r.title), ['pending']);
    assert.equal(db.status()[0].seeded, false);
    assert.equal(db.local.run('get _sync_shapes').rows[0].cursor, 0);
  } finally {
    db.close();
  }
});

/**
 * A process of its own running `script`, an ES module's text, with its
 * module memory capped at `pages` (`--wasm-max-mem-pages` caps every memory
 * of a process), handed `args`; its stdout read a line at a time.
 */
function capped(pages, script, args) {
  const proc = spawn(process.execPath, [`--wasm-max-mem-pages=${pages}`, '--input-type=module', '-e', script, ...args], { stdio: ['pipe', 'pipe', 'pipe'] });
  alive.add(proc);
  let stderr = '';
  proc.stderr.on('data', (d) => (stderr += d));
  const out = proc.stdout.setEncoding('utf8')[Symbol.asyncIterator]();
  let buf = '';
  const line = async () => {
    for (;;) {
      const at = buf.indexOf('\n');
      if (at >= 0) {
        const l = buf.slice(0, at);
        buf = buf.slice(at + 1);
        return l;
      }
      const { value, done } = await out.next();
      if (done) assert.fail(`the child ended: ${stderr}`);
      buf += value;
    }
  };
  const close = () => {
    alive.delete(proc);
    proc.kill('SIGKILL');
  };
  return { proc, line, close };
}

/** What a capped child imports: the client and the module, by URL. */
const childImports = `
  import { readFileSync } from 'node:fs';
  import { sync, Fennec } from ${JSON.stringify(new URL('./fennec.js', import.meta.url).href)};
  const wasm = readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)}));
  let capped = false;
  try { new WebAssembly.Memory({ initial: 0 }).grow(513); } catch { capped = true; }
  // The module's memory, as its instance hands it out, for its size in MiB:
  // fennecdb's alone. Node 22's fetch instantiates its HTTP parser (llhttp)
  // through this too, at the first request: taken as the last instance's,
  // the gauge read the parser's 3 pages, and a page filling to 20 MiB wrote
  // on until the memory itself was full.
  const instantiate = WebAssembly.instantiate;
  let memory;
  WebAssembly.instantiate = async (...a) => {
    const r = await instantiate(...a);
    const { exports } = r.instance ?? r;
    if (exports.fennec_alloc) memory = exports.memory;
    return r;
  };
  const mib = () => memory.buffer.byteLength / 2 ** 20;
  const noWrites = (url, init = {}) => (init.method ?? 'GET') !== 'GET' ? Promise.reject(new TypeError('fetch failed')) : fetch(url, init);
`;

// A page's module has the memory its browser lets it grow to, and no more:
// a seed or a write past it ended the module (a trap), every database in it
// lost. Node caps the memory for a whole process (`--wasm-max-mem-pages`),
// so the replica runs in a process of its own, capped at 512 pages (32 MiB),
// told by its stdin when to come back online: seeded, its write kept
// pending by a fetch that sends no write, it goes offline while the server takes 48
// MiB of rows -- past the ring, so it is seeded again -- and once back, the
// seed is refused before anything of it lands: its error names the memory,
// the replica holds its rows, cursor and pending write as they were, the
// module answers, and the stream waits for `setOnline(true)` rather than
// fetch the whole shape again. Then the page writes 500 rows at a time to
// 20 MiB, and 8 000 at once: 3.7 MB of text, whose token list, doubling to
// 6.3 MB, and values, made a few bytes at a time, trapped -- read past the
// memory, the statement is refused before it runs, and the module answers
// on, a write that takes away landing and the next that fits too.
test("a seed or a write past the module's memory is refused, the replica as it was", opts, async () => {
  const s = await server(['--changes', '64']);
  const child = `${childImports}
    import { createInterface } from 'node:readline';
    const lines = createInterface({ input: process.stdin })[Symbol.asyncIterator]();
    let opened = 0;
    const errors = [];
    let refused;
    const seen = new Promise((res) => { refused = res; });
    const counted = (url, init) => {
      if (String(url).includes('/tasks/changes')) opened++;
      return noWrites(url, init);
    };
    const local = await Fennec.open(wasm);
    const db = await sync({
      url: process.argv[1], local, leader: false, fetch: counted,
      shapes: [{ collection: 'tasks', where: { status: 'open' }, key: 'key' }],
      // The first error the network made none of: its writes are sent nowhere.
      onError: (e) => { if (!/fetch failed/.test(e.message)) errors.push(e.message) === 1 && refused(); },
    });
    await db.ready();
    db.from('tasks').insert({ key: 'p', title: 'pending', status: 'open', priority: 9 }).catch(() => {});
    const state = () => ({
      keys: local.rows('get tasks select key order key limit 10').map((r) => r.key),
      n: local.rows('get tasks count')[0].count,
      cursor: db.status()[0].cursor,
      seeded: db.status()[0].seeded,
      pending: db.status()[0].pending,
    });
    const before = state();
    db.setOnline(false);
    process.stdout.write('offline\\n');
    await lines.next();
    db.setOnline(true);
    await seen;
    const refusedAt = Date.now();
    const after = state();
    const status = db.status()[0];
    const row = (i) => ({ key: 'w' + i, title: 'w'.repeat(400) + i, status: 'open', priority: i });
    // A write's promise settles once the server answers, which none is:
    // one the replica refused has settled before the next task.
    const local1 = (p) => Promise.race([p.then(() => null, (e) => e.message), new Promise((res) => setImmediate(() => res(null)))]);
    let landed = 0, warmRefused = null;
    while (mib() < 20 && !warmRefused) {
      warmRefused = await local1(db.from('tasks').insert(Array.from({ length: 500 }, (_, i) => row(landed + i))));
      if (!warmRefused) landed += 500;
    }
    const beforeWrite = state();
    const at = mib();
    const writeRefused = await local1(db.from('tasks').insert(Array.from({ length: 8000 }, (_, i) => row(landed + i))));
    const afterWrite = state();
    const gone = await local1(db.from('tasks').where('key', '=', 'w0').delete());
    const small = await local1(db.from('tasks').insert({ key: 'q', title: 'q', status: 'open', priority: 1 }));
    // The stream's first wait is 250 ms and a third more at most: a stream
    // that went again on its own has by a second past the refusal.
    await new Promise((res) => setTimeout(res, Math.max(0, 1000 - (Date.now() - refusedAt))));
    process.stdout.write(JSON.stringify({
      capped, before, after, error: errors[0], status: status.error, connected: status.connected,
      opened, landed, warmRefused, at, writeRefused, beforeWrite, afterWrite, gone, small, last: state(),
    }) + '\\n');
    db.close();
    process.exit(0);
  `;
  const { proc, line, close } = capped(512, child, [s.url]);
  try {
    assert.equal(await line(), 'offline');
    for (let i = 0; i < 100_000; i += 5_000) {
      const docs = [];
      for (let j = i; j < i + 5_000; j++) docs.push({ key: `k${j}`, title: `${'t'.repeat(400)}${j}`, status: 'open', priority: j });
      await s.run('put tasks $1', [docs]);
    }
    proc.stdin.write('go\n');
    const r = JSON.parse(await line());
    assert.equal(r.capped, true, 'the child is capped: a memory grown past it is refused');
    assert.deepEqual(r.before.keys, ['a', 'b', 'p']);
    assert.equal(r.before.pending, 1);
    assert.ok(r.before.cursor > 0 && r.before.seeded, JSON.stringify(r.before));
    assert.match(r.error, /^the seed of `tasks` is \d+\.\d MiB of rows, past what the module's memory can grow to hold: the replica is kept as it was$/);
    assert.deepEqual(r.after, r.before, 'the replica as it was');
    assert.match(r.status, /the module's memory/);
    assert.equal(r.connected, false);
    assert.equal(r.opened, 2, 'the stream opened at the start and once back online, and not again after the refusal');
    assert.equal(r.warmRefused, null, `${r.landed} rows landed, the memory at ${r.at} MiB`);
    assert.ok(r.at >= 20 && r.beforeWrite.n === r.landed + 3, `${r.landed} rows landed, the memory at ${r.at} MiB`);
    assert.match(r.writeRefused, /^quota: the module's memory, \d+ MiB, has no room for the write: it is put back$/);
    assert.deepEqual(r.afterWrite, r.beforeWrite, 'the write past the memory put back whole');
    assert.equal(r.gone, null, 'a write that takes away lands');
    assert.equal(r.small, null, 'a write that fits lands after it');
    assert.equal(r.last.n, r.afterWrite.n, 'one row deleted, one written');
    assert.equal(r.last.pending, r.afterWrite.pending + 2);
  } finally {
    close();
    s.close();
  }
});

// A seed whose text the memory has room for, landing more than it: 40 000
// rows of a 256-dim vector are 20 MiB of text and 40 of `f32`s. The landing
// runs out a part in: refused there by the module, never a trap -- doubled
// from 4 MiB to 8, the store's segment trapped where the memory had no room
// for it -- and the shape is emptied, never half seeded, the module
// answering on and the stream waiting for `setOnline(true)`.
test("a seed that runs out of the module's memory as it lands empties the shape, the module answering on", opts, async () => {
  const s = await server();
  await s.run('create collection vecs (key text @hash, e vector<256>)');
  const zero = Array(256).fill(0);
  for (let i = 0; i < 40_000; i += 5_000) {
    await s.run('put vecs $1', [Array.from({ length: 5_000 }, (_, j) => ({ key: `v${i + j}`, e: zero }))]);
  }
  const child = `${childImports}
    let opened = 0, refused;
    const errors = [];
    const seen = new Promise((res) => { refused = res; });
    const local = await Fennec.open(wasm);
    const db = await sync({
      url: process.argv[1], local, leader: false,
      fetch: (url, init) => { if (String(url).includes('/vecs/changes')) opened++; return noWrites(url, init); },
      shapes: [{ collection: 'vecs', key: 'key' }],
      onError: (e) => { if (!/fetch failed/.test(e.message)) errors.push(e.message) === 1 && refused(); },
    });
    await seen;
    // A second for the stream to open again on its own, which it must not.
    // How long the timer took is not asserted: Node fires it by the loop's
    // cached clock, so Date.now() can read 999 ms after a 1000 ms timer
    // (seen in a merge group, 20 Dec).
    await new Promise((res) => setTimeout(res, 1000));
    const { cursor, seeded, connected } = db.status()[0];
    process.stdout.write(JSON.stringify({
      capped, error: errors[0], cursor, seeded, connected, opened,
      n: local.rows('get vecs count')[0].count,
      shape: local.rows('get _sync_shapes select cursor, seeded'),
    }) + '\\n');
    db.close();
    process.exit(0);
  `;
  const { line, close } = capped(512, child, [s.url]);
  try {
    const r = JSON.parse(await line());
    assert.equal(r.capped, true);
    assert.match(r.error, /^quota: the module's memory, \d+ MiB, has no room for the write: it is put back$/);
    assert.equal(r.n, 0, 'the shape emptied, never half seeded');
    assert.deepEqual([r.cursor, r.seeded, r.connected], [0, false, false]);
    assert.deepEqual(r.shape, [{ cursor: 0, seeded: false }]);
    assert.equal(r.opened, 1, 'not opened again on its own');
  } finally {
    close();
    s.close();
  }
});

// A named statement is the server's: the replica holds its shapes' rows, not
// the statements, so its local database refuses a call in the sync's words
// and the call goes through the HTTP client -- what it wrote comes back
// through the shapes' streams like any server write.
test('a call goes to the server through the remote, and the replica refuses it', opts, async () => {
  const s = await server();
  await s.run("create statement close_task($key text) public as set tasks {status: 'closed'} where key = $key require 1 else 'no such task'");
  const db = await open(s.url);
  try {
    await db.ready();
    const refused = /a synced database runs no named statement/;
    await assert.rejects(db.local.call('close_task', { key: 'a' }), refused);
    assert.throws(() => db.local.run('call close_task {key: "a"}'), refused);
    assert.equal((await s.run('get tasks where status = "open" count'))[0].count, 2);

    const done = await db.remote.call('close_task', { key: 'a' }, { idempotencyKey: 'close-a' });
    assert.equal(done.kind, 'affected');
    assert.equal(done.count, 1);
    await until(async () => (await db.from('tasks').count()) === 1, 'the closed task leaves the shape');
    // Once: the key replays the first answer, and a task that is not there is the statement's reason.
    const again = await db.remote.call('close_task', { key: 'a' }, { idempotencyKey: 'close-a' });
    assert.equal(again.replayed, true);
    await assert.rejects(
      db.remote.call('close_task', { key: 'zzz' }),
      (e) => e instanceof FennecError && e.status === 412 && e.reason === 'no such task',
    );
  } finally {
    db.close();
    s.close();
  }
});

test('a collated field syncs in its collation, the replica handed the data it needs', opts, async () => {
  const s = await server();
  await s.run('create collection people (key text @hash, name text collate und @sorted)');
  await s.run('put people [{key: "1", name: "Ζωή"}, {key: "2", name: "anna"}, {key: "3", name: "Борис"}, {key: "4", name: "Bora"}]');
  const fetched = [];
  const db = await sync({
    url: s.url,
    local: await Fennec.open(wasm, {
      collation: (name) => {
        fetched.push(name);
        return readFile(new URL(`./collate/${name}.bin`, import.meta.url));
      },
    }),
    leader: false,
    shapes: [{ collection: 'people', key: 'key' }],
  });
  const names = async () => (await db.from('people').select('name').order('name').rows()).map((r) => r.name);
  try {
    // The seed needed Greek and Cyrillic, and the replica's field orders as
    // the server's does: by the collation, not the bytes.
    await db.ready();
    assert.deepEqual(await names(), ['anna', 'Bora', 'Ζωή', 'Борис']);
    // An optimistic write whose text needs data the replica has not got
    // waits for it, then shows up.
    await db.from('people').insert({ name: '山田' });
    assert.deepEqual(await names(), ['anna', 'Bora', 'Ζωή', 'Борис', '山田']);
    assert.deepEqual(fetched.sort(), ['cyrillic', 'greek', 'han']);
    await until(async () => (await s.run('get people')).length === 5, 'the server has the write');
  } finally {
    db.close();
    s.close();
  }
});

test('a nocase field syncs compared by its fold, as the server compares it', opts, async () => {
  const s = await server();
  await s.run('create collection users (key text @hash, email text nocase @unique, n int)');
  await s.run('put users [{key: "1", email: "Straße@X.com", n: 1}, {key: "2", email: "bob@x.com", n: 2}]');
  const db = await sync({ url: s.url, local: await Fennec.open(wasm), leader: false, shapes: [{ collection: 'users', key: 'key' }] });
  try {
    await db.ready();
    // The replica's `=` and its `@unique` index fold as the server's: a
    // replica made of a plain text field found nothing here.
    const row = await db.from('users').where('email', 'STRASSE@x.COM').first();
    assert.equal(row?.email, 'Straße@X.com', 'kept as written');
    assert.deepEqual((await db.from('users').select('n').order('email').rows()).map((r) => r.n), [2, 1]);
  } finally {
    db.close();
    s.close();
  }
});

test('a text index beside a unique one syncs: the replica searches, the server refuses the duplicate', opts, async () => {
  const s = await server();
  await s.run('create collection users (key text @hash, email text nocase @unique @text, n int)');
  await s.run('put users [{key: "1", email: "sami@x.io", n: 1}, {key: "2", email: "bob@x.io", n: 2}]');
  const db = await sync({ url: s.url, local: await Fennec.open(wasm), leader: false, shapes: [{ collection: 'users', key: 'key' }] });
  try {
    await db.ready();
    // The replica's collection keeps the text index beside the other.
    assert.deepEqual(db.local.rows('get users select key match email "bob"').map((r) => r.key), ['2']);
    // A second `SAMI@x.io` is the server's to refuse, and put back here.
    await assert.rejects(db.from('users').insert({ key: '3', email: 'SAMI@x.io', n: 3 }), /is unique/);
    assert.equal(await db.from('users').count(), 2);
  } finally {
    db.close();
    s.close();
  }
});

test('a write on the server lands on the subscriber', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    await s.run('put tasks {key: "d", title: "four", status: "open", priority: 9}');
    await until(async () => (await db.from('tasks').count()) === 3, '3 rows');
    const row = await db.from('tasks').where('key', 'd').first();
    assert.equal(row.title, 'four');
  } finally {
    db.close();
    s.close();
  }
});

test('a row that leaves the shape is deleted locally', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    await s.run('set tasks {status: "closed"} where key = "a"');
    await until(async () => (await db.from('tasks').count()) === 1, 'the row left the shape');
    assert.equal(await db.from('tasks').where('key', 'a').first(), null);
  } finally {
    db.close();
    s.close();
  }
});

// A list's texts are the shape's whatever they hold: joined by commas alone,
// `Doe, Jane` was two names, and the replica followed the rows of each.
test("a shape's in follows the texts it lists, whatever they hold", opts, async () => {
  const listed = [
    'Doe, Jane', '(one)', ' padded', 'padded\u0085', '\ufeffmark', '', '"said"', 'C:\\a,b',
    'plain', 'two words', '5" pipe', 'C:\\d', 'Smith (Jr)', 'two)', '(three', 'b) (a', 'f(a,b)',
  ];
  const others = ['Doe', 'Jane', 'one', 'padded', 'mark', 'said', 'C:\\\\a,b', 'other', 'Smith', 'two'];
  const s = await server();
  const docs = [...listed, ...others].map((title) => ({ title, status: 'named' }));
  await s.run('put tasks $1', [docs]);
  // A text is quoted by its place in the list, and by the brackets of the others.
  const alone = listed.filter((title) => !['(three', 'b) (a'].includes(title));
  const lists = [
    listed, alone, ['(one)'], ['Smith (Jr)'], ['two)', 'plain', '(three', 'two words'], ['plain', '(three'], [''],
  ];
  try {
    for (const list of lists) {
      assert.deepEqual(await followed(s.url, { in: list }), [...list].sort(), JSON.stringify(list));
    }
    assert.deepEqual(await followed(s.url, { not: { in: listed } }), [...others].sort());
  } finally {
    s.close();
  }
});

// JavaScript writes 2 ** 60 as 1152921504606847000, which is another int.
test("a shape's number follows the rows of the int it is", opts, async () => {
  const s = await server();
  await s.run('create collection wide (n int, x float)');
  await s.run('put wide [{n: 1152921504606846976, x: 0.1}, {n: 1152921504606847000, x: 1e300}, {n: 5, x: 5}]');
  try {
    for (const [where, ids] of [
      [{ n: 2 ** 60 }, [1]],
      [{ n: 2n ** 60n }, [1]],
      [{ n: { in: [5, 2 ** 60] } }, [1, 3]],
      [{ n: { gt: 2 ** 60 } }, [2]],
      [{ x: 0.1 }, [1]],
      [{ x: 1e300 }, [2]],
    ]) {
      const db = await open(s.url, { shapes: [{ collection: 'wide', where }] });
      try {
        await db.ready();
        assert.deepEqual((await db.from('wide').order('id').rows()).map((r) => r.id), ids, String(Object.values(where)[0]));
      } finally {
        db.close();
      }
    }
  } finally {
    s.close();
  }
});

/** The titles a shape of the `named` tasks by `title` seeds; the error its stream is refused by, thrown. */
async function followed(url, title) {
  let refused;
  const stopped = new Promise((_, fail) => (refused = fail));
  const db = await open(url, {
    shapes: [{ collection: 'tasks', where: { status: 'named', title } }],
    onError: refused,
  });
  try {
    // A stream refused is told by `onError` alone, `ready()` waiting on.
    await Promise.race([db.ready(), stopped]);
    return (await db.from('tasks').rows()).map((r) => r.title).sort();
  } finally {
    db.close();
  }
}

// `like` is SQL's pattern, as FennecQL's is, which has no escape: a star and
// a backslash in it are its own. `contains` is `~`.
test("a shape's like is a pattern and its contains a part of a text", opts, async () => {
  const s = await server();
  const titles = ['old', 'older', 'OLD', 'bold', '5*', '55', 'C:\\x', 'C:x'];
  await s.run('put tasks $1', [titles.map((title) => ({ title, status: 'named' }))]);
  try {
    for (const [title, want] of [
      [{ like: 'old%' }, ['old', 'older']],
      [{ like: '5*' }, ['5*']],
      [{ like: 'C:\\%' }, ['C:\\x']],
      [{ contains: 'LD' }, ['OLD', 'bold', 'old', 'older']],
      [{ '~': '*' }, ['5*']],
      [{ not: { like: '%l%' } }, ['5*', '55', 'C:\\x', 'C:x', 'OLD']],
    ]) assert.deepEqual(await followed(s.url, title), want, JSON.stringify(title));
  } finally {
    s.close();
  }
});

// What a shape says is whose rows a device gets: a query was read for its
// collection alone, a `were` passed over and an empty condition no
// condition, and each synced every row there is.
test('a shape is read whole or refused, before anything is asked of the server', opts, async () => {
  let asked = 0;
  const refused = (shape, message) =>
    assert.rejects(open('http://127.0.0.1:0', { shapes: [shape], fetch: async () => (asked++, new Response('{}')) }), (e) => {
      assert.ok(e instanceof FennecError, String(e.stack));
      assert.equal(e.message, message);
      return true;
    });
  const query = 'a shape must be `{ collection, where?, select?, key? }`, not a query';
  await refused(from('tasks').where('status', 'open'), query);
  await refused(from('tasks'), query);
  const takes = 'a shape takes `collection`, `where`, `select` and `key`, not';
  await refused({ collection: 'tasks', were: { status: 'open' } }, `${takes} \`were\` -- did you mean \`where\`?`);
  await refused({ collection: 'tasks', limit: 100 }, `${takes} \`limit\``);
  await refused({ collection: 'tasks', where: { status: {} } }, 'empty condition object (field: status)');
  await refused({ collection: 'tasks', where: { status: 'open', key: new Map([['eq', 'a']]) } }, 'empty condition object (field: key)');
  const fields = "expected an object of fields as a shape's condition, not a";
  await refused({ collection: 'tasks', where: Promise.resolve({ status: 'open' }) }, `${fields} Promise: await it first`);
  await refused({ collection: 'tasks', where: new URLSearchParams('status=open') }, `${fields} URLSearchParams`);
  await refused({ collection: 'tasks', where: { status: () => 'open' } }, 'status is a function -- did you mean to call it?');
  await refused({ collection: 'tasks', where: { priority: { gt: NaN } } }, "priority is NaN, a number JSON cannot carry -- did you mean 'null'?");
  for (const select of ['title', [], { title: true }, '', 0, false]) await refused({ collection: 'tasks', select }, "a shape's `select` is a list of the fields it takes, one at least");
  await refused({ collection: 'tasks', key: '' }, 'invalid field name: ""');
  // Named by a symbol, as Sequelize names its operators, it was every row.
  const Op = { or: Symbol.for('or'), gte: Symbol.for('gte') };
  await refused({ collection: 'tasks', where: { [Op.or]: [{ status: 'open' }] } }, "expected an object of fields as a shape's condition: Symbol(or) is no field's name");
  await refused({ collection: 'tasks', where: { priority: { lt: 5, [Op.gte]: 1 } } }, 'unknown operator `Symbol(gte)` in shape (field: priority)');
  assert.equal(asked, 0);
  // Every row, said so.
  const s = await server();
  const db = await open(s.url, { shapes: [{ collection: 'tasks', where: {}, select: ['title'], key: undefined, limit: undefined }] });
  try {
    await db.ready();
    assert.deepEqual(await db.from('tasks').select('title', 'status').rows(), [
      { title: 'one', status: null }, { title: 'two', status: null }, { title: 'three', status: null },
    ]);
  } finally {
    db.close();
    s.close();
  }
});

test('an optimistic insert shows up at once, then reconciles with the server id', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    const p = db.from('tasks').insert({ title: 'new', status: 'open', priority: 2 });

    // It must already be in the local store, without waiting for the server.
    const immediately = await db.from('tasks').where('title', 'new').first();
    assert.ok(immediately, 'the optimistic row must show up at once');
    assert.ok(immediately.id >= 2 ** 52, 'the temporary id is far from the server range');

    await p;
    // Once the real row arrives over the subscription, the temporary one
    // must drop: a single copy.
    const reconciled = await until(async () => {
      const rows = await db.from('tasks').where('title', 'new').rows();
      return rows.length === 1 && rows[0].id < 2 ** 52 ? rows : false;
    }, 'the temporary id was replaced by the server id');
    assert.equal(reconciled.length, 1, 'no duplicate must remain');
    assert.ok(reconciled[0].key, 'the key must have been generated on its own');
  } finally {
    db.close();
    s.close();
  }
});

test('when the server refuses, the local side is rolled back exactly', opts, async () => {
  const s = await server();
  // A transport that refuses writes: the only honest way to force the error
  // path *without* breaking the server. A 403, since a 5xx is not a
  // refusal: the write waits and goes again.
  let reject = false;
  const db = await open(s.url, {
    fetch: (u, init) => {
      if (reject && init?.method === 'POST') {
        return Promise.resolve(
          new Response(JSON.stringify({ error: 'nope' }), {
            status: 403,
            headers: { 'content-type': 'application/json' },
          }),
        );
      }
      return fetch(u, init);
    },
  });
  try {
    await db.ready();
    reject = true;

    await assert.rejects(
      () => db.from('tasks').where('key', 'a').update({ title: 'BROKEN' }),
      /nope/,
    );
    assert.equal(
      (await db.from('tasks').where('key', 'a').first()).title,
      'one',
      'the update must be rolled back',
    );

    await assert.rejects(() => db.from('tasks').where('key', 'b').delete(), /nope/);
    assert.equal(await db.from('tasks').count(), 2, 'the delete must be rolled back');

    await assert.rejects(
      () => db.from('tasks').insert({ title: 'ghost', status: 'open' }),
      /nope/,
    );
    assert.equal(
      await db.from('tasks').where('title', 'ghost').first(),
      null,
      'the optimistic insert must be rolled back',
    );
  } finally {
    db.close();
    s.close();
  }
});

test('a server error keeps the write, and it lands once the server is back', opts, async () => {
  const s = await server();
  let failing = 0;
  const keys = [];
  const db = await open(s.url, {
    fetch: (u, init) => {
      if (init?.method === 'POST') {
        keys.push(init.headers['idempotency-key']);
        if (failing > 0) {
          failing--;
          return Promise.resolve(new Response('{"error":"down"}', { status: 503 }));
        }
      }
      return fetch(u, init);
    },
  });
  try {
    await db.ready();
    failing = 1;
    const p = db.from('tasks').where('key', 'a').update({ title: 'KEPT' });
    assert.equal((await db.from('tasks').where('key', 'a').first()).title, 'KEPT');
    // 250 ms of backoff, then sent again under the same key.
    assert.equal(await p, 1);
    assert.equal(keys.length, 2);
    assert.equal(keys[0], keys[1], 'the retry carries the key it was sent with');
    await until(async () => (await s.run('get tasks where title = "KEPT"')).length === 1, 'the server has it');
    assert.equal((await db.from('tasks').where('key', 'a').first()).title, 'KEPT', 'never put back');
    await db.pushed();
    assert.equal(db.status()[0].pending, 0);
  } finally {
    db.close();
    s.close();
  }
});

test('a live query re-runs on every change', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    const seen = [];
    const stop = db.live(db.from('tasks').order('priority'), (rows) =>
      seen.push(rows.map((r) => r.title)),
    );
    await db.flush();
    assert.deepEqual(seen.at(-1), ['one', 'two'], 'the first value arrives right away');

    await s.run('put tasks {key: "d", title: "four", status: "open", priority: 0}');
    await until(
      () => seen.at(-1)?.length === 3,
      'the live query re-ran on the remote change',
    );
    assert.deepEqual(seen.at(-1), ['four', 'one', 'two'], 'the ordering is kept');

    stop();
    const count = seen.length;
    await s.run('put tasks {key: "e", title: "five", status: "open", priority: 7}');
    await until(async () => (await db.from('tasks').count()) === 4, 'the new row landed');
    await db.flush();
    assert.equal(seen.length, count, 'not called after the subscription ends');
  } finally {
    db.close();
    s.close();
  }
});

test('a batch goes in a single round trip', opts, async () => {
  const s = await server();
  let posts = 0;
  const db = await open(s.url, {
    fetch: (u, init) => {
      if (init?.method === 'POST') posts++;
      return fetch(u, init);
    },
  });
  try {
    await db.ready();
    posts = 0;
    const n = await db.batch(async (t) => {
      await t.from('tasks').insert({ title: 'x', status: 'open', priority: 1 });
      await t.from('tasks').insert({ title: 'y', status: 'open', priority: 2 });
      await t.from('tasks').where('key', 'a').update({ title: 'ONE' });
    });
    assert.equal(n, 3);
    assert.equal(posts, 1, 'three statements, one request');
    await until(async () => (await db.from('tasks').count()) === 4, 'two rows were added');
    assert.equal((await db.from('tasks').where('key', 'a').first()).title, 'ONE');
  } finally {
    db.close();
    s.close();
  }
});

test('on error a batch rolls the local side back from end to start', opts, async () => {
  const s = await server();
  // Local and remote are the same engine: a statement that passes locally
  // passes on the server too. So the honest way to force "the server
  // rejected it" is the transport -- not breaking the server.
  let reject = false;
  const db = await open(s.url, {
    fetch: (u, init) => {
      if (reject && String(u).endsWith('/batch')) {
        return Promise.resolve(
          new Response(JSON.stringify({ error: 'nope', completed: 1 }), {
            status: 409,
            headers: { 'content-type': 'application/json' },
          }),
        );
      }
      return fetch(u, init);
    },
  });
  try {
    await db.ready();
    const before = (await db.from('tasks').order('key').rows()).map((r) => r.title);
    reject = true;

    await assert.rejects(
      () =>
        db.batch(async (t) => {
          await t.from('tasks').where('key', 'a').update({ title: 'CHANGED' });
          await t.from('tasks').insert({ title: 'new', status: 'open', priority: 1 });
          await t.from('tasks').where('key', 'b').delete();
        }),
      /nope/,
    );

    const after = (await db.from('tasks').order('key').rows()).map((r) => r.title);
    assert.deepEqual(after, before, 'the whole batch must be rolled back');
  } finally {
    db.close();
    s.close();
  }
});

test('a batch that fails lands none of it, and says so', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    // The second statement fails on the server (a field that does not
    // exist). A batch is one block: the first one's write is put back, and
    // the response says nothing was applied -- which is what the sync
    // layer's own rollback of the whole batch assumes.
    const res = await fetch(`${s.url}/batch`, {
      method: 'POST',
      headers: { 'content-type': 'application/x-ndjson' },
      body: [
        JSON.stringify({ query: 'put tasks {title: $1, status: $2}', params: ['x', 'open'] }),
        JSON.stringify({ query: 'put tasks {nosuchfield: $1}', params: [1] }),
      ].join('\n'),
    });
    const body = await res.json();
    assert.equal(res.ok, false);
    assert.equal(body.completed, 0, 'what was applied must be in the response');
    // A write after it lands, and the first statement's never did.
    await s.run('put tasks {key: $1, title: $2, status: $3, priority: $4}', ['z', 'after', 'open', 1]);
    await until(async () => (await db.from('tasks').where('title', 'after').first()) !== null,
      'the write after it arrives');
    assert.equal(await db.from('tasks').where('title', 'x').first(), null, 'the first statement landed');
  } finally {
    db.close();
    s.close();
  }
});

test('a collection without a shape cannot be queried locally', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    assert.throws(() => db.from('missing'), FennecError);
    assert.throws(() => db.from('missing'), /no shape for/);
  } finally {
    db.close();
    s.close();
  }
});

test('the cursor state is reported', opts, async () => {
  const s = await server();
  const db = await open(s.url);
  try {
    await db.ready();
    const [st] = db.status();
    assert.equal(st.collection, 'tasks');
    assert.equal(st.seeded, true);
    assert.ok(st.cursor > 0, 'the cursor must have advanced');
    assert.equal(st.pending, 0);
  } finally {
    db.close();
    s.close();
  }
});

test('a dropped connection resumes from the cursor, it does not reseed', opts, async () => {
  const s = await server();
  let seeds = 0;
  const db = await open(s.url, {
    fetch: async (u, init) => {
      if (String(u).includes('/changes')) seeds += String(u).includes('since=') ? 0 : 1;
      return fetch(u, init);
    },
  });
  try {
    await db.ready();
    assert.equal(seeds, 1, 'the first connection asks for a seed');

    // Cut the stream from outside: the client must back off and come back
    // with `since`.
    db.local.run('put tasks {key: "z", title: "z", status: "open"}');
    await s.run('put tasks {key: "d", title: "four", status: "open", priority: 9}');
    await until(async () => (await db.from('tasks').where('key', 'd').first()) !== null, 'd landed');
    assert.equal(seeds, 1, 'no reseed happened');
  } finally {
    db.close();
    s.close();
  }
});

// A replica's transport is bounded as Kotlin's and Dart's are: a request's
// answer, and a stream's head and each piece, within their bounds, past
// which the request is aborted -- a write sent again under its key, a
// stream opened again from its cursor. Met here in milliseconds.
const BOUNDS = Symbol.for('fennecdb.sync.bounds');

/** A fetch's promise that never settles but at `signal`'s abort, rejected as a fetch is. */
const never = (signal) =>
  new Promise((_, no) => signal.addEventListener('abort', () => no(signal.reason), { once: true }));

test("a replica's write whose answer never comes is given up at its bound, and lands once under its key", opts, async () => {
  const s = await server();
  const keys = [];
  const db = await open(s.url, {
    [BOUNDS]: { request: 1000 },
    fetch: async (u, init) => {
      if (init?.method !== 'POST') return fetch(u, init);
      keys.push(init.headers['idempotency-key']);
      if (keys.length > 1) return fetch(u, init);
      // The first is taken and its answer never comes: a proxy that holds
      // it, a connection gone half-open.
      await fetch(u, { ...init, signal: undefined });
      return never(init.signal);
    },
  });
  try {
    await db.ready();
    assert.equal(await db.from('tasks').insert({ key: 'k', title: 'once', status: 'open' }), 1);
    assert.equal(keys.length, 2);
    assert.equal(keys[1], keys[0], 'sent again under its key');
    assert.equal((await s.run('get tasks where title = "once"')).length, 1, 'made once');
  } finally {
    db.close();
    s.close();
  }
});

test("a replica's stream whose head never comes, or that goes silent after its seed, is opened again past its bound", opts, async () => {
  const s = await server();
  const opened = [];
  const errors = [];
  const db = await open(s.url, {
    [BOUNDS]: { stream: 300 },
    onError: (e) => errors.push(String(e?.message ?? e)),
    fetch: async (u, init) => {
      if (!String(u).includes('/changes')) return fetch(u, init);
      opened.push(String(u));
      // The first: its head never comes.
      if (opened.length === 1) return never(init.signal);
      // The second: its seed, then nothing -- no keep-alive either, as on a
      // connection gone half-open -- and each after it nothing at all. The
      // server's own streams are not met here: a head a cold server takes
      // longer than the bound over would be.
      const seed = opened.length === 2 ? 'event: seed\ndata: {"seq":1,"rows":[]}\n\n' : '';
      const body = new ReadableStream({
        start(c) {
          if (seed) c.enqueue(new TextEncoder().encode(seed));
          init.signal.addEventListener('abort', () => c.error(init.signal.reason), { once: true });
        },
      });
      return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
    },
  });
  try {
    await db.ready();
    await until(() => opened.length >= 3, 'opened again past the silence');
    assert.ok(!opened[0].includes('since=') && !opened[1].includes('since='), 'seeded by the second');
    assert.match(opened[2], /since=1\b/, 'the third goes on from its cursor');
    // The head's bound, then the silence's.
    assert.ok(errors.filter((e) => /no answer within 300 ms/.test(e)).length >= 2, JSON.stringify(errors));
  } finally {
    db.close();
    s.close();
  }
});

/** A stream's body: `pieces` now, `more()`'s every `ms` till its request's abort, which errors it. */
function streamOf(signal, pieces, more, ms) {
  const enc = new TextEncoder();
  const body = new ReadableStream({
    start(c) {
      for (const p of pieces) c.enqueue(enc.encode(p));
      const t = more && setInterval(() => c.enqueue(enc.encode(more())), ms);
      signal.addEventListener(
        'abort',
        () => {
          clearInterval(t);
          c.error(signal.reason);
        },
        { once: true },
      );
    },
  });
  return new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } });
}

// Rows of another schema than the replica's have it read the server's again:
// at once the first time, and from the second on, no seed landed between,
// after the backoff. At the network's speed, a page a release behind its
// server asked 207 times in 1.8 s and told no one.
test("rows naming what the server's listing does not are asked for after a wait, and onError is told why", opts, async () => {
  const s = await server();
  const asked = [];
  const told = [];
  const db = await open(s.url, {
    onError: (e) => told.push(e.message),
    fetch: async (u, init) => {
      if (String(u).includes('/changes')) return streamOf(init.signal, ['event: seed\ndata: {"seq":1,"rows":[{"id":1,"key":"a","_at":7}]}\n\n']);
      // The fourth is never answered: what was told until then is told.
      if (String(u).endsWith('/collections') && asked.push(performance.now()) === 4) return never(init.signal);
      return fetch(u, init);
    },
  });
  try {
    await until(() => asked.length === 4, 'asked after its second wait');
    const waits = asked.slice(1).map((at, i) => at - asked[i]);
    // A timer fires within a millisecond before its time.
    assert.ok(waits[1] >= 249 && waits[2] >= 499, `waited ${waits} ms`);
    const why = '`tasks` is asked for again after a wait: its rows name `_at`, which the server did not list';
    assert.deepEqual(told, [why, why]);
    assert.equal(db.status()[0].seeded, false);
  } finally {
    db.close();
    s.close();
  }
});

test("a replica's stream that keeps coming stays open past its bound: its clock starts again at each piece", opts, async () => {
  const s = await server();
  let opens = 0;
  let beats = 0;
  const db = await open(s.url, {
    [BOUNDS]: { stream: 300 },
    fetch: async (u, init) => {
      if (!String(u).includes('/changes')) return fetch(u, init);
      // One opened again is the failure; it is left without a head.
      if (++opens > 1) return never(init.signal);
      // Its seed, then a keep-alive every 50 ms: a stream bounded at its
      // head alone was cut 300 ms in however steadily it came.
      return streamOf(init.signal, ['event: seed\ndata: {"seq":1,"rows":[]}\n\n'], () => (beats++, ': keepalive\n\n'), 50);
    },
  });
  try {
    await db.ready();
    await until(() => beats >= 20, 'twenty keep-alives, past three bounds');
    assert.equal(opens, 1, 'never opened again');
  } finally {
    db.close();
    s.close();
  }
});

test("a replica's seed whose part lands past the stream's bound is not cut: the clock runs only while a piece is waited for", opts, async () => {
  const s = await server();
  await s.run('create collection people (key text @hash, name text collate und)');
  const bound = 300;
  let opens = 0;
  let fetching = 0;
  let cutLanding = false;
  const db = await sync({
    url: s.url,
    // A seed of two parts of a collated field fetches the collation's data
    // before its first write: here it takes three bounds to come, timers
    // set after the stream's clock and so due after it.
    local: await Fennec.open(wasm, {
      collation: async (name) => {
        fetching++;
        await new Promise((r) => setTimeout(r, 3 * bound));
        fetching--;
        return readFile(new URL(`./collate/${name}.bin`, import.meta.url));
      },
    }),
    leader: false,
    shapes: [{ collection: 'people', key: 'key' }],
    [BOUNDS]: { stream: bound },
    fetch: async (u, init) => {
      if (!String(u).includes('/changes')) return fetch(u, init);
      if (++opens > 1) return never(init.signal);
      init.signal.addEventListener('abort', () => (cutLanding ||= fetching > 0), { once: true });
      return streamOf(init.signal, [
        'event: seed\ndata: {"seq":1,"rows":[{"id":1,"key":"1","name":"Ζωή"}],"more":true}\n\n',
        'event: seed\ndata: {"seq":1,"part":1,"rows":[{"id":2,"key":"2","name":"anna"}]}\n\n',
      ]);
    },
  });
  try {
    await db.ready();
    assert.equal(cutLanding, false, 'not cut while its part landed');
    assert.equal(opens, 1);
    assert.deepEqual((await db.from('people').select('name').order('name').rows()).map((r) => r.name), ['anna', 'Ζωή']);
  } finally {
    db.close();
    s.close();
  }
});

// A change is taken in as one, the marks that its rows are the server's with
// it. Its rows waiting for their collation's data, an answer come meanwhile
// put back the rows the change was of, one it deleted for good, and a write
// made meanwhile stood unmarked.
test("an answer and a write that come while a change waits for its collation's data leave its rows as the server sent them", opts, async () => {
  const s = await server();
  await s.run('create collection people (key text @hash, name text collate und)');
  const enc = new TextEncoder();
  try {
    for (const [status, body] of [[200, '{"affected":0}'], [403, '{"error":"no"}']]) {
      let stream;
      let give;
      const sent = [];
      const db = await sync({
        url: s.url,
        local: await Fennec.open(wasm, {
          collation: (name) =>
            new Promise((r) => {
              give = () => r(readFile(new URL(`./collate/${name}.bin`, import.meta.url)));
            }),
        }),
        leader: false,
        shapes: [{ collection: 'people', key: 'key' }],
        fetch: async (u, init) => {
          if (init?.method === 'POST') return new Promise((r) => sent.push(r));
          if (!String(u).includes('/changes')) return fetch(u, init);
          init.signal.addEventListener('abort', () => stream.error(init.signal.reason), { once: true });
          return new Response(new ReadableStream({ start: (c) => void (stream = c) }));
        },
      });
      const tell = (event, data) => stream.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
      const answer = async () => (await until(() => sent.shift(), 'the write sent'))(new Response(body, { status, headers: { 'fennec-seq': '2' } }));
      const write = (q) => q.catch(() => {});
      try {
        await until(() => stream, 'the stream opened');
        tell('seed', { seq: 1, rows: [{ id: 1, key: 'a', name: 'ann' }, { id: 2, key: 'b', name: 'bob' }] });
        await db.ready();
        const people = db.from('people');
        const before = write(people.where('id', '>', 0).update({ name: 'mine' }));
        tell('change', { seq: 2, puts: [{ id: 1, key: 'a', name: 'Анна' }], dels: [2] });
        await until(() => give, "the change waits for its collation's data");
        const meanwhile = write(people.where('key', 'a').update({ name: 'later' }));
        await answer();
        await before;
        give();
        await until(async () => (await people.where('key', 'a').first()).name === 'Анна', "the server's rows");
        await answer();
        await meanwhile;
        assert.deepEqual(await people.rows(), [{ id: 1, key: 'a', name: 'Анна' }]);
      } finally {
        db.close();
      }
    }
  } finally {
    s.close();
  }
});

// A batch is on show while its function awaits something of its own, and in no
// queue yet: what the stream sent of its rows then, or what an earlier write
// undone left of them, was told to none of it, and refused, or thrown, it put
// the rows back as they stood before that, for good.
test('a batch still being made is told of its rows as a write waiting is', opts, async () => {
  const enc = new TextEncoder();
  const fields = [{ name: 'key', type: 'text', index: 'unique' }, { name: 'body', type: 'text', collate: 'und' }];
  const schema = [{ name: 'notes', fields }, { name: 'tags', fields }];
  const row = (id, body, key = `k${id}`) => ({ id, key, body });
  const were = [row(1, 'one'), row(2, 'two')];
  const no = [403, '{"error":"no"}'];
  const all = (notes) => notes.where('id', '>', 0).update({ body: 'mine' });
  const add = (notes) => notes.insert({ key: 'x', body: 'mine' });
  // A write before it, what comes while it is made, and what is shown once it
  // is over, as the server holds it: `were` unless said. `twice`: it inserts a
  // row the server has `if absent`, which is passed over there.
  const scenes = {
    'a change of one row and the end of another': {
      come: ({ tell }) => tell('change', { seq: 4, puts: [row(1, 'theirs')], dels: [2] }),
      shown: ['k1 theirs'],
    },
    "a change of another collection's rows of the same ids": { come: ({ tell }) => tell('change', { seq: 4, puts: were, dels: [] }, { of: 'tags' }) },
    'a seed': {
      come: ({ tell }) => tell('seed', { seq: 9, rows: [row(1, 'theirs'), row(3, 'three')] }),
      shown: ['k1 theirs', 'k3 three'],
      twice: true,
    },
    'an insert before it refused': { before: add, come: ({ answer }) => answer(...no) },
    'an update before it refused, and then a change': {
      before: all,
      come: async ({ answer, tell }) => {
        await answer(...no);
        await tell('change', { seq: 4, puts: [row(1, 'theirs')], dels: [] });
      },
      shown: ['k1 theirs', 'k2 two'],
    },
    'an update before it that wrote nothing': { before: all, come: ({ answer }) => answer(200, '{"affected":0}') },
    'the stream past one that landed, naming nothing': {
      before: all,
      come: async ({ answer, tell }) => {
        await answer(200, '{"affected":2}');
        await tell('change', { seq: 4, puts: [], dels: [] });
      },
    },
    // Let go, and with it what it had marked: the row the insert made.
    "a seed that cannot have its collation's data": {
      before: add,
      come: async ({ answer, tell }) => {
        await answer(200, '{"affected":1}');
        await tell('seed', { seq: 9, rows: [row(1, 'Анна'), row(5, 'mine', 'x')] }, { taken: false });
      },
      shown: ['k1 one', 'k2 two', 'x mine'],
      ends: ['thrown', 'refused'],
    },
  };
  for (const [name, { before, come, shown = ['k1 one', 'k2 two'], twice = false, ends }] of Object.entries(scenes)) {
    // How it ends: its function throws, or it is refused, or it lands, its
    // update of one row there, or of more than here.
    const landed = (n) => [200, JSON.stringify({ ok: 2 + twice, results: [1, ...(twice ? [0] : []), n].map((affected) => ({ affected })) }), 10];
    const answers = { refused: no, 'of one row': landed(1), 'of nine': landed(9) };
    for (const end of ends ?? ['thrown', ...Object.keys(answers)]) {
      const scene = `${name}, ${end}`;
      const streams = {};
      const sent = [];
      const db = await sync({
        url: 'http://server',
        local: await Fennec.open(wasm, { collation: () => assert.fail('no data') }),
        leader: false,
        shapes: [{ collection: 'notes', key: 'key' }, { collection: 'tags', key: 'key' }],
        fetch: async (u, init) => {
          if (init.method === 'POST') return Promise.race([new Promise((r) => sent.push(r)), never(init.signal)]);
          const of = /(\w+)\/changes/.exec(u)?.[1];
          if (!of) return new Response(JSON.stringify(schema));
          const start = (c) => {
            streams[of] = c;
            never(init.signal).catch((e) => c.error(e));
          };
          return new Response(new ReadableStream({ start }));
        },
      });
      // Not `taken`, it ends the stream, which opens again after the backoff.
      const tell = async (event, data, { of = 'notes', taken = true } = {}) => {
        const was = streams[of];
        was.enqueue(enc.encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
        await until(() => (taken ? db.status().find((s) => s.collection === of).cursor === data.seq : streams[of] !== was), `${event} ${data.seq}`);
      };
      const answer = async (status, body, seq = 4) => {
        (await until(() => sent.shift(), 'a write sent'))(new Response(body, { status, headers: { 'fennec-seq': `${seq}` } }));
        await until(() => db.status()[0].pending === 0, 'its answer taken in');
      };
      const notes = db.from('notes');
      const show = async () => (await notes.order('id').rows()).map((r) => `${r.key} ${r.body}`);
      try {
        await until(() => streams.notes && streams.tags, 'the streams opened');
        await tell('seed', { seq: 3, rows: were });
        await tell('seed', { seq: 3, rows: [] }, { of: 'tags' });
        before?.(notes).catch(() => {});
        let done;
        const ready = new Promise((go, stop) => (done = { go, stop }));
        const batch = db.batch(async (b) => {
          await b.from('notes').insert({ key: 'y', body: 'new' });
          if (twice) await b.from('notes').insert(row(3, 'new'), { ifAbsent: true });
          await b.from('notes').where('id', '>', 0).update({ body: 'batch' });
          await ready;
        });
        batch.catch(() => {});
        await come({ tell, answer });
        // Its own row stays on show, whatever came.
        assert.ok((await show()).includes('y batch'), scene);
        if (end === 'thrown') done.stop(new Error('thrown'));
        else done.go();
        if (end in answers) await answer(...answers[end]);
        if (end === 'thrown' || end === 'refused') {
          await assert.rejects(batch, /^\w*Error: (no|thrown)$/);
          assert.deepEqual(await show(), shown, scene);
          continue;
        }
        assert.equal(await batch, 2 + twice, 'its statements');
        if (end === 'of one row') assert.deepEqual(await show(), [...shown, 'y batch'], scene);
        // Its own row comes, and no other: the rest it wrote elsewhere. A write
        // waiting behind it, and refused, finds them as they were sent.
        all(notes).catch(() => {});
        await tell('change', { seq: 10, puts: [row(7, 'batch', 'y')], dels: [] });
        await answer(...no);
        assert.deepEqual(await show(), [...shown, 'y batch'], scene);
      } finally {
        db.close();
      }
    }
  }
});

test("a replica's write of 64 KiB or less is given up at the request's bound, one past it of UTF-8 given a bound more each 64 KiB", opts, async () => {
  const s = await server();
  const bound = 200;
  const seen = { small: [], large: [] };
  const db = await open(s.url, {
    [BOUNDS]: { request: bound },
    fetch: async (u, init) => {
      if (init?.method !== 'POST') return fetch(u, init);
      const which = init.body.length > 1000 ? 'large' : 'small';
      if (seen[which].length) return fetch(u, init);
      // Timers in one loop fire in the order they are due: one set here at
      // a bound and a half, after the request's clock, holds its bound to
      // either side of it.
      setTimeout(() => seen[which].push('a bound and a half'), 1.5 * bound);
      init.signal.addEventListener('abort', () => seen[which].push('given up'), { once: true });
      return never(init.signal);
    },
  });
  try {
    await db.ready();
    assert.equal(await db.from('tasks').insert({ key: 's', title: 'small', status: 'open' }), 1);
    // 40 000 UTF-16 units, 80 000 bytes: two pieces, three bounds.
    assert.equal(await db.from('tasks').insert({ key: 'l', title: 'é'.repeat(40000), status: 'open' }), 1);
    await until(() => seen.small.length === 2 && seen.large.length === 2, 'both timers of each');
    assert.deepEqual(seen.small, ['given up', 'a bound and a half'], 'one bound, as Dart gives a body of a piece or less');
    assert.deepEqual(seen.large, ['a bound and a half', 'given up'], 'its UTF-8 counted, not its UTF-16');
  } finally {
    db.close();
    s.close();
  }
});

test("an onError that throws is the page's error, and the replica's stream opens again all the same", opts, async (t) => {
  const s = await server();
  const reported = [];
  // Node has none: a throw out of `onError` would be an uncaught exception.
  globalThis.reportError = (e) => reported.push(e);
  t.after(() => delete globalThis.reportError);
  let opens = 0;
  const db = await open(s.url, {
    onError: () => {
      throw new Error("the app's own bug");
    },
    fetch: async (u, init) => {
      if (!String(u).includes('/changes') || ++opens > 1) return fetch(u, init);
      // The first ends at the server's error, which `onError` is told.
      return new Response('event: error\ndata: {"error":"the tenant was closed on this node"}\n\n', {
        status: 200,
        headers: { 'content-type': 'text/event-stream' },
      });
    },
  });
  try {
    await db.ready();
    assert.equal(opens, 2);
    assert.ok(reported.some((e) => /own bug/.test(e.message)), 'the page hears it');
  } finally {
    db.close();
    s.close();
  }
});

// -------------------------------------------------------------------- tabs
//
// Each tab has its own WASM instance; if each opened its own subscription
// there would be N copies and N connections. Leader election prevents that:
// one stream, distributed over `BroadcastChannel`. The Web Locks API does
// not exist on Node, so the lock manager is injected -- the same seam leaves
// room for another coordination mechanism in the browser.

/**
 * The test stand-in for `navigator.locks`: a serial, exclusive lock; with
 * `ifAvailable`, `fn(null)` where it is held or asked for.
 */
function fakeLocks() {
  const queues = new Map();
  const out = new Map();
  return {
    async request(name, opts, fn) {
      if (opts?.ifAvailable && out.get(name)) return fn(null);
      out.set(name, (out.get(name) ?? 0) + 1);
      const free = () => out.set(name, out.get(name) - 1);
      const prev = queues.get(name) ?? Promise.resolve();
      let release;
      const held = new Promise((r) => {
        release = r;
      });
      queues.set(
        name,
        prev.then(() => held),
      );
      await prev;
      try {
        return await fn();
      } finally {
        free();
        release();
      }
    },
  };
}

/** A token with `claims` that no server verifies: one asking for no token takes any. */
function fakeJwt(claims) {
  return `e30.${Buffer.from(JSON.stringify(claims)).toString('base64url')}.c2ln`;
}

test('multiple tabs: one stream, the others fed by the broadcast', opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  let streams = 0;
  const count = (u, init) => {
    if (String(u).includes('/changes')) streams++;
    return fetch(u, init);
  };

  const a = await open(s.url, { leader: 'auto', locks, fetch: count });
  await a.ready();
  assert.equal(streams, 1, 'the first tab becomes leader and opens the stream');

  const b = await open(s.url, { leader: 'auto', locks, fetch: count });
  try {
    // The second tab does not open its own subscription: it gets the seed
    // from the leader.
    await until(async () => {
      const [st] = b.status();
      return st.seeded;
    }, 'the second tab was seeded by the leader');
    assert.equal(streams, 1, 'no second stream was opened');
    assert.deepEqual(
      (await b.from('tasks').order('key').rows()).map((r) => r.title),
      ['one', 'two'],
    );

    // A remote change lands on the leader, and from there to the second tab.
    await s.run('put tasks {key: "d", title: "four", status: "open", priority: 9}');
    await until(async () => (await b.from('tasks').count()) === 3, 'the broadcast reached the second tab');
    assert.equal(streams, 1, 'still a single stream');
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

test('leader election can be turned off', opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  let streams = 0;
  const count = (u, init) => {
    if (String(u).includes('/changes')) streams++;
    return fetch(u, init);
  };
  const a = await open(s.url, { leader: false, locks, fetch: count });
  const b = await open(s.url, { leader: false, locks, fetch: count });
  try {
    await Promise.all([a.ready(), b.ready()]);
    assert.equal(streams, 2, 'every tab opens its own subscription');
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

test('a tab joining before the leader is seeded is not left hanging', opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  // Slow the leader's seed down: the second tab will join right in that gap.
  const slow = async (u, init) => {
    if (String(u).includes('/changes')) await new Promise((r) => setTimeout(r, 800));
    return fetch(u, init);
  };

  const a = await open(s.url, { leader: 'auto', locks, fetch: slow });
  const b = await open(s.url, { leader: 'auto', locks });
  try {
    // A one-shot `hello` would go unanswered here: the leader is not seeded
    // yet, so it ignores the request.
    await Promise.race([
      b.ready(),
      new Promise((_, rej) => setTimeout(() => rej(new Error('the second tab was not seeded')), 8000)),
    ]);
    assert.deepEqual(
      (await b.from('tasks').order('key').rows()).map((r) => r.title),
      ['one', 'two'],
    );
    assert.equal(b.status()[0].leader, false, 'still a follower');
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

// Ids made by the clock, below 2^53 (`ms * 4096`) or a snowflake's past it, lie
// past the temporary ones: read up to those alone, a second tab held none of the
// rows till each of them changed.
test("a tab that opens is handed a server's rows under ids past the temporary ones", opts, async () => {
  const s = await server();
  await s.run('create collection notes (key text @unique, body text)');
  // More than the leader hands on in one part, each a number of its own.
  const clock = Date.UTC(2026, 11, 28) * 4096;
  const rows = Array.from({ length: 2_100 }, (_, i) => `{id: ${i % 2 ? 2n ** 60n + BigInt(i) * 4096n : clock + i}, key: "w${i}"}`);
  await s.run(`put notes [{id: 1, key: "a"}, ${rows}]`);
  const locks = fakeLocks();
  const tabs = [];
  const tab = async () => {
    tabs.push(await open(s.url, { leader: 'auto', locks, shapes: [{ collection: 'notes', key: 'key' }], fetch: (u, init) => (init?.method === 'POST' ? new Promise(() => {}) : fetch(u, init)) }));
    await tabs.at(-1).ready();
    return tabs.at(-1).local.rows('get notes');
  };
  try {
    const first = await tab();
    assert.equal(first.length, rows.length + 1);
    // A row of its own, under a temporary id, is no other tab's.
    tabs[0].from('notes').insert({ key: 'mine' }).catch(() => {});
    assert.equal(await tabs[0].from('notes').count(), rows.length + 2);
    assert.deepEqual(await tab(), first);
  } finally {
    for (const db of tabs) db.close();
    s.close();
  }
});

// Handed the leader's rows as they stood there, a new tab kept what the
// server then refused, or wrote no row of, for good: the write is the
// leader's alone to put back. A tab that had the rows right is handed them too.
test("a tab opened while a write waits is handed the rows as the server sent them", opts, async () => {
  const s = await server();
  const wide = 2n ** 53n + 1n;
  await s.run('create collection notes (key text @unique, body text, n int)');
  await s.run(`put notes [{key: "a", body: "one", n: ${wide}}, {key: "b", body: "two", n: ${wide}}]`);
  const locks = fakeLocks();
  const sent = [];
  const tabs = [];
  const tab = async () => {
    const db = await open(s.url, {
      leader: 'auto',
      locks,
      shapes: [{ collection: 'notes', key: 'key' }],
      fetch: (u, init) => (init?.method === 'POST' ? new Promise((r) => sent.push(r)) : fetch(u, init)),
    });
    tabs.push(db);
    await db.ready();
    return db;
  };
  const bodies = (db) => db.local.rows(`get notes where n = ${wide} order key`).map((r) => r.body).join();
  try {
    const leads = await tab();
    await tab();
    const notes = leads.from('notes');
    // A batch's rows stand here before any of it is sent, and go where it throws.
    let stop;
    const held = new Promise((_, no) => (stop = no));
    const batch = leads.batch(async (b) => {
      await b.from('notes').where('id', '>', 0).delete();
      await held;
    });
    assert.equal(await notes.count(), 0, 'shown at once');
    assert.equal(bodies(await tab()), 'one,two', 'a tab opened while a batch is made');
    stop(new Error('stopped'));
    await assert.rejects(batch, /stopped/);
    assert.equal(bodies(leads), 'one,two');
    // The server makes neither write: it refuses it, counts none, or counts as
    // many as here, each a row outside the shape.
    const answers = [
      () => new Response('{"error":"no"}', { status: 403 }),
      () => new Response('{"affected":0}'),
      () => new Response('{"affected":9}', { headers: { 'fennec-seq': `${leads.status()[0].cursor + 1}` } }),
    ];
    for (const [i, answer] of answers.entries()) {
      const writes = [notes.where('id', '>', 0).update({ body: 'mine', n: 5 }), notes.where('id', '>', 0).delete()].map((p) => p.catch(() => {}));
      assert.equal(await notes.count(), 0, 'shown at once');
      assert.equal(bodies(await tab()), 'one,two', 'a tab opened while they wait');
      assert.equal(await notes.count(), 0, "the writer's own as its writes left them");
      for (const p of writes) {
        (await until(() => sent.shift(), 'the write sent'))(answer());
        await p;
      }
      assert.equal(bodies(await tab()), 'one,two', 'and one opened as they are answered');
      // The stream's next change passes them, naming no row of theirs.
      await s.run(`put notes {key: "z${i}"}`);
      const rows = await s.run('get notes order key');
      for (const db of tabs) {
        await until(async () => await db.from('notes').where('key', `z${i}`).first(), 'the change in every tab');
        assert.deepEqual(await db.from('notes').order('key').rows(), rows);
        assert.equal(bodies(db), 'one,two');
      }
    }
  } finally {
    for (const db of tabs) db.close();
    s.close();
  }
});

// A tab that opens asks every 400 ms until it has rows, and its asks wait while
// the leader undoes its queue for the first of them: each answered, 4 000 writes
// waiting held the leading tab for half a minute.
test('a leader undoes its waiting writes once for the asks a tab that opens made meanwhile', opts, async () => {
  const s = await server();
  await s.run('create collection notes (key text @unique, body text)');
  await s.run('put notes [{key: "a", body: "one"}, {key: "b", body: "two"}]');
  const locks = fakeLocks();
  const [Channel, wait, clear, now] = [globalThis.BroadcastChannel, globalThis.setTimeout, globalThis.clearTimeout, Date.now];
  // The asks a tab makes while the leader is busy, handed over as it is `free`,
  // and those the leader heard.
  let busy = false;
  let asks = [];
  let heard = 0;
  let led = false;
  globalThis.BroadcastChannel = class extends Channel {
    postMessage(m) {
      if (busy && m.t === 'hello') asks.push(() => super.postMessage(m));
      else super.postMessage(m);
    }
    set onmessage(f) {
      const leads = !led;
      led = true;
      super.onmessage = (e) => {
        f(e);
        if (leads && e.data.t === 'hello') heard++;
      };
    }
  };
  // Its hello again, due as it is asked to.
  const again = new Set();
  globalThis.setTimeout = (f, ms, ...args) => {
    if (ms !== 400) return wait(f, ms, ...args);
    const t = { f, unref() {} };
    again.add(t);
    return t;
  };
  globalThis.clearTimeout = (t) => again.delete(t) || clear(t);
  const free = async () => {
    // Later than the last of them, as the rows are handed out.
    const at = now();
    await until(() => now() > at, 'a millisecond');
    const all = asks;
    asks = [];
    heard = 0;
    for (const ask of all) ask();
    await until(() => heard === all.length, 'the leader heard them');
    return all.length;
  };
  const tabs = [];
  const shapes = [{ collection: 'notes', key: 'key' }, { collection: 'tasks', key: 'key' }];
  const tab = async (more) => {
    tabs.push(await open(s.url, { leader: 'auto', locks, shapes, fetch: (u, init) => (init?.method === 'POST' || (more && String(u).includes('/tasks/changes')) ? new Promise(() => {}) : fetch(u, init)) }));
    return tabs.at(-1);
  };
  const rows = (db) => db.local.rows('get notes order key').map((r) => r.body);
  try {
    // The leader waits for the rows of `tasks`: they are asked for again and again.
    const leads = await tab(true);
    await until(() => leads.status()[0].seeded, 'the rows of `notes`');
    for (const body of ['x', 'y']) leads.from('notes').where('id', '>', 0).update({ body }).catch(() => {});
    let undone = 0;
    const run = leads.local.run;
    leads.local.run = function (q, ...more) {
      // The first of the two is undone the last.
      if (q === 'put notes $1' && more[0][0].some((r) => r.body === 'one')) undone++;
      return run.call(this, q, ...more);
    };
    for (const clock of [0, 0, -3_600_000]) {
      undone = 0;
      busy = true;
      Date.now = () => now() + clock;
      const db = await tab();
      await until(() => asks.length, 'it asks');
      for (let i = 0; i < 3; i++) {
        for (const t of [...again]) if (again.delete(t)) t.f();
      }
      busy = false;
      assert.ok((await free()) >= 4, 'asked again and again');
      await until(() => db.status()[0].seeded, 'its rows');
      assert.deepEqual(rows(db), ['one', 'two']);
      // An hour back, the clock says nothing of the asks, and each is answered.
      if (!clock) assert.equal(undone, 1);
      // For a shape the leader has no rows of, nothing is undone.
      undone = 0;
      heard = 0;
      for (const t of [...again]) if (again.delete(t)) t.f();
      await until(() => heard, 'it asks for the other shape');
      assert.equal(undone, 0);
    }
    assert.deepEqual(rows(leads), ['y', 'y']);
  } finally {
    Object.assign(globalThis, { BroadcastChannel: Channel, setTimeout: wait, clearTimeout: clear });
    Date.now = now;
    for (const db of tabs) db.close();
    s.close();
  }
});

// The first of two changes of one row waits for its collation's data: taken in
// again after the second, it left the tab that follows with the older row for
// good, the leader's right. Come while the tab's first rows waited for them, a
// change was lost.
test("a tab that follows takes in what its leader hands on one after another, what waits for its collation's data among them", opts, async () => {
  const s = await server();
  await s.run('create collection people (key text @hash, name text collate und)');
  await s.run('put people {key: "a", name: "ann"}');
  const locks = fakeLocks();
  const Channel = globalThis.BroadcastChannel;
  const heard = [];
  globalThis.BroadcastChannel = class extends Channel {
    set onmessage(f) {
      super.onmessage = (e) => {
        f(e);
        heard.push(e.data.t);
      };
    }
  };
  const told = (t) => heard.filter((x) => x === t).length;
  const data = (name) => readFile(new URL(`./collate/${name}.bin`, import.meta.url));
  const tabs = [];
  /** A tab; `run` is told each statement its replica runs. */
  const tab = async (collation, ran = () => {}) => {
    const local = await Fennec.open(wasm, { collation });
    const run = local.run;
    local.run = function (q, ...more) {
      ran(q);
      return run.call(this, q, ...more);
    };
    tabs.push(await open(s.url, { leader: 'auto', locks, local, shapes: [{ collection: 'people', key: 'key' }] }));
    return tabs.at(-1);
  };
  const name = async (db) => (await db.from('people').first())?.name;
  const set = async (to, within) => {
    await s.run('set people {name: $1} where key = "a"', [to]);
    for (const db of within) await until(async () => (await name(db)) === to, 'the change in a tab');
  };
  try {
    await (await tab(data)).ready();
    for (const [first, changes] of [['ann', ['Анна', 'later', 'latest']], ['Анна', ['again', 'last']]]) {
      await set(first, tabs);
      heard.length = 0;
      let give;
      // Its first rows and each change it takes in end with the shape's cursor kept.
      let took = 0;
      const db = await tab((of) => new Promise((r) => (give = () => r(data(of)))), (q) => (took += q.startsWith('put _sync_shapes {')));
      if (first === 'ann') await db.ready();
      else await until(() => give, 'its first rows wait');
      const were = tabs.length - 1;
      for (const to of changes) await set(to, [tabs[0]]);
      await until(() => give && told('change') === changes.length * were, 'the changes in each tab that follows');
      give();
      await until(() => took === 1 + changes.length, 'each taken in');
      assert.equal(await name(db), changes.at(-1));
    }
  } finally {
    globalThis.BroadcastChannel = Channel;
    for (const db of tabs) db.close();
    s.close();
  }
});

// The leader's rows reach every tab, the one that opens too, before it has read
// the server's collections, as they always do here: with no collection to land
// in, they told `onError` "not found: collection `tasks`" in every second tab
// of a page as it opened.
test('a second tab is told nothing as it opens, and asks for its rows once it can hold them', opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  const Channel = globalThis.BroadcastChannel;
  const wait = globalThis.setTimeout;
  let name;
  let handed;
  const early = new Promise((r) => (handed = r));
  globalThis.BroadcastChannel = class extends Channel {
    constructor(n) {
      super(n);
      name = n;
    }
    set onmessage(f) {
      super.onmessage = (e) => {
        f(e);
        if (e.data.t === 'seed') handed();
      };
    }
  };
  // The hello repeated every 400 ms, which brought the rows before, never comes.
  globalThis.setTimeout = (f, ms, ...args) => (ms === 400 ? { unref() {} } : wait(f, ms, ...args));
  const told = [];
  let a;
  let b;
  let old;
  try {
    a = await open(s.url, { leader: 'auto', locks });
    await a.ready();
    b = await open(s.url, {
      leader: 'auto',
      locks,
      onError: (e) => told.push(e.message),
      // A tab of an earlier release asks for every shape's rows as it opens.
      fetch: async (u, init) => {
        if (String(u).endsWith('/collections')) {
          old = new Channel(name);
          old.postMessage({ t: 'hello' });
          await early;
        }
        return fetch(u, init);
      },
    });
    await until(() => b.status()[0].seeded, 'its rows, asked for once it can hold them', 30_000);
    assert.deepEqual(told, []);
    assert.deepEqual((await b.from('tasks').order('key').rows()).map((r) => r.title), ['one', 'two']);
    assert.equal(b.status()[0].leader, false, 'fed by the first');
  } finally {
    globalThis.BroadcastChannel = Channel;
    globalThis.setTimeout = wait;
    old?.close();
    a?.close();
    b?.close();
    s.close();
  }
});

// The leader posts the rows a hello asks for to every tab. Said every 400 ms by
// a tab with a collection it could not make, it was every shape's each time.
test('a second tab asks the leader for the rows it has room for and none of, and for nothing while there are none', opts, async () => {
  const s = await server();
  await s.run('create collection notes (key text @unique, body text)');
  await s.run('put notes {key: "n", body: "red fox"}');
  const locks = fakeLocks();
  const Channel = globalThis.BroadcastChannel;
  const wait = globalThis.setTimeout;
  const clear = globalThis.clearTimeout;
  const said = [];
  globalThis.BroadcastChannel = class extends Channel {
    postMessage(m) {
      if (m.t === 'hello' || m.t === 'seed') said.push(`${m.t} ${m.c}`);
      super.postMessage(m);
    }
  };
  // The hello said again every 400 ms runs as it is asked to (`due`), counted.
  const waiting = new Set();
  globalThis.setTimeout = (f, ms, ...args) => {
    if (ms !== 400) return wait(f, ms, ...args);
    const t = { f, unref() {} };
    waiting.add(t);
    return t;
  };
  globalThis.clearTimeout = (t) => waiting.delete(t) || clear(t);
  const due = async () => {
    for (const t of [...waiting]) if (waiting.delete(t)) t.f();
    await new Promise((r) => wait(r, 20));
  };
  const shapes = [{ collection: 'tasks', where: { status: 'open' }, key: 'key' }, { collection: 'notes', key: 'key' }];
  let listed = false;
  let a;
  let b;
  try {
    a = await open(s.url, { leader: 'auto', locks, shapes });
    await until(() => said.length === 2, 'its own seeds, told to every tab');
    said.length = 0;
    b = await open(s.url, {
      leader: 'auto',
      locks,
      shapes,
      onError: () => {},
      // `notes` is not listed yet for the second tab: a node behind the first's.
      fetch: async (u, init) => {
        const r = await fetch(u, init);
        if (listed || !String(u).endsWith('/collections')) return r;
        return Response.json((await r.json()).filter((c) => c.name !== 'notes'));
      },
    });
    const seeded = () => b.status().filter((x) => x.seeded).map((x) => x.collection);
    await until(() => seeded().includes('tasks'), 'the rows it has room for', 30_000);
    assert.deepEqual(said, ['hello tasks', 'seed tasks']);
    for (let i = 0; i < 5; i++) await due();
    assert.deepEqual(said, ['hello tasks', 'seed tasks'], 'nothing for a collection it cannot make');
    listed = true;
    b.setOnline(true);
    await until(() => seeded().length === 2, 'the rows of the one made since', 30_000);
    assert.deepEqual(said.slice(2), ['hello notes', 'seed notes']);
    for (let i = 0; i < 5; i++) await due();
    assert.equal(said.length, 4, 'nothing once it holds them all');
    assert.deepEqual((await b.from('notes').rows()).map((r) => r.body), ['red fox']);
    assert.equal(b.status()[0].leader, false, 'fed by the first');
  } finally {
    globalThis.BroadcastChannel = Channel;
    globalThis.setTimeout = wait;
    globalThis.clearTimeout = clear;
    a?.close();
    b?.close();
    s.close();
  }
});

// An older client kept no word of what it made a collection of (`_sync_schema`),
// so nothing tells a listing that says the same: it is made again, and once.
// The native core's is crates/fennec-abi/tests/sync.rs's.
test('a replica an older client wrote has its collections made again once, at its next seed', opts, async () => {
  const s = await server();
  const local = await Fennec.open(wasm);
  const asked = [];
  // A resume is answered by a seed, as one past the server's change ring is.
  const seeded = (u, init) => {
    asked.push(new URL(u).pathname + (String(u).includes('since=') ? '?since' : ''));
    return fetch(String(u).replace(/&since=\d+/, ''), init);
  };
  const again = async (asks, priority) => {
    asked.length = 0;
    const db = await open(s.url, { local, fetch: seeded });
    try {
      await until(() => asked.length >= asks && local.run('get _sync_schema').rows?.[0]?.sure, 'the listing looked at', 30_000);
      await s.run("set tasks {priority: $1} where key = 'b'", [priority]);
      await until(async () => (await db.from('tasks').where({ key: 'b' }).first())?.priority === priority, 'a change after it', 30_000);
      return [...asked];
    } finally {
      db.close();
    }
  };
  try {
    const db = await open(s.url, { local });
    await db.ready();
    db.close();
    local.run('drop collection _sync_schema');
    const resumed = ['/tasks/changes?since', '/collections'];
    assert.deepEqual(await again(4, 7), [...resumed, '/tasks/changes', '/collections'], 'made again, its own seed looked at too');
    assert.deepEqual(await again(2, 8), resumed, 'looked at, and left as it is');
  } finally {
    local.close();
    s.close();
  }
});

// The leader finds by the listing alone what no stream told it, so nothing told
// the tabs it feeds either: their `match` was refused beside one whose ran.
test('an index made between the listing and the stream reaches the tab that leads and the one that follows', opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  let next = null;
  const asked = { a: 0, b: 0 };
  // As a migration's second statement does, it lands once the first had the listing read again.
  const by = (tab) => async (u, init) => {
    const r = await fetch(u, init);
    if (!String(u).endsWith('/collections')) return r;
    asked[tab]++;
    const body = await r.text();
    if (next) {
      const q = next;
      next = null;
      await s.run(q);
    }
    return new Response(body, { status: r.status });
  };
  const a = await open(s.url, { leader: 'auto', locks, fetch: by('a') });
  let b;
  try {
    await a.ready();
    b = await open(s.url, { leader: 'auto', locks, fetch: by('b') });
    await b.ready();
    assert.deepEqual(asked, { a: 1, b: 1 });
    next = 'create index on tasks (title) @text';
    await s.run('alter collection tasks add field due int');
    const found = (db) => {
      try {
        return db.local.run(`get tasks match title 'two' select key`).rows?.length === 1;
      } catch {
        return false;
      }
    };
    await until(() => found(a) && found(b), 'the index in both', 30_000);
    await until(() => a.status()[0].seeded && a.status()[0].connected, 'the stream open again', 30_000);
    await s.run("set tasks {title: 'second', due: 7} where key = 'b'");
    await until(async () => (await b.from('tasks').where({ key: 'b' }).first())?.due === 7, 'a change after it', 30_000);
    assert.deepEqual(asked, { a: 4, b: 1 }, 'the change, its seed and the seed of the collection made again; the tab that follows asks nothing');
  } finally {
    a.close();
    b?.close();
    s.close();
  }
});

// ------------------------------------------------------------- outages
//
// A write is kept until the server answers it: no answer and a 5xx send it
// again under its key, which the server answers as the first time.

/**
 * A fetch that fails every POST while `down.on`, the server reached or not
 * first; else a POST's answer, the server's work done, waits for
 * `down.held` where one is set.
 */
function flaky(down) {
  const keys = [];
  return {
    keys,
    fetch: async (u, init) => {
      if (init?.method !== 'POST') return fetch(u, init);
      keys.push(init.headers['idempotency-key']);
      if (down.on === 'refused') throw new TypeError('fetch failed');
      if (down.on === 'lost') {
        // The server takes it; the answer never comes back.
        await fetch(u, init);
        throw new TypeError('the connection was reset');
      }
      if (!down.held) return fetch(u, init);
      const res = await fetch(u, init);
      await down.held;
      return res;
    },
  };
}

test('a write whose answer was lost lands once, sent again under its key', opts, async () => {
  const s = await server();
  const down = { on: 'lost' };
  const f = flaky(down);
  const db = await open(s.url, { fetch: f.fetch });
  try {
    await db.ready();
    const p = db.from('tasks').insert({ title: 'once', status: 'open' });
    await until(() => f.keys.length >= 1, 'the first send');
    down.on = null;
    assert.equal(await p, 1);
    assert.ok(f.keys.length >= 2 && f.keys.every((k) => k === f.keys[0]), 'one key for every send');
    assert.equal((await s.run('get tasks where title = "once"')).length, 1, 'made once');
    await until(async () => {
      const rows = await db.from('tasks').where('title', 'once').rows();
      return rows.length === 1 && rows[0].id < 2 ** 52;
    }, 'the server copy in its place');
  } finally {
    db.close();
    s.close();
  }
});

test("an update of an unanswered insert reaches the server's copy by its key", opts, async () => {
  const s = await server();
  const down = { on: 'refused' };
  const db = await open(s.url, { fetch: flaky(down).fetch });
  try {
    await db.ready();
    db.from('tasks').insert({ title: 'draft', status: 'open' });
    const row = await db.from('tasks').where('title', 'draft').first();
    assert.ok(row.id >= 2 ** 52);
    // By the temporary id: the server never saw it.
    const p = db.from('tasks').where('id', row.id).update({ title: 'final' });
    down.on = null;
    db.setOnline(true);
    await p;
    const open = await s.run('get tasks where status = "open" select title order title');
    assert.deepEqual(open.map((r) => r.title), ['final', 'one', 'two']);
    await until(async () => (await db.from('tasks').where('title', 'final').first())?.id < 2 ** 52, 'the copy came');
  } finally {
    db.close();
    s.close();
  }
});

// Sent by its key beside every write, one that names no id reached the row
// twice: `inc(1)` offline left the server 2 up, the replica 1.
test('a write behind an unanswered insert reaches its row once, by the id it was shown under or as it is written', opts, async () => {
  const s = await server();
  await s.run('create collection hits (key text @unique, page text, n int)');
  const sent = [];
  const db = await open(s.url, {
    shapes: [{ collection: 'hits', key: 'key' }],
    fetch: (u, init) => (init?.method === 'POST' && sent.push(init.body.split('\n').length), fetch(u, init)),
  });
  try {
    await db.ready();
    const hits = db.from('hits');
    // By the temporary id, in every way it can be named; and by the rest,
    // which reach the server's copy as they stand.
    const ways = {
      eq: [2, (r) => ['id', r.id]],
      list: [2, (r) => ['id', 'in', [1, r.id]]],
      from: [2, () => ['id', '>=', 2 ** 52]],
      raw: [2, (r) => [raw('id in ?', [r.id])]],
      text: [2, (r) => [raw(`page = 'text' and id = ${r.id}`)]],
      key: [1, (r) => ['key', r.key]],
      page: [1, (r) => ['page', r.page]],
      other: [1, () => [{ id: { ne: 5 }, page: 'other' }]],
    };
    for (const [page, [lines, where]] of Object.entries(ways)) {
      db.setOnline(false);
      hits.insert({ page, n: 1 });
      const row = await hits.where('page', page).first();
      const p = hits.where(...where(row)).update({ n: inc(1) });
      assert.equal((await hits.where('page', page).first()).n, 2, page);
      db.setOnline(true);
      await p;
      assert.equal(sent.at(-1), lines, page);
      assert.deepEqual(await s.run('get hits where page = $1 select n', [page]), [{ n: 2 }], page);
      await until(async () => (await hits.rows()).every((r) => r.id < 2 ** 52), "the server's copy in its place");
      assert.equal((await hits.where('page', page).first()).n, 2, page);
    }
    // In the batch that made it, where the write was lost.
    await db.batch(async (t) => {
      await t.from('hits').insert({ page: 'batch', n: 1 });
      const row = await t.from('hits').where('page', 'batch').first();
      await t.from('hits').where('id', row.id).update({ n: inc(1) });
      // One block with its insert, the row is there for a `require` to
      // count, but by the id the page alone knows it by.
      await assert.rejects(t.from('hits').where('id', row.id).update({ n: inc(1) }, { require: 1 }), /cannot reach a row whose insert the server has not answered yet/);
      await t.from('hits').where('page', 'batch').update({ n: inc(1) }, { require: 1 });
    });
    assert.equal(sent.at(-1), 4);
    assert.deepEqual(await s.run('get hits where page = "batch" select n'), [{ n: 3 }]);
  } finally {
    db.close();
    s.close();
  }
});

test('writes made offline survive a reload of the page, and go once it is back', opts, async () => {
  installIndexedDB();
  const s = await server();
  const first = await open(s.url, { fetch: flaky({ on: 'refused' }).fetch, persist: 'reload' });
  await first.ready();
  first.setOnline(false);
  first.from('tasks').insert({ title: 'kept', status: 'open' }).catch(() => {});
  first.from('tasks').where('key', 'a').update({ title: 'ONE' }).catch(() => {});
  assert.equal(first.status()[0].pending, 2);
  // What a page closed now leaves in IndexedDB.
  await first.stored();
  first.close();

  const second = await open(s.url, { persist: 'reload' });
  try {
    assert.equal(second.status()[0].pending, 2, 'the writes came back with the replica');
    assert.ok(await second.from('tasks').where('title', 'kept').first(), 'and so did their rows');
    await second.pushed();
    const open = await s.run('get tasks where status = "open" select title order title');
    assert.deepEqual(open.map((r) => r.title), ['ONE', 'kept', 'two']);
    await until(
      async () => (await second.from('tasks').where('title', 'kept').rows()).every((r) => r.id < 2 ** 52),
      'the copy in place',
    );
    assert.equal((await second.from('tasks').where('title', 'kept').rows()).length, 1);
  } finally {
    second.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

/** The locks a server holds and a replica of those `owner` holds, its rows made under `name`. */
async function locksOf(owner, over = {}) {
  const s = await server();
  await s.run('create collection locks (name text @unique, owner text @hash)');
  await s.run('put locks [{id: 1, name: "nightly", owner: "w1"}, {id: 2, name: "hourly", owner: "w2"}]');
  const sent = [];
  const net = { on: true };
  const db = await open(s.url, {
    shapes: [{ collection: 'locks', where: { owner }, key: 'name' }],
    ...over,
    fetch: async (u, init) => {
      if (init?.method !== 'POST') return fetch(u, init);
      if (!net.on) throw new TypeError('fetch failed');
      sent.push([new URL(u).pathname, init.body.split('\n').map((l) => JSON.parse(l).query)]);
      return fetch(u, init);
    },
  });
  await db.ready();
  return { s, db, sent, net, locks: db.from('locks'), held: () => s.run('get locks select id, name, owner order id') };
}
const w1 = { id: 1, name: 'nightly', owner: 'w1' };
const w2 = { id: 2, name: 'hourly', owner: 'w2' };

// The option was dropped on a replica: the line went out a bare `put`, and
// another's lock was written over, on the server and on the device.
test('an insert if absent on a replica writes over no row, and answers what the server wrote', opts, async () => {
  const { s, db, sent, locks, held } = await locksOf('w2');
  try {
    // A row the server alone holds, by its id: shown until the server
    // answers, then taken back, and never the server's row touched.
    let p = locks.insert({ id: 1, name: 'nightly', owner: 'w2' }, { ifAbsent: true });
    assert.equal((await locks.where('id', 1).first()).owner, 'w2');
    assert.equal(await p, 0);
    assert.deepEqual(sent.pop(), ['/query', ['put locks {id: $1, name: $2, owner: $3} if absent']]);
    assert.equal(await locks.where('id', 1).first(), null);
    // By its key, under a temporary id or an id of its own.
    assert.equal(await locks.insert({ name: 'nightly', owner: 'w2' }, { ifAbsent: true }), 0);
    assert.equal(await locks.insert({ id: 9, name: 'nightly', owner: 'w2' }, { ifAbsent: true }), 0);
    assert.equal(db.local.rows('get _sync_temps count')[0].count, 0);
    // One the replica holds, by id or by key: passed over here at once.
    for (const doc of [{ id: 2, name: 'x' }, { name: 'hourly' }, { id: 7, name: 'hourly' }]) {
      p = locks.insert({ ...doc, owner: 'mine' }, { ifAbsent: true });
      assert.deepEqual(await locks.rows(), [w2]);
      assert.equal(await p, 0);
    }
    assert.deepEqual(await held(), [w1, w2]);
    // One no one holds is written, there and here.
    assert.equal(await locks.insert({ id: 5, name: 'weekly', owner: 'w2' }, { ifAbsent: true }), 1);
    assert.equal(await locks.insert({ name: 'daily', owner: 'w2' }, { ifAbsent: true }), 1);
    await until(async () => (await locks.rows()).every((r) => r.id < 2 ** 52), "the server's copy in its place");
    assert.deepEqual((await locks.order('name').rows()).map((r) => r.name), ['daily', 'hourly', 'weekly']);
    // `false` is the plain insert, which writes over.
    assert.equal(await locks.insert({ id: 2, name: 'hourly', owner: 'w2' }, { ifAbsent: false }), 1);
    assert.deepEqual(sent.pop(), ['/query', ['put locks {id: $1, name: $2, owner: $3}']]);
    await assert.rejects(locks.insert({ id: 2 }, { ifAbsent: 'yes' }), { message: 'ifAbsent is true or false: "yes"' });
  } finally {
    db.close();
    s.close();
  }
});

// Which of several the server passed over, a count of them all does not
// say: each goes as a line of its own, in one block under one key.
test('an insert if absent of several documents takes back each one the server passed over', opts, async () => {
  const { s, db, sent, locks, held } = await locksOf('w2');
  try {
    const owner = 'w2';
    const p = locks.insert(
      [{ name: 'daily', owner }, { id: 1, name: 'nightly', owner }, { id: 2, owner }, { name: 'nightly', owner }, { id: 6, name: 'weekly', owner }, { id: 6, name: 'again', owner }],
      { ifAbsent: true },
    );
    assert.deepEqual((await locks.order('name').rows()).map((r) => r.name), ['daily', 'hourly', 'nightly', 'weekly']);
    assert.equal(await p, 2);
    const [path, lines] = sent.pop();
    assert.equal(path, '/batch');
    assert.deepEqual([lines.length, lines.every((l) => l.endsWith(' if absent'))], [6, true]);
    assert.deepEqual((await locks.order('name').rows()).map((r) => r.name), ['daily', 'hourly', 'weekly']);
    assert.deepEqual((await held()).map((r) => `${r.name} ${r.owner}`), ['nightly w1', 'hourly w2', 'daily w2', 'weekly w2']);
    // A `require` over several asks for all of them, or none.
    const both = [{ name: 'a', owner }, { name: 'b', owner }];
    assert.equal(await locks.insert(both, { ifAbsent: true, require: 2 }), 2);
    assert.equal(await locks.insert(both, { ifAbsent: true, require: 0 }), 0);
    await assert.rejects(locks.insert([{ name: 'c', owner }, { name: 'nightly', owner }], { ifAbsent: true, require: 2, reason: 'taken' }), (e) => e.status === 412 && e.reason === 'taken');
    assert.equal(await locks.where('name', 'in', ['c', 'nightly']).count(), 0, 'both put back');
    sent.length = 0;
    await assert.rejects(locks.insert([{ name: 'c', owner }, { name: 'd', owner }], { ifAbsent: true, require: 1 }), {
      message: 'a synced insert of 2 documents with ifAbsent requires all of them, or 0 (got 1)',
    });
    // One the replica holds is refused here, before anything is sent.
    await assert.rejects(locks.insert({ name: 'hourly', owner }, { ifAbsent: true, require: 1, reason: 'taken' }), (e) => e.reason === 'taken');
    assert.deepEqual(sent, []);
    assert.equal(db.status()[0].pending, 0);
  } finally {
    db.close();
    s.close();
  }
});

test('an insert if absent in a batch, of no key, and of a row sent meanwhile lands as the server has it', opts, async () => {
  const { s, db, sent, locks, held } = await locksOf('w2');
  try {
    // Two lines come before the one passed over.
    const n = await db.batch(async (t) => {
      const rows = t.from('locks');
      await rows.insert([{ name: 'daily', owner: 'w2' }, { name: 'weekly', owner: 'w2' }], { ifAbsent: true });
      await rows.where('name', 'hourly').update({ owner: 'w2' });
      await rows.insert({ name: 'nightly', owner: 'w2' }, { ifAbsent: true });
    });
    assert.equal(n, 3);
    assert.equal(sent.pop()[1].length, 4);
    await until(async () => (await locks.order('name').rows()).map((r) => r.name).join() === 'daily,hourly,weekly', 'the one taken back');
    // The server's own row came while the write waited: it stays.
    db.setOnline(false);
    const p = locks.insert({ id: 50, name: 'monthly', owner: 'w2' }, { ifAbsent: true });
    await s.run('put locks {id: 50, name: "yearly", owner: "w2"}');
    db.setOnline(true);
    assert.equal(await p, 0);
    await until(async () => (await locks.where('id', 50).first())?.name === 'yearly', "the server's row 50");
    assert.equal((await held()).length, 5);
  } finally {
    db.close();
    s.close();
  }
  // With nothing to match it by, it waits for the server, and answers it.
  const t = await locksOf('w2', { shapes: [{ collection: 'locks', where: { owner: 'w2' } }] });
  try {
    const p = t.locks.insert([{ name: 'nightly', owner: 'w2' }, { name: 'daily', owner: 'w2' }], { ifAbsent: true });
    assert.equal(await t.locks.count(), 1);
    assert.equal(await p, 1);
    await until(async () => (await t.locks.count()) === 2, 'the row it made');
  } finally {
    t.db.close();
    t.s.close();
  }
});

// By the name the replica's row had, each write behind the lock reached the
// row of whoever holds it: a delete of `owner = 'w2'` took w1's.
test("a write behind a lock not taken leaves alone the row of whoever holds it", opts, async () => {
  const { s, db, locks, held } = await locksOf('w2');
  const nightly = { name: 'nightly', owner: 'w2' };
  try {
    const takes = [
      () => locks.insert(nightly, { ifAbsent: true }).then((n) => assert.equal(n, 0)),
      () => assert.rejects(locks.insertNew(nightly), { status: 409 }),
      () => assert.rejects(locks.insert(nightly), { status: 409 }),
    ];
    for (const take of takes) {
      for (const act of [(l) => l.update({ owner: 'w3' }), (l) => l.delete()]) {
        const taking = take();
        await act(locks.where({ owner: 'w2', name: { ne: 'hourly' } }));
        await taking;
        assert.deepEqual(await held(), [w1, w2]);
        assert.deepEqual(await locks.rows(), [w2]);
      }
    }
    // One that requires the row is told at once that the server has not said
    // whether it holds it, whatever names it: queued, it came back refused
    // for a reason of its own.
    const taking = locks.insert({ name: 'daily', owner: 'w2' }, { ifAbsent: true });
    const { id } = await locks.where('name', 'daily').first();
    for (const by of [{ id }, { name: 'daily' }, { owner: 'w2', name: { ne: 'hourly' } }]) {
      await assert.rejects(locks.where(by).delete({ require: 1, reason: 'not held' }), { message: 'a write with `require` cannot reach a row whose insert the server has not answered yet' });
    }
    assert.equal(await taking, 1);
    await until(async () => (await locks.where('name', 'daily').first())?.id < 2 ** 52, "the server's copy in its place");
    assert.equal(await locks.where({ name: 'daily', owner: 'w2' }).delete({ require: 1 }), 1);
    assert.deepEqual(await held(), [w1, w2]);
  } finally {
    db.close();
    s.close();
  }
});

// Each had no test: taken back without the undo of the write behind it told,
// the row came back with that write's refusal; and a second insert offline
// took the first one's temporary id, and its place on the page.
test('a lock taken back stays back when the write behind it is refused, and two in a row are two rows', opts, async () => {
  const { s, db, locks, held } = await locksOf('w2');
  try {
    db.setOnline(false);
    const taking = locks.insert({ id: 7, name: 'nightly', owner: 'w2' }, { ifAbsent: true });
    const renamed = locks.where('id', 7).update({ name: 'mine' }, { require: 1 });
    assert.equal((await locks.where('id', 7).first()).name, 'mine');
    db.setOnline(true);
    assert.equal(await taking, 0);
    await assert.rejects(renamed, { status: 412 });
    assert.deepEqual(await locks.rows(), [w2]);
    db.setOnline(false);
    const two = ['daily', 'weekly'].map((name) => locks.insert({ name, owner: 'w2' }, { ifAbsent: true }));
    const names = async () => (await locks.order('name').rows()).map((r) => r.name);
    assert.deepEqual(await names(), ['daily', 'hourly', 'weekly']);
    db.setOnline(true);
    assert.deepEqual(await Promise.all(two), [1, 1]);
    assert.deepEqual(await names(), ['daily', 'hourly', 'weekly']);
    assert.equal((await held()).length, 4);
  } finally {
    db.close();
    s.close();
  }
});

// A step of undo a document: each held the id of every row the stream had
// brought, 425 MB of 5 000 documents, and the page ran out of memory.
test('the undo of an insert if absent of many documents holds an id once, its rows come before its answer', opts, async () => {
  const s = await server();
  await s.run('create collection locks (name text @unique, owner text @hash)');
  let answer;
  const answered = new Promise((r) => (answer = r));
  const db = await open(s.url, {
    shapes: [{ collection: 'locks', key: 'name' }],
    fetch: async (u, init) => {
      const r = await fetch(u, init);
      if (init?.method === 'POST') await answered;
      return r;
    },
  });
  try {
    await db.ready();
    const docs = Array.from({ length: 300 }, (_, i) => ({ name: `n${i}`, owner: 'w2' }));
    const p = db.from('locks').insert(docs, { ifAbsent: true });
    await until(() => db.local.rows('get _sync_temps count')[0].count === 0, "the server's copies");
    const steps = JSON.parse(db.local.rows('get _sync_queue select undo')[0].undo);
    assert.deepEqual(steps.map((st) => st.kept), steps.map((st) => st.del));
    answer();
    assert.equal(await p, 300);
    assert.equal(await db.from('locks').count(), 300);
  } finally {
    answer();
    db.close();
    s.close();
  }
});

// 1.0.0-rc.1's leader relays an answer without its body: its follower took
// the lock for taken, and kept a row the server never had.
test('a lock whose answer a leader relays without its body is no lock taken', opts, async () => {
  const locks = fakeLocks();
  const Channel = globalThis.BroadcastChannel;
  globalThis.BroadcastChannel = class extends Channel {
    postMessage({ body: _, ...m }) {
      super.postMessage(m);
    }
  };
  let a, b;
  try {
    a = await locksOf('w2', { leader: 'auto', locks });
    globalThis.BroadcastChannel = Channel;
    b = await open(a.s.url, { shapes: [{ collection: 'locks', where: { owner: 'w2' }, key: 'name' }], leader: 'auto', locks });
    await b.ready();
    const rows = b.from('locks');
    const unsaid = { message: 'the server answered, and the tab that leads, of an earlier version, did not say whether it wrote: load that tab again' };
    for (const doc of [{ id: 9, name: 'nightly' }, { name: 'nightly' }]) {
      await assert.rejects(rows.insert({ ...doc, owner: 'w2' }, { ifAbsent: true }), unsaid);
      assert.deepEqual(await rows.rows(), [w2]);
    }
    // One the server wrote comes by the stream, the leader's.
    await assert.rejects(rows.insert({ name: 'daily', owner: 'w2' }, { ifAbsent: true }), unsaid);
    await until(async () => (await rows.where('name', 'daily').first())?.id < 2 ** 52, "the server's row");
    // Every other write is answered as it was.
    assert.equal(await rows.insert({ name: 'weekly', owner: 'w2' }), 1);
    assert.equal(a.sent.length, 4, 'the leader sent them');
    assert.equal((await a.held()).length, 4);
    assert.equal(b.status()[0].pending, 0);
  } finally {
    globalThis.BroadcastChannel = Channel;
    b?.close();
    a?.db.close();
    a?.s.close();
  }
});

test("a lock not taken is taken back in a tab that follows, and after a reload", opts, async () => {
  const idb = installIndexedDB();
  const locks = fakeLocks();
  const a = await locksOf('w2', { leader: 'auto', locks });
  const b = await open(a.s.url, { shapes: [{ collection: 'locks', where: { owner: 'w2' }, key: 'name' }], leader: 'auto', locks });
  let c;
  try {
    await b.ready();
    const rows = b.from('locks');
    const p = rows.insert({ name: 'nightly', owner: 'w2' }, { ifAbsent: true });
    assert.ok(await rows.where('name', 'nightly').first());
    assert.equal(await p, 0);
    assert.equal(await rows.where('name', 'nightly').first(), null);
    assert.equal(await rows.insert({ name: 'daily', owner: 'w2' }, { ifAbsent: true }), 1);
    assert.equal(a.sent.length, 2, 'the leader sent both');
    // The answer comes to a page opened again, which holds the undo alone.
    c = await locksOf('w2', { persist: 'locks' });
    c.net.on = false;
    c.locks.insert({ name: 'nightly', owner: 'w2' }, { ifAbsent: true }).catch(() => {});
    await c.db.stored();
    c.db.close();
    const again = await open(c.s.url, { shapes: [{ collection: 'locks', where: { owner: 'w2' }, key: 'name' }], persist: 'locks' });
    try {
      assert.ok(await again.from('locks').where('name', 'nightly').first(), 'shown until it is answered');
      await again.pushed();
      assert.deepEqual(await again.from('locks').rows(), [w2]);
      assert.deepEqual(await c.held(), [w1, w2]);
    } finally {
      again.close();
    }
  } finally {
    a.db.close();
    b.close();
    a.s.close();
    c?.db.close();
    c?.s.close();
    delete globalThis.indexedDB;
    idb.records.clear();
  }
});

// The undo stored with a write says what its answer is held to, read again
// as the page opens. One 1.0.0-rc.1 stored says nothing of it.
test('a write stored before a reload is put back where the server wrote fewer rows, and one 1.0.0-rc.1 stored is not', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  let db;
  try {
    for (const older of [false, true]) {
      let answer = () => new Response('{}', { status: 503 });
      const persist = `older ${older}`;
      const page = () => open(s.url, { persist, fetch: (u, init) => (init?.method === 'POST' ? answer() : fetch(u, init)) });
      const titles = async () => (await db.from('tasks').order('title').rows()).map((r) => r.title).join();
      db = await page();
      await db.ready();
      db.from('tasks').where('key', 'a').update({ title: 'mine' }).catch(() => {});
      db.batch(async (t) => {
        await t.from('tasks').insert({ title: 'new', status: 'open' });
        await t.from('tasks').where('key', 'b').delete();
      }).catch(() => {});
      await until(async () => (await titles()) === 'mine,new', 'the writes shown');
      if (older) {
        for (const { id, undo } of db.local.rows('get _sync_queue')) {
          const steps = JSON.parse(undo).map(({ c, del, put }) => ({ c, del, put }));
          db.local.run('set _sync_queue {undo: $1} where id = $2', [JSON.stringify(steps), id]);
        }
      }
      await db.stored();
      db.close();
      const answers = ['{"affected":0}', '{"ok":2,"results":[{"affected":1},{"affected":0}]}'];
      answer = () => new Response(answers.shift());
      db = await page();
      await db.pushed();
      assert.equal(await titles(), older ? 'mine,new' : 'new,one,two');
      db.close();
    }
  } finally {
    db?.close();
    s.close();
    delete globalThis.indexedDB;
    idb.records.clear();
  }
});

// 1.0.0-rc.1 took a temporary row away as the server's copy came and told no
// write waiting over it: the undo it stored with a delete of the row holds one
// there is no more. Landed, its stream past it, it is not put back.
test('a temporary row in an undo 1.0.0-rc.1 stored is not put back once its write lands', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  let db;
  try {
    let answer = () => new Response('{}', { status: 503 });
    const page = () => open(s.url, { persist: 'rc1', fetch: (u, init) => (init?.method === 'POST' ? answer() : fetch(u, init)) });
    db = await page();
    await db.ready();
    db.from('tasks').where('key', 'a').delete().catch(() => {});
    const [{ id }] = db.local.rows('get _sync_queue');
    const put = JSON.stringify([{ id: 2 ** 52, key: 'a', title: 'gone', status: 'open' }]);
    db.local.run('set _sync_queue {undo: $1} where id = $2', [JSON.stringify([{ c: 'tasks', del: [], put }]), id]);
    await db.stored();
    db.close();
    answer = () => new Response('{"affected":1}', { headers: { 'fennec-seq': '1' } });
    db = await page();
    await db.pushed();
    assert.deepEqual((await db.from('tasks').rows()).map((r) => r.title), ['two']);
  } finally {
    db?.close();
    s.close();
    delete globalThis.indexedDB;
    idb.records.clear();
  }
});

// A replica sends each write under a key of its own and queues it: one
// given a key was made again by a second call, and a wait held nothing.
test('a replica refuses an idempotency key and a wait on every write, and an option it does not know', opts, async () => {
  const { s, db, sent, locks } = await locksOf('w2');
  try {
    const writes = [
      (o) => locks.insert({ name: 'daily', owner: 'w2' }, o),
      (o) => locks.insertNew({ name: 'daily', owner: 'w2' }, o),
      (o) => locks.upsert({ name: 'hourly', owner: 'w2' }, { owner: 'w9' }, o),
      (o) => locks.where('name', 'hourly').update({ owner: 'w9' }, o),
      (o) => locks.where('name', 'hourly').delete(o),
    ];
    for (const write of writes) {
      await assert.rejects(write({ idempotencyKey: 'k' }), /^Error: an idempotency key is kept by a server: .* a replica sends each write under one of its own$/);
      await assert.rejects(write({ wait: 100 }), /^Error: wait holds a write at a server/);
      await assert.rejects(write({ requires: 1 }), /not `requires` -- did you mean `require`\?$/);
    }
    await assert.rejects(locks.insert({ name: 'daily' }, { ifabsent: true }), /did you mean `ifAbsent`\?$/);
    // A batch given a key was its writes twice at the second call.
    const all = (o) => db.batch(async (t) => void (await t.from('locks').insert({ name: 'daily', owner: 'w2' })), o);
    await assert.rejects(all({ idempotencyKey: 'k' }), /^Error: an idempotency key is kept by a server: .* a replica sends each write under one of its own$/);
    await assert.rejects(all({ wait: 100 }), /^Error: wait holds a write at a server/);
    for (const [o, what] of [[{ require: 1 }, '`require`'], [{ read: true }, '`read`'], ['k', 'a string']]) {
      await assert.rejects(all(o), { message: `a replica's batch takes no options, not ${what}` });
    }
    // Given up before it is made, a write is not queued.
    for (const write of [...writes, all]) await assert.rejects(write({ signal: AbortSignal.abort() }), { name: 'AbortError' });
    assert.deepEqual(await locks.rows(), [w2]);
    assert.deepEqual(sent, []);
    assert.equal(db.status()[0].pending, 0);
  } finally {
    db.close();
    s.close();
  }
});

// Copied field by field, each of these shows none: with the key made for it,
// a row of nothing else was written, here and on the server.
test('a document that is none is refused on a replica, never a row of its key alone', opts, async () => {
  const { s, db, sent, locks, held } = await locksOf('w2');
  try {
    const before = await held();
    const none = 'expected a document object';
    const fields = 'expected an object of fields as a document, not a';
    for (const [doc, message] of [
      [undefined, none], [null, none], ['daily', none], [[[{ name: 'daily' }]], none],
      [Promise.resolve({ name: 'daily' }), `${fields} Promise: await it first`],
      [new Map([['name', 'daily']]), `${fields} Map`],
    ]) {
      await assert.rejects(locks.insert(doc), { message });
      await assert.rejects(locks.insertNew([{ name: 'weekly', owner: 'w2' }, doc].flat()), { message });
    }
    assert.deepEqual(sent, []);
    assert.deepEqual([await locks.rows(), await held()], [[w2], before]);
    // One plainly empty is a new row, its key made for it.
    assert.equal(await locks.insert({}), 1);
    assert.equal((await held()).length, before.length + 1);
  } finally {
    db.close();
    s.close();
  }
});

/**
 * The page reloaded now: what IndexedDB holds as it stands, nothing the
 * page had out, in a fresh one of its own.
 */
function reloaded(idb) {
  const records = [...idb.records].map(([k, v]) => [k, structuredClone(v)]);
  return () => {
    const next = installIndexedDB();
    for (const [k, v] of records) next.records.set(k, v);
  };
}

// The queue was stored after the write, in the background, and nothing told
// the page when: a reload right after the tenth drop's write sent nine
// (Rookery's gap 22). `stored()` is that moment.
test('a reload once stored() resolved keeps every write made before it', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const a = await open(s.url, { persist: 'stored' });
  let b;
  try {
    await a.ready();
    a.setOnline(false);
    for (let i = 1; i <= 10; i++) a.from('tasks').insert({ title: `drop ${i}`, status: 'open' }).catch(() => {});
    await a.stored();
    const reload = reloaded(idb);
    a.close();
    reload();
    b = await open(s.url, { persist: 'stored' });
    assert.equal(b.status()[0].pending, 10, 'every write came back with the replica');
    assert.equal(await b.from('tasks').where('title', 'drop 10').count(), 1, 'and the last one\'s row');
  } finally {
    a.close();
    b?.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A tab that follows stores nothing: its writes go to the tab that leads,
// which stores them, and its `stored()` waits for that tab to say so.
test("a tab that follows is told its writes are stored once the leader's persist holds them", opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const a = await open(s.url, { leader: 'auto', locks, persist: 'tabs' });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, persist: 'tabs' });
  let c;
  try {
    await b.ready();
    a.setOnline(false);
    assert.equal(b.status()[0].leader, false);
    b.from('tasks').insert({ title: 'from b', status: 'open' }).catch(() => {});
    await b.stored();
    const reload = reloaded(idb);
    a.close();
    b.close();
    reload();
    c = await open(s.url, { persist: 'tabs', locks: fakeLocks() });
    const [op] = (await c.local.run('get _sync_queue')).rows ?? [];
    assert.match(op?.body ?? 'none', /from b/, "the follower's write was in the leader's store");
  } finally {
    a.close();
    b.close();
    c?.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

test('stored() is refused where the tab stores nothing, and with no persist resolves at once', opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const a = await open(s.url, { locks, persist: 'solo' });
  const b = await open(s.url, { locks, persist: 'solo' });
  const c = await open(s.url);
  try {
    await b.ready();
    b.from('tasks').where('key', 'b').update({ title: 'B' }).catch(() => {});
    await assert.rejects(b.stored(), /^Error: solo is stored by another replica/);
    await a.stored();
    await c.stored();
  } finally {
    a.close();
    b.close();
    c.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

/** `p`, failing past 5 s where it never settles: left pending, it ended its test naming nothing. */
function settles(p, what) {
  let t;
  const bound = new Promise((_, fail) => {
    t = setTimeout(() => fail(new assert.AssertionError({ message: `never happened: ${what}` })), 5000);
  });
  return Promise.race([p, bound]).finally(() => clearTimeout(t));
}

/** The next `crypto.subtle.encrypt`, a persist sealing its record, fails. */
function failSeal() {
  crypto.subtle.encrypt = async () => {
    delete crypto.subtle.encrypt;
    throw new Error('the seal failed');
  };
}

// A persist that failed is tried again: `stored()` after `onError` stores
// what it did not, and is not handed its failure. A replica closed answers
// with how its last persist ended.
test('stored() stores again where a persist failed, and once closed answers how its last ended', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { persist: 'again', cryptoKey, onError: (e) => errors.push(e) });
  let b;
  try {
    await a.ready();
    await a.stored();
    a.setOnline(false);
    failSeal();
    a.from('tasks').insert({ title: 'kept', status: 'open' }).catch(() => {});
    await until(() => errors.length, 'the persist failed');
    await a.stored();
    const reload = reloaded(idb);
    failSeal();
    a.from('tasks').insert({ title: 'lost', status: 'open' }).catch(() => {});
    a.close();
    await until(() => errors.length > 1, "the close's persist failed");
    await assert.rejects(a.stored(), /the seal failed/);
    reload();
    b = await open(s.url, { persist: 'again', cryptoKey });
    assert.equal(b.status()[0].pending, 1, 'the write stored again came back');
    assert.equal(await b.from('tasks').where('title', 'kept').count(), 1);
  } finally {
    delete crypto.subtle.encrypt;
    a.close();
    b?.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A follower asks the leader of the moment. One closed before the ask
// reached it is followed by the next, which is handed the follower's writes
// and its ask again -- or by the follower itself, which then stores them.
test("a follower's stored() is answered by the next leader where the one it asked closed, and refused at its own close", opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const tab = () => open(s.url, { leader: 'auto', locks, persist: 'next' });
  const a = await tab();
  await a.ready();
  const c = await tab();
  const b = await tab();
  let d;
  try {
    await c.ready();
    await b.ready();
    b.from('tasks').insert({ title: 'from b', status: 'open' }).catch(() => {});
    const asked = b.stored();
    // Before the write or the ask reaches it.
    a.close();
    await settles(asked, 'the next leader answered');
    assert.equal(c.status()[0].leader, true);
    b.from('tasks').insert({ title: 'again', status: 'open' }).catch(() => {});
    const again = b.stored();
    c.close();
    await settles(again, 'the tab asked itself once it led');
    assert.equal(b.status()[0].leader, true);
    d = await tab();
    await d.ready();
    const unanswered = d.stored();
    d.close();
    await assert.rejects(settles(unanswered, 'the close refused it'), /closed before its writes were stored/);
  } finally {
    a.close();
    b.close();
    c.close();
    d?.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// Tabs of one url and shapes share a leader whatever they persist under. One
// leading with no store, or another key, answered with its own `stored()`:
// the follower heard stored, and a reload of its key found no write.
// Tabs of one account share a leader whatever they persist under; no one's
// share one only under one key.
test("a follower's stored() is refused where the tab that leads stores nothing under its key", opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const token = fakeJwt({ sub: 'alice', exp: 1 });
  const a = await open(s.url, { leader: 'auto', locks, token });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, persist: 'mine', token });
  let c;
  try {
    await b.ready();
    a.setOnline(false);
    assert.equal(b.status()[0].leader, false);
    b.from('tasks').insert({ title: 'from b', status: 'open' }).catch(() => {});
    await assert.rejects(b.stored(), /^Error: the tab elected to lead stored nothing under mine$/);
    a.close();
    await until(() => b.status()[0].leader, 'b leads');
    c = await open(s.url, { leader: 'auto', locks, persist: 'theirs', token });
    await c.ready();
    c.from('tasks').insert({ title: 'from c', status: 'open' }).catch(() => {});
    await assert.rejects(c.stored(), /stored nothing under theirs/);
    await b.stored();
  } finally {
    a.close();
    b.close();
    c?.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A leader's persist that failed with no message failed: its follower was
// told stored where it read the empty message as none.
test("a follower's stored() is refused where the leader's persist failed with no message", opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const a = await open(s.url, { leader: 'auto', locks, persist: 'empty', cryptoKey });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, persist: 'empty', cryptoKey });
  try {
    await b.ready();
    await a.stored();
    a.setOnline(false);
    crypto.subtle.encrypt = async () => {
      throw new Error('');
    };
    b.from('tasks').insert({ title: 'from b', status: 'open' }).catch(() => {});
    await assert.rejects(b.stored(), /stored nothing under empty/);
    delete crypto.subtle.encrypt;
    await b.stored();
  } finally {
    delete crypto.subtle.encrypt;
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

const aes = () => crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false, ['encrypt', 'decrypt']);
/** The store's records as they stand, copied: a store held to them is held byte for byte. */
const asStored = (idb) => new Map([...idb.records].map(([k, v]) => [k, structuredClone(v)]));
/** The writes a replica kept unsent in the store under `key`, as `restore` reads them back. */
async function queued(key, cryptoKey) {
  const d = await Fennec.open(wasm);
  try {
    return (await restore(d, key, { cryptoKey })) ? (d.run('get _sync_queue').rows ?? []).length : 0;
  } finally {
    d.close();
  }
}

// A wrong `cryptoKey` once restored nothing, which the replica took for a
// cache it could seed again: its first persist stored the seed's image over
// the sealed store, the writes it held unsent with it (1.0's review). A
// store that does not restore is kept, and the sync refused.
test('a store that does not open under the key given is kept with its writes, and the right key sends them', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const [right, wrong] = [await aes(), await aes()];
  const started = [];
  /** The sync's refusal; a sync that started instead is closed, and fails the test. */
  const refused = async (o) => {
    try {
      started.push(await open(s.url, o));
    } catch (e) {
      return e;
    }
    assert.fail(`the sync started: ${JSON.stringify(Object.keys(o))}`);
  };
  try {
    const first = await open(s.url, { fetch: flaky({ on: 'refused' }).fetch, persist: 'sealed', cryptoKey: right });
    started.push(first);
    await first.ready();
    first.setOnline(false);
    first.from('tasks').insert({ title: 'kept', status: 'open' }).catch(() => {});
    first.from('tasks').where('key', 'a').update({ title: 'ONE' }).catch(() => {});
    await until(async () => (await queued('sealed', right)) === 2, 'both writes stored');
    first.close();
    // Every persist of its database started by now has settled: a restore
    // waits its turn behind them, and finds nothing under this name.
    assert.equal(await restore(first.local, 'nothing here'), false);
    const stored = asStored(idb);

    const e = await refused({ persist: 'sealed', cryptoKey: wrong });
    assert.ok(e instanceof FennecError);
    assert.match(e.message, /stored under sealed does not restore \(sealed: record 0 does not open.*\): it is kept as it stands/);
    assert.match((await refused({ persist: 'sealed' })).message, /stored under sealed does not restore \(sealed is sealed: restore needs its cryptoKey\)/);
    assert.deepEqual(asStored(idb), stored, 'the store as it stood');

    const second = await open(s.url, { persist: 'sealed', cryptoKey: right });
    started.push(second);
    assert.equal(second.status()[0].pending, 2, 'its writes came back with it');
    await second.pushed();
    const open_ = await s.run('get tasks where status = "open" select title order title');
    assert.deepEqual(open_.map((r) => r.title), ['ONE', 'kept', 'two']);
  } finally {
    for (const r of started) r.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

test('two replicas increment offline, and both land: the server holds +2, and both see it', opts, async () => {
  const s = await server();
  const [a, b] = [await open(s.url), await open(s.url)];
  try {
    await a.ready();
    await b.ready();
    a.setOnline(false);
    b.setOnline(false);
    // Each applies its own at once, from the 1 it holds.
    for (const r of [a, b]) {
      r.from('tasks').where('key', 'a').update({ priority: inc(1) }).catch(() => {});
      assert.equal((await r.from('tasks').where('key', 'a').first()).priority, 2);
    }
    a.setOnline(true);
    b.setOnline(true);
    await a.pushed();
    await b.pushed();
    // The server worked each out again over what it held: 1 + 1 + 1.
    assert.deepEqual(await s.run('get tasks select priority where key = "a"'), [{ priority: 3 }]);
    for (const r of [a, b]) {
      await until(
        async () => (await r.from('tasks').where('key', 'a').first()).priority === 3,
        "the server's sum on the replica",
      );
    }
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

// integrations/sync-scenarios.json holds what a replica shows in between,
// over a scripted server; this holds where a real one and both replicas end.
test('two replicas write the same rows, one of them offline: the server and both end at the write answered last', opts, async () => {
  const s = await server();
  await s.run('put tasks {key: "d", title: "four", status: "open", priority: 7}');
  const [a, b] = [await open(s.url), await open(s.url)];
  const shown = async (r) => (await r.from('tasks').select('key', 'title').order('key').rows()).map((x) => `${x.key}=${x.title}`);
  try {
    await a.ready();
    await b.ready();
    a.setOnline(false);
    // a, offline: a set, a delete and a set, each shown at once.
    a.from('tasks').where('key', 'a').update({ title: 'mine' }).catch(() => {});
    a.from('tasks').where('key', 'b').delete().catch(() => {});
    a.from('tasks').where('key', 'd').update({ title: 'mine' }).catch(() => {});
    assert.deepEqual(await shown(a), ['a=mine', 'd=mine']);
    // b, online, over the same rows: each answered before a's.
    await b.from('tasks').where('key', 'a').update({ title: 'theirs' });
    await b.from('tasks').where('key', 'b').update({ title: 'theirs' });
    await b.from('tasks').where('key', 'd').delete();
    assert.deepEqual(
      (await s.run('get tasks where status = "open" select key, title order by key')).map((x) => `${x.key}=${x.title}`),
      ['a=theirs', 'b=theirs'],
    );
    a.setOnline(true);
    await a.pushed();
    // a's are answered last: its set over b's set, its delete over b's
    // set, and its set over the row b deleted, which writes no row.
    const ends = ['a=mine'];
    assert.deepEqual(
      (await s.run('get tasks where status = "open" select key, title order by key')).map((x) => `${x.key}=${x.title}`),
      ends,
    );
    for (const r of [a, b]) {
      await until(async () => JSON.stringify(await shown(r)) === JSON.stringify(ends), 'the server\'s rows on the replica');
    }
    assert.equal(a.status()[0].pending, 0);
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

test("the leader sends a follower's writes, and the follower is told the answer", opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  const posts = { a: 0, b: 0 };
  let refuse = false;
  const counting = (tab) => (u, init) => {
    if (init?.method === 'POST') {
      posts[tab]++;
      if (refuse) return Promise.resolve(new Response('{"error":"denied"}', { status: 403 }));
    }
    return fetch(u, init);
  };
  const a = await open(s.url, { leader: 'auto', locks, fetch: counting('a') });
  await a.ready();
  const refused = [];
  const b = await open(s.url, { leader: 'auto', locks, fetch: counting('b'), onRefused: (e) => refused.push(e.status) });
  try {
    await b.ready();
    assert.equal(await b.from('tasks').insert({ title: 'from b', status: 'open' }), 1);
    assert.deepEqual(posts, { a: 1, b: 0 }, 'only the leader sends');
    await until(
      async () => (await b.from('tasks').where('title', 'from b').rows()).every((r) => r.id < 2 ** 52),
      "b's row is the server's",
    );
    assert.equal(b.status()[0].pending, 0);

    refuse = true;
    await assert.rejects(b.from('tasks').where('key', 'a').update({ title: 'NOPE' }), /denied/);
    assert.equal((await b.from('tasks').where('key', 'a').first()).title, 'one', 'put back in the follower');
    assert.deepEqual(refused, [403]);
    assert.equal(posts.b, 0);
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

test('a new leader sends what the tabs before it had not', opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const a = await open(s.url, { leader: 'auto', locks, fetch: flaky({ on: 'refused' }).fetch, persist: 'tabs' });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, persist: 'tabs' });
  try {
    await b.ready();
    a.from('tasks').insert({ title: 'from a', status: 'open' }).catch(() => {});
    const fromB = b.from('tasks').insert({ title: 'from b', status: 'open' });
    await until(() => a.status()[0].pending === 2, 'the leader holds both writes');
    await new Promise((r) => setTimeout(r, 50));
    // The leader goes, its write unsent: the next one takes over.
    a.close();
    await fromB;
    await b.pushed();
    assert.equal(b.status()[0].leader, true);
    assert.equal((await s.run('get tasks where title = "from a" count'))[0].count, 1);
    assert.equal((await s.run('get tasks where title = "from b" count'))[0].count, 1);
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// Tabs share a leader by the url, each shape's fingerprint and the account
// (js-client.md#one-account). Named by the collections alone, a tab of
// another filter followed and kept the leader's rows as its own shape, and
// a tab of another account had its writes sent under the leader's token.
test('tabs with two filters on one collection each keep their own rows, over a stream each', opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  let streams = 0;
  const count = (u, init) => {
    if (String(u).includes('/changes')) streams++;
    return fetch(u, init);
  };
  const shapes = (status) => [{ collection: 'tasks', where: { status }, key: 'key' }];
  const titles = async (db) => (await db.from('tasks').order('key').rows()).map((r) => r.title);
  const a = await open(s.url, { leader: 'auto', locks, fetch: count, shapes: shapes('open') });
  const b = await open(s.url, { leader: 'auto', locks, fetch: count, shapes: shapes('closed') });
  try {
    await Promise.all([a.ready(), b.ready()]);
    assert.equal(streams, 2, 'each filter its own stream');
    assert.deepEqual([a.status()[0].leader, b.status()[0].leader], [true, true]);
    assert.deepEqual(await titles(a), ['one', 'two']);
    assert.deepEqual(await titles(b), ['three']);
    await s.run('put tasks {key: "d", title: "four", status: "closed", priority: 9}');
    await until(async () => (await b.from('tasks').count()) === 2, 'the closed row reached its tab');
    assert.deepEqual(await titles(a), ['one', 'two'], 'and not the other');
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

test('tabs of two accounts each send their own writes and hear their own rows, and tabs of one share a leader', { skip, concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-accounts-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'notes read,write where owner = $jwt.sub\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  const exp = Math.floor(Date.now() / 1000) + 600;
  const locks = fakeLocks();
  const posts = { a: 0, b: 0, c: 0 };
  let streams = 0;
  const counting = (tab) => (u, init) => {
    if (init?.method === 'POST') posts[tab]++;
    if (String(u).includes('/changes')) streams++;
    return fetch(u, init);
  };
  const tabs = [];
  // Each tab a token of its own: an `exp` apart is another token of one account.
  const tab = async (name, sub) => {
    const db = await sync({
      url: s.url,
      token: await jwt(secret, { sub, exp: exp + tabs.length }),
      local: await Fennec.open(wasm),
      leader: 'auto',
      locks,
      fetch: counting(name),
      shapes: [{ collection: 'notes' }],
    });
    tabs.push(db);
    return db;
  };
  const titles = async (db) => (await db.from('notes').order('title').rows()).map((r) => r.title);
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection notes (owner text @hash, title text)');
    await root.run('put notes [{owner: "alice", title: "hers"}, {owner: "bob", title: "his"}]');
    const a = await tab('a', 'alice');
    await a.ready();
    const b = await tab('b', 'bob');
    await b.ready();
    assert.equal(streams, 2, 'each account its own stream');
    assert.deepEqual([a.status()[0].leader, b.status()[0].leader], [true, true]);
    assert.deepEqual(await titles(b), ['his'], "bob's tab is fed none of alice's rows");
    await b.from('notes').insert({ owner: 'bob', title: 'by bob' });
    await a.from('notes').insert({ owner: 'alice', title: 'by alice' });
    assert.deepEqual(posts, { a: 1, b: 1, c: 0 }, 'each account sends its own writes');

    // A second tab of alice's, with a token of its own: it follows her leader.
    const c = await tab('c', 'alice');
    await c.ready();
    assert.equal(c.status()[0].leader, false);
    assert.deepEqual(await titles(c), ['by alice', 'hers']);
    await c.from('notes').insert({ owner: 'alice', title: 'by her second tab' });
    assert.deepEqual(posts, { a: 2, b: 1, c: 0 }, "her leader sends her second tab's write");
    assert.equal(streams, 2, 'and opens no stream for it');
    assert.deepEqual(
      (await root.run('get notes order title')).rows.map((r) => `${r.owner}: ${r.title}`),
      ['alice: by alice', 'bob: by bob', 'alice: by her second tab', 'alice: hers', 'bob: his'],
    );
  } finally {
    for (const db of tabs) db.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A tab with no token elects with the tabs of none under its `persist`
// key: they share one replica, their leader sends with no token and hears
// the rows a server shows anyone. The first token handed to any of them
// makes every one that account's, and they move to its election together,
// one leader still (js-client.md#one-account).
test("the tabs elected as no one's are bound by the first token any of them is handed, and move to its election under one leader", opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const posts = { a: 0, b: 0 };
  const streams = { a: 0, b: 0 };
  // Streams open: each ends at its abort, as a server here ends none.
  const live = { a: 0, b: 0 };
  const urls = [];
  const counting = (tab) => (u, init) => {
    if (init?.method === 'POST') posts[tab]++;
    if (String(u).includes('/changes')) {
      urls.push(`${tab} ${String(u).split('?')[1] ?? ''}`);
      streams[tab]++;
      live[tab]++;
      init.signal?.addEventListener('abort', () => live[tab]--);
    }
    return fetch(u, init);
  };
  const a = await open(s.url, { leader: 'auto', locks, fetch: counting('a'), persist: 'tabs' });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, fetch: counting('b'), persist: 'tabs' });
  try {
    await b.ready();
    assert.equal(b.status()[0].leader, false);
    await b.from('tasks').insert({ title: 'before', status: 'open' });
    assert.deepEqual(posts, { a: 1, b: 0 }, 'the leader of no one sends it');
    // Handed to the follower, the token binds the leader too: a server
    // that asks for no token takes any. The follower moved first, and
    // leads its account's election once the leader let go of the store.
    b.setToken(fakeJwt({ sub: 'alice', exp: 1 }));
    const asked = b.stored();
    await until(
      () => b.status()[0].leader && !a.status()[0].leader && a.status()[0].seeded && !b.status()[0].unkept,
      "one leader of alice's, which stores, the other tab fed by it",
    );
    await asked;
    assert.throws(() => a.setToken(fakeJwt({ sub: 'bob', exp: 1 })), /another account/, "the tab it bound is alice's");
    const before = { ...streams };
    await a.from('tasks').insert({ title: 'after', status: 'open' });
    assert.equal(posts.a, 1, 'the tab that stepped down sends nothing');
    assert.equal(posts.b, 1, "alice's leader sends its write");
    await s.run('put tasks {key: "z", title: "remote", status: "open", priority: 1}');
    await until(async () => (await a.from('tasks').where('key', 'z').first())?.title === 'remote', 'the change reached the follower');
    assert.equal(streams.a, before.a, 'over no stream of its own');
    assert.deepEqual(live, { a: 0, b: 1 }, 'the stream of the tab that stepped down ended');
    // Its rows and cursor were its leader's: it goes on from them, seeded no more.
    assert.match(urls.find((u) => u.startsWith('b')), /since=[1-9]/, 'the tab that leads now resumed');
    await a.stored();
    for (const t of ['before', 'after']) assert.equal((await s.run(`get tasks where title = "${t}" count`))[0].count, 1, t);
    // The lock of no one's election, granted to the tab that left it, is
    // let go of: its close lets go of alice's, and her other tab leads.
    b.close();
    await until(() => a.status()[0].leader && !a.status()[0].unkept, "alice's other tab leads, and stores, once her leader closed");
    await a.from('tasks').insert({ title: 'last', status: 'open' });
    assert.equal((await s.run('get tasks where title = "last" count'))[0].count, 1);
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A page that takes every token from its provider: the tabs start with
// none, and the leader's first 401 asks for alice's. Every tab moves to her
// election with it, one leader sending their writes over one stream.
test("tabs started with no token follow one leader once the provider hands over their account's", { skip, concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-provider-tabs-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'notes read,write where owner = $jwt.sub\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  const exp = Math.floor(Date.now() / 1000) + 600;
  const locks = fakeLocks();
  const posts = { a: 0, b: 0, c: 0 };
  const counting = (tab) => (u, init) => {
    if (init?.method === 'POST') posts[tab]++;
    return fetch(u, init);
  };
  const tabs = [];
  const tab = async (name) => {
    const db = await sync({
      url: s.url,
      tokenProvider: () => jwt(secret, { sub: 'alice', exp }),
      local: await Fennec.open(wasm),
      leader: 'auto',
      locks,
      fetch: counting(name),
      shapes: [{ collection: 'notes' }],
    });
    tabs.push(db);
    return db;
  };
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection notes (owner text @hash, title text)');
    await root.run('put notes [{owner: "alice", title: "hers"}, {owner: "bob", title: "his"}]');
    const [a, b, c] = [await tab('a'), await tab('b'), await tab('c')];
    await until(
      () => tabs.filter((t) => t.status()[0].leader).length === 1 && tabs.every((t) => t.status()[0].seeded),
      'one leader, every tab seeded',
    );
    const leader = tabs.find((t) => t.status()[0].leader);
    const name = 'abc'[tabs.indexOf(leader)];
    for (const t of tabs) assert.deepEqual((await t.from('notes').rows()).map((r) => r.title), ['hers'], "her rows alone");
    const sent = { ...posts };
    await Promise.all([a, b, c].map((t, i) => t.from('notes').insert({ owner: 'alice', title: `by ${'abc'[i]}` })));
    for (const k of 'abc') assert.equal(posts[k], sent[k] + (k === name ? 3 : 0), `${k}'s posts`);
    assert.deepEqual(
      (await root.run('get notes where owner = "alice" order title')).rows.map((r) => r.title),
      ['by a', 'by b', 'by c', 'hers'],
    );
  } finally {
    for (const db of tabs) db.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A tab that moves to its account's election follows a leader that may be
// further on than the one it followed: it is seeded again by it. Followed
// on from its own rows, it never heard what changed in between.
test("tabs that move to their account's election are seeded again by its leader", opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const token = fakeJwt({ sub: 'alice', exp: 1 });
  const hellos = [];
  const Channel = globalThis.BroadcastChannel;
  globalThis.BroadcastChannel = class extends Channel {
    postMessage(msg) {
      if (msg.t === 'hello') hellos.push(msg.c);
      super.postMessage(msg);
    }
  };
  const m = await open(s.url, { leader: 'auto', locks, token });
  await m.ready();
  const l = await open(s.url, { leader: 'auto', locks, persist: 'tabs' });
  await l.ready();
  const f = await open(s.url, { leader: 'auto', locks, persist: 'tabs' });
  try {
    await f.ready();
    assert.deepEqual([m, l, f].map((t) => t.status()[0].leader), [true, true, false]);
    // No one's leader hears nothing more; alice's does.
    l.setOnline(false);
    await s.run('put tasks {key: "z", title: "missed", status: "open", priority: 1}');
    await until(async () => (await m.from('tasks').where('key', 'z').first())?.title === 'missed', "alice's leader heard it");
    f.setToken(token);
    for (const [t, name] of [[f, 'the tab handed the token'], [l, 'the tab it bound']]) {
      await until(async () => (await t.from('tasks').where('key', 'z').first())?.title === 'missed', `${name} was seeded by alice's leader`);
    }
    assert.deepEqual([m, l, f].map((t) => t.status()[0].leader), [true, false, false]);
    // The leader that moved asked who leads there, and had no tab posted rows for it.
    assert.ok(hellos.some((c) => c?.length === 0) && hellos.every(Array.isArray), JSON.stringify(hellos));
  } finally {
    globalThis.BroadcastChannel = Channel;
    m.close();
    l.close();
    f.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// The writes a tab elected as no one's holds are its account's once a
// token binds it: those the store kept from a tab that closed, and those a
// tab that closed handed it, go under its token. Dropped, as a tab that
// still holds them would hand them over again, they were lost.
//
// The write's answer is held till the server is read holding it: a tab
// hears its write landed only after the server landed it, so its queue,
// read straight after a count that held the write, still held it where
// the count's answer came first (1 !== 0, one run on CI).
test("a write the store kept from a tab that closed goes under the first token handed to the tab that took the store", opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const down = { on: 'refused' };
  const { fetch: offline } = flaky(down);
  const a = await open(s.url, { leader: 'auto', locks, fetch: offline, persist: 'tabs' });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, fetch: offline, persist: 'tabs' });
  try {
    await b.ready();
    a.from('tasks').insert({ title: 'a1', status: 'open' }).catch(() => {});
    await a.stored();
    a.close();
    await until(() => b.status()[0].leader && b.status()[0].pending === 1, 'the next tab took the store and the write in it');
    b.setToken(fakeJwt({ sub: 'alice', exp: 1 }));
    let answer;
    down.held = new Promise((r) => (answer = r));
    down.on = null;
    b.setOnline(true);
    await until(async () => (await s.run('get tasks where title = "a1" count'))[0].count === 1, 'the write landed');
    assert.equal(b.status()[0].pending, 1, 'kept till its answer comes');
    answer();
    await until(() => b.status()[0].pending === 0, 'its answer came');
    // Elected in alice's election with the store it held, it stores on.
    await until(() => !b.status()[0].unkept, 'it stores');
    await b.from('tasks').insert({ title: 'b1', status: 'open' });
    await b.stored();
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

test("a write a tab that closed handed the leader of no one goes under that leader's first token", opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  // Its answer held as the test above holds it.
  const down = { on: 'refused' };
  const { fetch: offline } = flaky(down);
  const a = await open(s.url, { leader: 'auto', locks, fetch: offline });
  await a.ready();
  const b = await open(s.url, { leader: 'auto', locks, fetch: offline });
  try {
    await b.ready();
    b.from('tasks').insert({ title: 'b1', status: 'open' }).catch(() => {});
    await until(() => a.status()[0].pending === 1, 'the leader holds the write');
    b.close();
    a.setToken(fakeJwt({ sub: 'alice', exp: 1 }));
    let answer;
    down.held = new Promise((r) => (answer = r));
    down.on = null;
    a.setOnline(true);
    await until(async () => (await s.run('get tasks where title = "b1" count'))[0].count === 1, 'the write landed');
    assert.equal(a.status()[0].pending, 1, 'kept till its answer comes');
    answer();
    await until(() => a.status()[0].pending === 0, 'its answer came');
    assert.equal(a.status()[0].leader, true);
  } finally {
    a.close();
    b.close();
    s.close();
  }
});

// No one's tabs share an election only under one `persist` key: those of
// two keys are two replicas, which two accounts' tokens may bind.
test('tabs with no token elect apart under two persist keys', opts, async () => {
  installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const a = await open(s.url, { leader: 'auto', locks, persist: 'one' });
  const b = await open(s.url, { leader: 'auto', locks, persist: 'two' });
  try {
    await Promise.all([a.ready(), b.ready()]);
    assert.deepEqual([a.status()[0].leader, b.status()[0].leader], [true, true]);
    a.setToken(fakeJwt({ sub: 'alice', exp: 1 }));
    b.setToken(fakeJwt({ sub: 'bob', exp: 1 }));
    await until(() => a.status()[0].leader && b.status()[0].leader, 'each leads its own account');
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A tab that took the lead went on from the store as it had read it at its
// start: its first chunk took the place of the leader's next, and the
// leader's after it stayed -- read after this tab's, a row the leader wrote
// before came back over this tab's write of it. Sealed, each chunk covering
// the one before, that store no longer restored at all.
test("a tab taking the lead stores over a store the tab before it wrote since it read it", opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const chunks = () => [...idb.records.keys()].filter((k) => k.startsWith('handover#')).length;
  const title = async (d) => (await d.from('tasks').where('key', 'a').first())?.title;
  const a = await open(s.url, { leader: 'auto', locks, persist: 'handover', cryptoKey });
  await a.ready();
  await until(() => idb.records.has('handover'), 'the leader stored its replica');
  const b = await open(s.url, { leader: 'auto', locks, persist: 'handover', cryptoKey });
  try {
    await b.ready();
    // Two chunks of the leader's after the follower read the store.
    const read = chunks();
    for (const [t, n] of [['A1', 1], ['A2', 2]]) {
      await a.from('tasks').where('key', 'a').update({ title: t });
      await until(() => chunks() >= read + n, `the leader stored ${t}`);
    }
    await until(async () => (await title(b)) === 'A2', "the follower holds the leader's last write");
    a.close();
    await until(() => b.status()[0].leader, 'the follower leads');
    await b.from('tasks').where('key', 'a').update({ title: 'B' });
    await b.pushed();
    // What it stored restores as its own copy.
    const rows = (d) => d.rows('get tasks select key, title order key');
    await until(async () => {
      const d = await Fennec.open(wasm);
      try {
        return (await restore(d, 'handover', { cryptoKey })) && JSON.stringify(rows(d)) === JSON.stringify(rows(b.local));
      } finally {
        d.close();
      }
    }, "the store restores as the new leader's copy");
    assert.equal(await title(b), 'B');
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A tab that took the lead restored the store again for the queue the tab
// before had kept: refused -- a store another tab sealed with another key
// since this one found none -- it reported the error and led on, and its
// first persist stored over the store and the queue in it.
test('a tab taking the lead from a store it cannot restore stores nothing there', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  let open_;
  const gate = new Promise((r) => {
    open_ = r;
  });
  const held = (u, init) => gate.then(() => fetch(u, init));
  const a = await open(s.url, { leader: 'auto', locks, persist: 'mixed', cryptoKey: await aes(), fetch: held });
  const errors = [];
  // It starts while nothing is stored: the leader's fetches wait.
  const b = await open(s.url, { leader: 'auto', locks, persist: 'mixed', cryptoKey: await aes(), onError: (e) => errors.push(e) });
  try {
    assert.equal(idb.records.size, 0);
    open_();
    await a.ready();
    await until(() => idb.records.has('mixed'), 'the leader stored its replica');
    a.close();
    // It leads once the closed one let go of the store, what that one had
    // to store stored.
    await until(() => b.status()[0].leader, 'the follower leads');
    const stored = asStored(idb);
    assert.match(errors.map((e) => e.message).join('\n'), /mixed is kept as it is, and this tab stores nothing there: mixed: record 0 does not open/);
    const unkept = /^mixed is kept as it is, and this tab stores nothing there: mixed: record 0 does not open/;
    assert.match(b.status()[0].unkept, unkept, 'the status says so');
    await b.from('tasks').where('key', 'b').update({ title: 'TWO' });
    await b.pushed();
    // Every persist of its database started by now has settled: a restore
    // waits its turn behind them, and finds nothing under this name.
    assert.equal(await restore(b.local, 'nothing here'), false);
    assert.deepEqual(asStored(idb), stored, 'the store as the leader left it');
    // A store that does not open is not read again at a persist.
    assert.match(b.status()[0].unkept, unkept);
    assert.equal(errors.filter((e) => unkept.test(e.message)).length, 1);
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

/**
 * Holds the next `crypto.subtle.encrypt` -- a persist sealing its record --
 * until `release()`. `hit` fails past 5 s: a persist that never started
 * hung its test's job until CI's limit, naming nothing.
 */
function holdSeal() {
  const subtle = crypto.subtle;
  let release;
  let reached;
  const gate = new Promise((r) => {
    release = r;
  });
  const hit = new Promise((r, fail) => {
    const t = setTimeout(() => fail(new assert.AssertionError({ message: 'never happened: a persist sealed its record' })), 5000);
    t.unref();
    reached = () => {
      clearTimeout(t);
      r();
    };
  });
  subtle.encrypt = async (...args) => {
    delete subtle.encrypt;
    reached();
    await gate;
    return SubtleCrypto.prototype.encrypt.apply(subtle, args);
  };
  return { hit, release, undo: () => delete subtle.encrypt };
}

/** Rows enough that the writes after them are chunks, never folded into a new image. */
const filler = Array.from({ length: 200 }, (_, i) => ({ key: `f${i}`, title: 'x'.repeat(200), status: 'open', priority: 9 }));

/**
 * Whether `key`'s store restores as `d`'s copy of `get`; a store that does
 * not restore throws. A store still holding a copy without `get`'s
 * collection -- another shape's, while `d`'s seal is on its way -- is not
 * `d`'s yet: false, never a failure (with each seal 30 ms slower, the
 * second's copy in the locks-path test was asked for while the first's
 * stood).
 */
async function restoresAs(key, cryptoKey, d, get = 'get tasks select key, title order key') {
  const r = await Fennec.open(wasm);
  try {
    if (!(await restore(r, key, { cryptoKey }))) return false;
    let rows;
    try {
      rows = r.rows(get);
    } catch (e) {
      if (/^not found: collection/.test(e.message)) return false;
      throw e;
    }
    return JSON.stringify(rows) === JSON.stringify(d.local.rows(get));
  } finally {
    r.close();
  }
}

/**
 * Closes `replica`, holding the timer its close bounds the wait for its
 * persist by (`LET_GO_MS`): the bound passes when the test says, by
 * `pass()`, never by the clock -- a run on a slow machine waited out a real
 * one before its persist was let through, or a test waited 5 s for it.
 */
function closeHeld(replica) {
  const bounds = [];
  const real = globalThis.setTimeout;
  globalThis.setTimeout = (fn, ms, ...args) => {
    if (ms !== 5000) return real(fn, ms, ...args);
    bounds.push(fn);
    return { unref() {} };
  };
  try {
    replica.close();
  } finally {
    globalThis.setTimeout = real;
  }
  assert.equal(bounds.length, 1, "the close bounds its wait for the persist out, by LET_GO_MS's 5 s");
  return { pass: () => bounds[0]() };
}

// A leader closed while its own persist was out let go of the lock at once:
// the next tab read the store and went on in chunks from it, then the
// closed tab's chunk landed in the place of the next tab's first, and its
// later ones, sealed after a record gone, never restored (the review's
// probe). The store's lock is let go of once the persist settled.
test('a leader closed while it stores lets go of the store once its write landed, and the next sends it', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const a = await open(s.url, { leader: 'auto', locks, persist: 'closing', cryptoKey });
  await a.ready();
  await until(() => idb.records.has('closing'), 'the leader stored its replica');
  const b = await open(s.url, { leader: 'auto', locks, persist: 'closing', cryptoKey });
  const seal = holdSeal();
  try {
    await b.ready();
    a.setOnline(false);
    a.from('tasks').where('key', 'a').update({ title: 'A' }).catch(() => {});
    await seal.hit;
    // The bound never passes: the write lets go of the store.
    closeHeld(a);
    await until(() => b.status()[0].unkept || b.status()[0].leader, 'the follower is elected');
    assert.equal(b.status()[0].leader, false, 'no tab leads while the store is being written');
    assert.match(b.status()[0].unkept, /^closing is stored by another replica/);
    seal.release();
    await until(() => b.status()[0].leader, 'the follower leads once the write landed');
    assert.equal(b.status()[0].unkept, null);
    await b.from('tasks').where('key', 'b').update({ title: 'B' });
    await b.pushed();
    // The closed tab's write, kept in the store, went from the new leader.
    const titles = await s.run('get tasks where key in ["a", "b"] select title order key');
    assert.deepEqual(titles.map((r) => r.title), ['A', 'B']);
    await until(() => restoresAs('closing', cryptoKey, b), "the store restores as the new leader's copy");
  } finally {
    seal.undo();
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A write made while the closing leader's persist was out was never
// stored: the persist went on only while the replica was open, and the
// close ended its sends, so the next tab took over a store without it (the
// review's probe: the server got A1, not A2). Closed, a replica stores what
// was written before its close, then lets go of the store.
test('a leader closed while it stores stores the writes made meanwhile before it lets go, and the next sends them', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const a = await open(s.url, { leader: 'auto', locks, persist: 'pair', cryptoKey });
  await a.ready();
  await until(() => idb.records.has('pair'), 'the leader stored its replica');
  const b = await open(s.url, { leader: 'auto', locks, persist: 'pair', cryptoKey });
  const seal = holdSeal();
  try {
    await b.ready();
    a.setOnline(false);
    a.from('tasks').where('key', 'a').update({ title: 'A1' }).catch(() => {});
    await seal.hit;
    // Written while A1's persist is out.
    a.from('tasks').where('key', 'b').update({ title: 'A2' }).catch(() => {});
    closeHeld(a);
    seal.release();
    await until(() => b.status()[0].leader, 'the follower leads once both landed');
    await b.pushed();
    const titles = await s.run('get tasks where key in ["a", "b"] select title order key');
    assert.deepEqual(titles.map((r) => r.title), ['A1', 'A2']);
    await until(() => restoresAs('pair', cryptoKey, b), "the store restores as the new leader's copy");
  } finally {
    seal.undo();
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// Past the bound the lock is let go of all the same, and the persist still
// out stores nothing once the next tab claimed the store: the store as that
// tab keeps it, never one of its chunks replaced.
test('a leader whose persist outlasts its close stores nothing once it let go of the store', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { leader: 'auto', locks, persist: 'late', cryptoKey, onError: (e) => errors.push(e) });
  await a.ready();
  await until(() => idb.records.has('late'), 'the leader stored its replica');
  const b = await open(s.url, { leader: 'auto', locks, persist: 'late', cryptoKey });
  const seal = holdSeal();
  try {
    await b.ready();
    a.setOnline(false);
    a.from('tasks').where('key', 'a').update({ title: 'A' }).catch(() => {});
    await seal.hit;
    const bound = closeHeld(a);
    await until(() => b.status()[0].unkept, 'the follower is elected, and waits for the store');
    assert.equal(b.status()[0].leader, false);
    // The 5 s the closed tab waits for its persist pass, the persist still out.
    bound.pass();
    await until(() => b.status()[0].leader, 'the follower leads');
    await b.from('tasks').where('key', 'b').update({ title: 'B1' });
    await b.pushed();
    await until(() => restoresAs('late', cryptoKey, b), "the store restores as the new leader's copy");
    seal.release();
    // Its write found the next one's claim, and stored nothing: the store
    // restores as the new leader keeps it, every record of it in its place.
    await until(() => errors.length, 'the closed one told what it did not store');
    assert.match(errors.map((e) => e.message).join('\n'), /late: what was written since the last persist is not stored: another replica claimed the store since/);
    await until(() => restoresAs('late', cryptoKey, b), "the store restores as the new leader's copy still");
    await b.from('tasks').where('key', 'c').update({ title: 'B2' });
    await b.pushed();
    await until(() => restoresAs('late', cryptoKey, b), 'the store restores after the next chunk');
  } finally {
    seal.undo();
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// The persist loop looked for a write waiting the last time a few
// microtasks before it said it was over (`#persisting`, cleared in a
// `finally`): a write between found a persist out and left itself to it,
// and none came -- closed then, the replica let go of the store without it,
// telling nothing (the third review's probe: lost two and three microtasks
// after the transaction completed; three and four here, counted from the
// fake's `completed`). Every microtask up to 40 after W1's transaction
// completes, W2 is stored before the close lets go, or told.
test('a write made as the persist before it ends is stored before the close lets go of the store', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const holds = (v, text) => ArrayBuffer.isView(v) && Buffer.from(v.buffer, v.byteOffset, v.byteLength).includes(text);
  const lost = [];
  try {
    for (let k = 0; k <= 40; k++) {
      const key = `gap${k}`;
      const errors = [];
      const a = await open(s.url, { locks, persist: key, onError: (e) => errors.push(e) });
      try {
        await a.ready();
        await until(() => idb.records.has(key), 'the replica stored its image');
        a.setOnline(false);
        const closed = new Promise((res) => {
          idb.completed = (puts) => {
            if (!puts.some((v) => holds(v, `w1-${k}`))) return;
            idb.completed = null;
            (async () => {
              for (let i = 0; i < k; i++) await null;
              a.from('tasks').where('key', 'b').update({ title: `w2-${k}` }).catch(() => {});
              a.close();
              res();
            })();
          };
        });
        a.from('tasks').where('key', 'a').update({ title: `w1-${k}` }).catch(() => {});
        await closed;
        await until(() => locks.request(`fennecdb/persist:${key}`, { ifAvailable: true }, (l) => l !== null), 'the closed replica let go of the store');
        const r = await Fennec.open(wasm);
        try {
          assert.ok(await restore(r, key));
          const title = r.rows('get tasks where key = "b" select title')[0]?.title;
          if (title !== `w2-${k}` && errors.length === 0) lost.push(k);
        } finally {
          r.close();
        }
      } finally {
        idb.completed = null;
        a.close();
      }
    }
    assert.deepEqual(lost, [], 'microtasks after W1 stored at which W2 was neither stored nor told');
  } finally {
    s.close();
    delete globalThis.indexedDB;
  }
});

// Two replicas under one persist key with other shapes, each its tabs'
// leader, both stored there, each chunk after its own: the store spliced,
// then never restored. One holds the key's lock; the other stores nothing
// there, says so, and takes the store over once the first lets go. Its
// followers said nothing while it waited to lead: they say it too.
test('replicas of other shapes under one persist key store it one at a time', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('create collection notes (key text @hash, title text)');
  await s.run('put notes [{key: "n", title: "note"}]');
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const a = await open(s.url, { leader: 'auto', locks, persist: 'shared', cryptoKey });
  await a.ready();
  await until(() => idb.records.has('shared'), 'the first stored its replica');
  const notes = { leader: 'auto', locks, persist: 'shared', cryptoKey, shapes: [{ collection: 'notes', key: 'key' }] };
  const b = await open(s.url, notes);
  let c = null;
  try {
    await until(() => b.status()[0].unkept || b.status()[0].leader, 'the second is elected');
    assert.equal(await restore(a.local, 'nothing here'), false);
    const kept = asStored(idb);
    b.from('notes').insert({ key: 'm', title: 'mine' }).catch(() => {});
    assert.equal(await restore(b.local, 'nothing here'), false);
    assert.deepEqual(asStored(idb), kept, "the first's store as it stood");
    assert.match(b.status()[0].unkept ?? 'it leads', /^shared is stored by another replica/);
    // A tab of the second's election, which waits to lead.
    c = await open(s.url, notes);
    await until(() => c.status()[0].unkept, "the second's follower says it stores nothing");
    assert.match(c.status()[0].unkept, /^the tab elected to lead stores nothing: shared is stored by another replica/);
    assert.equal(c.status()[0].leader, false);
    await a.from('tasks').where('key', 'a').update({ title: 'A' });
    await a.pushed();
    await until(() => restoresAs('shared', cryptoKey, a), "the store restores as the first's copy");
    a.close();
    await until(() => b.status()[0].leader, 'the second leads once the first let go');
    await b.ready();
    await b.pushed();
    assert.equal(b.status()[0].unkept, null);
    await until(() => c.status()[0].unkept === null, 'and its follower says it stores');
    await until(() => restoresAs('shared', cryptoKey, b, 'get notes select key, title order key'), "the store restores as the second's copy");
  } finally {
    a.close();
    b.close();
    c?.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// `leader: false` in two tabs: each sends its own writes, and each stored
// them under the key, over the other's.
test('with leader: false a second tab stores nothing under the key till the first lets go', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const a = await open(s.url, { locks, persist: 'solo', cryptoKey });
  await a.ready();
  await until(() => idb.records.has('solo'), 'the first stored its replica');
  const b = await open(s.url, { locks, persist: 'solo', cryptoKey });
  try {
    await b.ready();
    // The first is told nothing of the second's write: what it stores is its own.
    a.setOnline(false);
    await b.from('tasks').where('key', 'b').update({ title: 'B' });
    await b.pushed();
    assert.equal(await restore(b.local, 'nothing here'), false);
    await until(() => restoresAs('solo', cryptoKey, a), "the store restores as the first's copy");
    const r = await Fennec.open(wasm);
    await restore(r, 'solo', { cryptoKey });
    assert.equal(r.rows('get tasks where key = "b"')[0].title, 'two', "the second's write is not in it");
    r.close();
    assert.equal(a.status()[0].unkept, null);
    assert.match(b.status()[0].unkept ?? 'it stores', /^solo is stored by another replica/);
    a.close();
    await until(() => b.status()[0].unkept === null, 'the second takes the store once the first let go');
    await until(() => restoresAs('solo', cryptoKey, b), "the store restores as the second's copy");
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// Without a lock manager -- an http:// origin, Safari before 15.4, Firefox
// before 96 -- nothing kept two tabs from storing one key: each stored its
// chunks after its own, and a sealed store never restored again, an
// unsealed one losing writes (the review's probe). Each claims the store as
// it starts, and a write finds the last claim in its own transaction or
// stores nothing: the last tab started stores the key, the others say they
// do not.
test('with no lock manager two tabs on one key leave a store that restores, the last one started storing it', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  // Node's own `navigator.locks`, hidden as a browser without it has none.
  const nav = globalThis.navigator;
  if (nav) Object.defineProperty(nav, 'locks', { value: undefined, configurable: true });
  const started = [];
  try {
    for (const cryptoKey of [await aes(), null]) {
      const key = cryptoKey ? 'bare-sealed' : 'bare';
      const a = await open(s.url, { persist: key, cryptoKey, onError: () => {} });
      started.push(a);
      await a.ready();
      await until(() => idb.records.has(key), 'the first stored its replica');
      const b = await open(s.url, { persist: key, cryptoKey });
      started.push(b);
      await b.ready();
      await a.from('tasks').where('key', 'a').update({ title: `A ${key}` });
      await b.from('tasks').where('key', 'b').update({ title: `B ${key}` });
      // The first's write reaches the second through the server, which stores it.
      await until(async () => (await b.from('tasks').where('key', 'a').first())?.title === `A ${key}`, "the second holds the first's write");
      await until(() => restoresAs(key, cryptoKey, b), "the store restores as the second's copy");
      await until(() => a.status()[0].unkept, 'the first stores nothing once the second claimed the store');
      assert.match(a.status()[0].unkept, new RegExp(`^${key}: what was written since the last persist is not stored: another replica claimed the store since`));
      assert.equal(b.status()[0].unkept, null);
      a.close();
      b.close();
    }
  } finally {
    for (const r of started) r.close();
    if (nav) delete nav.locks;
    s.close();
    delete globalThis.indexedDB;
  }
});

/**
 * Hides the runtime's own `navigator.locks` -- Node 26 has one, CI's Node
 * 22 none -- as a browser without it has none; returns what shows it again.
 */
function withoutLocks() {
  const nav = globalThis.navigator;
  if (nav) Object.defineProperty(nav, 'locks', { value: undefined, configurable: true });
  return () => {
    if (nav) delete nav.locks;
  };
}

/** The claim `key`'s store holds (`claim`). */
const claimOf = (idb, key) => idb.arrays.get(JSON.stringify(['fennecdb/owner', key]));

/**
 * The next turn of the event loop. A replica started over a database opened
 * before (`local`) claims the store in microtasks where it waits for
 * nothing: by this turn, it has.
 */
const turn = () => new Promise((r) => setImmediate(r));

const TASKS = [{ collection: 'tasks', where: { status: 'open' }, key: 'key' }];

// With no lock manager a replica closed while its persist was out let go of
// nothing (`#letGo` had no lock to hold it by): the next replica of the
// page claimed the store as it started, under that persist, which then
// stored nothing -- the writes made offline before the close neither stored
// nor sent, the closed one's `onError` alone saying so (all 10 in 30 of 30
// reopens on Node 22). The next replica waits for it, as the lock would.
test('with no lock manager a replica started on a key a closed one is storing waits, and sends its writes', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const shown = withoutLocks();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { persist: 'reopen', cryptoKey, onError: (e) => errors.push(e) });
  const local = await Fennec.open(wasm);
  let seal = null;
  let b = null;
  try {
    await a.ready();
    await until(() => idb.records.has('reopen'), 'the first stored its replica');
    const claimed = claimOf(idb, 'reopen');
    a.setOnline(false);
    seal = holdSeal();
    a.from('tasks').where('key', 'a').update({ title: 'A1' }).catch(() => {});
    await seal.hit;
    // Written while A1's persist is out.
    a.from('tasks').where('key', 'b').update({ title: 'A2' }).catch(() => {});
    closeHeld(a);
    const opening = sync({ url: s.url, local, persist: 'reopen', cryptoKey, shapes: TASKS });
    await turn();
    assert.equal(claimOf(idb, 'reopen'), claimed, "nothing claims the store while the closed replica's persist is out");
    seal.release();
    b = await opening;
    const titles = async () => (await s.run('get tasks where key in ["a", "b"] select title order key')).map((r) => r.title).join();
    await until(async () => (await titles()) === 'A1,A2', 'the next replica sent both writes the closed one stored');
    assert.deepEqual(errors.filter((e) => /not stored/.test(e.message)), []);
    await until(() => restoresAs('reopen', cryptoKey, b), "the store restores as the next replica's copy");
  } finally {
    seal?.release();
    seal?.undo();
    a.close();
    b?.close();
    shown();
    s.close();
    delete globalThis.indexedDB;
  }
});

// Past the bound a replica closed with no lock manager lets go all the
// same, as with one: a hung IndexedDB call holds the next replica of the
// page back 5 s, never for good, and the persist still out stores nothing
// once that one claimed the store.
test('with no lock manager a replica whose persist outlasts its close holds the next one back till the bound', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const shown = withoutLocks();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { persist: 'outlast', cryptoKey, onError: (e) => errors.push(e) });
  const local = await Fennec.open(wasm);
  let seal = null;
  let b = null;
  try {
    await a.ready();
    await until(() => idb.records.has('outlast'), 'the first stored its replica');
    const claimed = claimOf(idb, 'outlast');
    a.setOnline(false);
    seal = holdSeal();
    a.from('tasks').where('key', 'a').update({ title: 'A' }).catch(() => {});
    await seal.hit;
    const bound = closeHeld(a);
    const opening = sync({ url: s.url, local, persist: 'outlast', cryptoKey, shapes: TASKS });
    await turn();
    assert.equal(claimOf(idb, 'outlast'), claimed, "nothing claims the store while the closed replica's persist is out");
    // The 5 s the closed one waits for its persist pass, the persist still out.
    bound.pass();
    b = await opening;
    await b.ready();
    await b.from('tasks').where('key', 'b').update({ title: 'B' });
    await b.pushed();
    await until(() => restoresAs('outlast', cryptoKey, b), "the store restores as the next replica's copy");
    seal.release();
    await until(() => errors.length, 'the closed one told what it did not store');
    assert.match(errors.map((e) => e.message).join('\n'), /outlast: what was written since the last persist is not stored: another replica claimed the store since/);
    await until(() => restoresAs('outlast', cryptoKey, b), "the store restores as the next replica's copy still");
  } finally {
    seal?.release();
    seal?.undo();
    a.close();
    b?.close();
    shown();
    s.close();
    delete globalThis.indexedDB;
  }
});

// With no lock manager two replicas of the page hold one key at once, the
// last started storing it. Closed together -- a sign-out -- the next
// replica waits for each: waiting for the last to close alone, it claimed
// the store under the persist of the one storing it.
test('with no lock manager a replica started on a key waits for every replica of the page that closed on it', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const shown = withoutLocks();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { persist: 'both', cryptoKey, onError: () => {} });
  const local = await Fennec.open(wasm);
  let seal = null;
  let b = null;
  let c = null;
  try {
    await a.ready();
    await until(() => idb.records.has('both'), 'the first stored its replica');
    b = await open(s.url, { persist: 'both', cryptoKey, onError: (e) => errors.push(e) });
    await b.ready();
    await until(() => restoresAs('both', cryptoKey, b), "the store restores as the second's copy");
    const claimed = claimOf(idb, 'both');
    b.setOnline(false);
    seal = holdSeal();
    b.from('tasks').where('key', 'b').update({ title: 'B' }).catch(() => {});
    await seal.hit;
    closeHeld(b);
    a.close();
    const opening = sync({ url: s.url, local, persist: 'both', cryptoKey, shapes: TASKS });
    await turn();
    assert.equal(claimOf(idb, 'both'), claimed, "nothing claims the store while the second's persist is out");
    seal.release();
    c = await opening;
    await until(async () => (await s.run('get tasks where key = "b" select title'))[0].title === 'B', "the next replica sent the second's write");
    assert.deepEqual(errors.filter((e) => /not stored/.test(e.message)), []);
    await until(() => restoresAs('both', cryptoKey, c), "the store restores as the next replica's copy");
  } finally {
    seal?.release();
    seal?.undo();
    a.close();
    b?.close();
    c?.close();
    shown();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A replica of the page closed on the key while the next one waited for
// another: read once, `letting` was the first close's, and the next replica
// claimed the store once that one let go, under the persist the second had
// out -- the one storing the key, started last -- which then stored
// nothing, its offline write lost (the review's probe; main lost it too).
// The next replica waits again while `letting` has moved on (`letGone`).
// X's offline write goes out while X still stores the key, its persist
// held before A starts: a persist of X's that landed after A's claim -- a
// seed's last events, late on CI's runner -- told X it stores nothing, its
// write then started no persist, and the wait for its seal hung the job
// (hit at once with every seal 30 ms slower).
test('with no lock manager a replica started on a key waits for one of the page closed on it as it waited', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const shown = withoutLocks();
  const cryptoKey = await aes();
  const xErrors = [];
  const errors = [];
  const x = await open(s.url, { persist: 'moved', cryptoKey, onError: (e) => xErrors.push(e) });
  const local = await Fennec.open(wasm);
  let first = null;
  let second = null;
  let a = null;
  let c = null;
  try {
    await x.ready();
    await until(() => idb.records.has('moved'), 'the first stored its replica');
    // X writes offline as it stores the key, its persist held; A starts
    // and claims the store under it.
    x.setOnline(false);
    first = holdSeal();
    x.from('tasks').where('key', 'a').update({ title: 'X' }).catch(() => {});
    await first.hit;
    a = await open(s.url, { persist: 'moved', cryptoKey, onError: (e) => errors.push(e) });
    await a.ready();
    await until(() => restoresAs('moved', cryptoKey, a), "the store restores as the last started's copy");
    const claimed = claimOf(idb, 'moved');
    // X closes with its persist out; C starts, and waits for it.
    closeHeld(x);
    const opening = sync({ url: s.url, local, persist: 'moved', cryptoKey, shapes: TASKS });
    await turn();
    // A, which stores the key, writes offline and closes as C waits.
    a.setOnline(false);
    second = holdSeal();
    a.from('tasks').where('key', 'b').update({ title: 'B' }).catch(() => {});
    await second.hit;
    closeHeld(a);
    // X's persist settles, storing nothing (A claimed the store after it),
    // and X lets go: C waits on, for A.
    first.release();
    await until(() => xErrors.length, "X's persist settled");
    assert.match(xErrors.map((e) => e.message).join('\n'), /another replica claimed the store since/);
    await turn();
    assert.equal(claimOf(idb, 'moved'), claimed, "nothing claims the store while A's persist is out");
    second.release();
    c = await opening;
    await until(async () => (await s.run('get tasks where key = "b" select title'))[0].title === 'B', "the next replica sent A's write");
    assert.deepEqual(errors.filter((e) => /not stored/.test(e.message)), []);
    await until(() => restoresAs('moved', cryptoKey, c), "the store restores as the next replica's copy");
  } finally {
    first?.release();
    first?.undo();
    second?.release();
    second?.undo();
    x.close();
    a?.close();
    c?.close();
    shown();
    s.close();
    delete globalThis.indexedDB;
  }
});

// `unpersist` with no lock manager deleted the store under the persist a
// closed replica had out: the store went all the same, and that replica's
// `onError` told of writes lost. It waits for the persist, as with one.
test('with no lock manager unpersist waits for a replica of the page closed with its persist out', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  await s.run('put tasks $1', [filler]);
  const shown = withoutLocks();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { persist: 'drop', cryptoKey, onError: (e) => errors.push(e) });
  let seal = null;
  try {
    await a.ready();
    await until(() => idb.records.has('drop'), 'the replica stored its image');
    a.setOnline(false);
    seal = holdSeal();
    a.from('tasks').where('key', 'a').update({ title: 'A' }).catch(() => {});
    await seal.hit;
    closeHeld(a);
    const deleting = unpersist('drop');
    await turn();
    assert.ok(idb.records.has('drop'), "the store is not deleted under the closed replica's persist");
    seal.release();
    await deleting;
    assert.deepEqual([...idb.records.keys()].filter((k) => k.startsWith('drop')), [], 'the key and its chunks gone');
    assert.equal(claimOf(idb, 'drop'), undefined, "and the replica's claim");
    assert.deepEqual(errors.filter((e) => /not stored/.test(e.message)), []);
  } finally {
    seal?.release();
    seal?.undo();
    a.close();
    shown();
    s.close();
    delete globalThis.indexedDB;
  }
});

// A tab whose read of the store failed as it took the lead -- IndexedDB's
// own failure, not a store that does not open -- stored nothing there for
// the rest of the session, and only `onError` said so.
test('a tab whose take-over read IndexedDB failed reads the store again at its next persist', opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  const locks = fakeLocks();
  const cryptoKey = await aes();
  const errors = [];
  const a = await open(s.url, { leader: 'auto', locks, persist: 'passing', cryptoKey });
  await a.ready();
  await until(() => idb.records.has('passing'), 'the leader stored its replica');
  const b = await open(s.url, { leader: 'auto', locks, persist: 'passing', cryptoKey, onError: (e) => errors.push(e) });
  try {
    await b.ready();
    idb.failRead = true;
    a.close();
    await until(() => b.status()[0].leader, 'the follower leads');
    const failed = /^passing is kept as it is, and this tab stores nothing there: the read failed/;
    assert.match(b.status()[0].unkept, failed);
    assert.match(errors.map((e) => e.message).join('\n'), failed);
    await b.from('tasks').where('key', 'b').update({ title: 'TWO' });
    await b.pushed();
    await until(() => b.status()[0].unkept === null, 'the store read again');
    await until(() => restoresAs('passing', cryptoKey, b), "the store restores as the new leader's copy");
  } finally {
    a.close();
    b.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// The refusal said "delete it", and the only way documented, deleting
// IndexedDB's database, dropped every account's store.
test("unpersist deletes one key's store, refused while a replica keeps it", opts, async () => {
  const idb = installIndexedDB();
  const s = await server();
  // An image a write's chunk is small beside: one is never folded into another image.
  await s.run('put tasks $1', [filler]);
  const [right, wrong] = [await aes(), await aes()];
  // The replica's own lock manager, which `unpersist` is handed: it asked
  // `navigator.locks` alone, and with none -- or another -- deleted a store
  // a replica kept.
  const locks = fakeLocks();
  const started = [];
  try {
    const first = await open(s.url, { persist: 'mine', cryptoKey: right, locks });
    started.push(first);
    await first.ready();
    await until(() => idb.records.has('mine'), 'the image stored');
    await first.from('tasks').where('key', 'a').update({ title: 'ONE' });
    await until(() => [...idb.records.keys()].some((k) => k.startsWith('mine#')), 'a chunk stored');
    await putState('mine:cursor', 7);
    await assert.rejects(unpersist('mine', { locks }), (e) => e instanceof FennecError && /^mine is kept by a replica that runs in this browser/.test(e.message));
    first.close();
    await assert.rejects(open(s.url, { persist: 'mine', cryptoKey: wrong, locks }), /or delete it with unpersist\("mine"\), those writes with it, to seed anew/);
    await unpersist('mine', { locks });
    assert.deepEqual([...idb.records.keys()], ['mine:cursor'], 'the key and its chunks gone, nothing else');
    assert.equal(idb.arrays.size, 0, "and the replica's claim on it");
    const second = await open(s.url, { persist: 'mine', cryptoKey: wrong, locks });
    started.push(second);
    await second.ready();
    await until(() => idb.records.has('mine'), 'seeded anew, and stored');
  } finally {
    for (const r of started) r.close();
    s.close();
    delete globalThis.indexedDB;
  }
});

// ------------------------------------------------------------------ tenants
//
// The same sync layer through a router: `fennec-shard` in front of a
// `fennec-server --dir` node. The client's base URL gains `/t/<tenant>` and
// nothing else changes -- which is the whole claim of tenant routing.

const shardSkip = skip || (!shardBin ? 'no fennec-shard binary (cargo build)' : false);

/** A node, a router in front of it, and tenant `name` seeded with tasks. */
async function sharded(names) {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-'));
  const node = await listening(
    bin,
    ['--dir', join(dir, 'n1'), '--http', '127.0.0.1:0', '--admin-token', 'adm'],
    'fennec-http',
  );
  const router = await listening(
    shardBin,
    ['--listen', '127.0.0.1:0', '--directory', join(dir, 'shard.fennec')],
    'fennec-shard',
  );
  const call = async (method, path, body) => {
    const res = await fetch(`${router.url}${path}`, {
      method,
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) throw new Error(`${method} ${path}: ${res.status} ${text}`);
    return text ? JSON.parse(text) : null;
  };
  await call('PUT', '/_shard/nodes/n1', { addr: new URL(node.url).host, token: 'adm' });
  for (const name of names) {
    await call('PUT', `/_shard/tenants/${name}`);
    await call('POST', `/t/${name}/query`, {
      query: 'create collection tasks (key text @hash, title text, status text @hash, priority int)',
    });
    await call('POST', `/t/${name}/query`, {
      query: `put tasks {key: "a", title: "${name}", status: "open", priority: 1}`,
    });
  }
  return {
    url: (name) => `${router.url}/t/${name}`,
    run: (name, query) => call('POST', `/t/${name}/query`, { query }),
    close: async () => {
      router.close();
      node.close();
      await rm(dir, { recursive: true, force: true });
    },
  };
}

test('a tenant syncs through the router with only the base URL changed', { ...opts, skip: shardSkip }, async () => {
  const c = await sharded(['acme', 'beta']);
  const acme = await open(c.url('acme'));
  const beta = await open(c.url('beta'));
  try {
    await acme.ready();
    await beta.ready();
    assert.deepEqual((await acme.from('tasks').rows()).map((r) => r.title), ['acme']);
    assert.deepEqual((await beta.from('tasks').rows()).map((r) => r.title), ['beta']);

    // A write on one tenant streams to its subscriber and to no other.
    await c.run('acme', 'put tasks {key: "b", title: "acme 2", status: "open", priority: 2}');
    await until(async () => (await acme.from('tasks').count()) === 2, 'acme got its write');
    assert.equal(await beta.from('tasks').count(), 1);

    // An optimistic write goes through the router and reconciles.
    await acme.from('tasks').insert({ key: 'c', title: 'local', status: 'open', priority: 3 });
    await until(
      async () => (await c.run('acme', 'get tasks where key = "c" count'))[0]?.count === 1,
      'the insert reached the node',
    );
  } finally {
    acme.close();
    beta.close();
    await c.close();
  }
});

test("a tenant's rows quota refuses a write, and the delete behind it makes the room", opts, async () => {
  // A node holding each tenant to 2 rows: the scenario file's 507 told by
  // the real server, its body naming the quota, and a keyed delete --
  // which writes its key into `_idempotency` -- landing past the quota.
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-'));
  const node = await listening(
    bin,
    ['--dir', join(dir, 'n1'), '--http', '127.0.0.1:0', '--admin-token', 'adm', '--tenant-max-rows', '2'],
    'fennec-http',
  );
  const call = async (path, body, method = 'POST') => {
    const res = await fetch(`${node.url}${path}`, {
      method,
      headers: { authorization: 'Bearer adm' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) throw new Error(`${path}: ${res.status} ${text}`);
    return text ? JSON.parse(text) : null;
  };
  await call('/_admin/tenants/acme', undefined, 'PUT');
  await call('/t/acme/query', { query: 'create collection tasks (key text @unique, title text, status text @hash, priority int)' });
  await call('/t/acme/query', { query: 'put tasks [{key: "a", title: "one", status: "open"}, {key: "b", title: "two", status: "open"}]' });
  const refused = [];
  const db = await open(`${node.url}/t/acme`, { onRefused: (e) => refused.push(e) });
  const titles = async () => (await db.from('tasks').select('title').order('title').rows()).map((r) => r.title);
  try {
    await db.ready();
    // Offline, so the row is read before the server can refuse it.
    db.setOnline(false);
    const insert = db.from('tasks').insert({ title: 'three', status: 'open' });
    const del = db.from('tasks').where('key', 'b').delete();
    assert.deepEqual(await titles(), ['one', 'three']);
    db.setOnline(true);
    await assert.rejects(insert, (e) => e.status === 507 && e.quota === 'rows');
    assert.equal(await del, 1, 'the delete behind the refused write went, and landed');
    assert.deepEqual(refused.map((e) => [e.status, e.quota]), [[507, 'rows']]);
    assert.equal(db.status()[0].quota, 'rows');
    assert.deepEqual(await titles(), ['one']);
    // The room the delete made takes the insert now.
    await db.from('tasks').insert({ title: 'three', status: 'open' });
    await until(async () => (await call('/t/acme/query', { query: 'get tasks where title = "three" count' }))[0].count === 1, 'the insert landed');
    await until(async () => (await titles()).join() === 'one,three', "the server's copy in place of the temporary row");
  } finally {
    db.close();
    node.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// ------------------------------------------------------------ schema in code

const tasksTable = fennecTable(
  'tasks',
  { key: text(), title: text(), status: text(), priority: integer() },
  (t) => [index('tasks_key').using('hash', t.key), index('tasks_status').using('hash', t.status)],
);

test('a replica checks the code\'s schema against the server\'s and applies none of it', opts, async () => {
  const s = await server();
  try {
    // The code declares what the server holds: the replica opens, typed by it.
    // The shape names the table, as the code declares it.
    const db = await open(s.url, { schema: { tasks: tasksTable }, shapes: [{ collection: tasksTable, where: { status: 'open' }, key: 'key' }] });
    await db.ready();
    assert.deepEqual((await db.from(tasksTable).order('priority').rows()).map((r) => r.title), ['one', 'two']);
    db.close();

    // A field the server lacks is the server's to add: refused, and the
    // server's schema is as it was.
    const ahead = fennecTable('tasks', { key: text(), title: text(), status: text(), priority: integer(), due: integer() }, (t) => [
      index().using('hash', t.key),
      index().using('hash', t.status),
    ]);
    await assert.rejects(open(s.url, { schema: { tasks: ahead } }), (e) => {
      assert.ok(e instanceof FennecError);
      assert.deepEqual(e.refusals.map((r) => [r.kind, r.field]), [['field_missing', 'due']]);
      assert.match(e.message, /the server's is the one that counts/);
      return true;
    });
    const fields = (await s.run('collections'))[0].fields.map((f) => f.name);
    assert.deepEqual(fields, ['key', 'title', 'status', 'priority']);

    // What the server holds beyond the code is its own: a replica of fewer
    // fields opens.
    const fewer = fennecTable('tasks', { key: text(), title: text() }, (t) => [index().using('hash', t.key)]);
    const narrow = await open(s.url, { schema: { tasks: fewer } });
    narrow.close();
  } finally {
    s.close();
  }
});

test('connect compares, and migrates only when asked', opts, async () => {
  const s = await server();
  try {
    const http = await connect(s.url, { schema: { tasks: tasksTable } });
    assert.equal((await http.from(tasksTable).where('status', 'open').rows()).length, 2);

    const renamed = fennecTable('tasks', { key: text(), name: text(), status: text(), priority: integer() }, (t) => [
      index().using('hash', t.key),
      index().using('hash', t.status),
    ]);
    const migrations = [rename('tasks', 'title', 'name')];
    // Not asked: the server's `title` is not the code's `name`, and nothing runs.
    await assert.rejects(connect(s.url, { schema: { tasks: renamed }, migrations }), /`tasks.name` is in the code and not in the database/);
    // Asked: the migration runs on the server, once, recorded there.
    const migrated = await connect(s.url, { schema: { tasks: renamed }, migrations, migrate: true });
    assert.deepEqual((await migrated.from(renamed).select('name').order('name').rows()).map((r) => r.name), ['one', 'three', 'two']);
    assert.deepEqual(await s.run('get _migrations select n, text'), [{ n: 1, text: 'alter collection tasks rename field title to name' }]);
    await connect(s.url, { schema: { tasks: renamed }, migrations, migrate: true });
    assert.equal((await s.run('get _migrations count'))[0].count, 1);
    // Rows the code's schema cannot hold: the server's words, no plan's.
    await s.run('create collection users (email text)');
    await s.run('put users [{email: "a@b.c"}, {email: "a@b.c"}]');
    await assert.rejects(connect(s.url, { schema: { tasks: renamed, users: fennecTable('users', { email: text().unique() }) }, migrations, migrate: true }), {
      status: 409,
      message: /^`users.email` cannot be unique: /,
    });
  } finally {
    s.close();
  }
});

// A number from 2^53 on goes over HTTP as every digit of it: written by
// `JSON.stringify`, 2^60 was `1152921504606847000`, which the server reads
// as that int and found none of 2^60's rows.
test('a number from 2^53 on goes to the server as every digit, and finds its rows', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  try {
    const db = client.connect(s.url);
    await db.run('create collection f (x float, xh float @hash, xs float @sorted, m json)');
    await db.run('create index on f (m.h) @hash');
    await db.run('create index on f (m.s) @sorted');
    await s.run('put f {x: 1152921504606846976.0, xh: 1152921504606846976.0, xs: 1152921504606846976.0, m: {h: 1152921504606846976.0, s: 1152921504606846976.0}}');
    await db.run('put f {x: $1, xh: $1, xs: $1, m: $2}', [2 ** 60, { h: 2 ** 60, s: 2 ** 60 }]);
    await db.from('f').insert({ x: -(2 ** 60), xh: -(2 ** 60), xs: -(2 ** 60), m: { h: -(2 ** 60), s: -(2 ** 60) } });
    const count = async (text, params) => (await db.run(text, params)).rows[0].count;
    for (const field of ['x', 'xh', 'xs', 'm.h', 'm.s']) {
      assert.equal(await count(`get f where ${field} = $1 count`, [2 ** 60]), 2, field);
      assert.equal(await count(`get f where ${field} = $1 count`, [-(2 ** 60)]), 1, field);
      assert.equal((await db.from('f').where(field, 2 ** 60).count()), 2, field);
      const [batched] = (await db.batch([[`get f where ${field} = $1 count`, [2 ** 60]]])).results;
      assert.equal(batched.rows[0].count, 2, field);
      // A row read back finds itself.
      for (const row of (await db.run(`get f select ${field} as v`)).rows) {
        assert.ok((await count(`get f where ${field} = $1 count`, [row.v])) >= 1, `${field} ${row.v}`);
      }
    }
  } finally {
    s.close();
  }
});

// A replica's writes go out as every digit too: those it ran told so by the
// module's count of what it read (`fennec_wide`) -- a number, one in a json
// value, one in a list a json field reads as written, an update's and an
// upsert's -- and one it waits for the server on walked. Written by
// `JSON.stringify`, the server held 1152921504606847000.
test('a number from 2^53 on goes from a replica to the server as every digit, ran here or not', opts, async () => {
  const s = await server();
  await s.run('create collection w (key text @unique, n int, m json)');
  await s.run('create collection u (n int, m json)');
  const db = await sync({
    url: s.url,
    local: await Fennec.open(wasm),
    leader: false,
    shapes: [{ collection: 'w', key: 'key' }, { collection: 'u' }],
  });
  // The server's own text: JSON.parse would read either form as 2^60.
  const text = async (query) => {
    const res = await fetch(`${s.url}/query`, { method: 'POST', body: JSON.stringify({ query }) });
    return res.text();
  };
  try {
    await db.ready();
    await db.from('w').insert({ key: 'a', n: 2 ** 60 });
    await db.from('w').insert({ key: 'b', m: { h: -(2 ** 60) } });
    await db.from('w').insert({ key: 'c', m: [2 ** 60 + 256, 1] });
    await db.from('w').insert({ key: 'd', n: 1 });
    await db.from('w').where('key', 'd').update({ n: -(2 ** 60) });
    await db.from('w').upsert({ key: 'e', n: 1 }, { n: 1 });
    await db.from('w').upsert({ key: 'e', n: 1 }, { n: 2 ** 60 + 256 });
    await db.from('u').insert({ n: 2 ** 60, m: { h: 2 ** 60 } });
    await db.pushed();
    const w = await text('get w select key, n, m order key');
    assert.doesNotMatch(w, /1152921504606847000|1152921504606847200/, w);
    for (const [key, n, m] of [
      ['a', '1152921504606846976', 'null'],
      ['b', 'null', '{"h":-1152921504606846976}'],
      ['c', 'null', '[1152921504606847232,1]'],
      ['d', '-1152921504606846976', 'null'],
      ['e', '1152921504606847232', 'null'],
    ]) {
      assert.match(w, new RegExp(`"key":"${key}","n":${n},"m":${m.replace(/[[\]{}]/g, '\\$&')}`), key);
    }
    assert.match(await text('get u select n, m'), /"n":1152921504606846976,"m":\{"h":1152921504606846976\}/);
  } finally {
    db.close();
    s.close();
  }
});

// A replica's too, whichever way its line goes out, and a row it made under
// a BigInt is the one the server answers: by the BigInt itself its write
// back was no JSON, thrown once the row stood in the replica, and its key
// matched no row the server sent.
test('a BigInt goes from a replica to the server as its digits, a row made by one found again', opts, async (t) => {
  const s = await server();
  await s.run('create collection w (ref int @unique, n int, m json)');
  await s.run('create collection u (n int, m json)');
  await s.run('create collection x (sid text @unique, n int, m json)');
  const db = await sync({
    url: s.url,
    local: await Fennec.open(wasm),
    leader: false,
    shapes: [{ collection: 'w', key: 'ref' }, { collection: 'u' }, { collection: 'x', key: 'sid' }],
  });
  const odd = 2n ** 53n + 1n;
  const text = async (query) => (await fetch(`${s.url}/query`, { method: 'POST', body: JSON.stringify({ query }) })).text();
  const refs = async () => (await db.from('w').select('ref').order('ref').rows()).map((r) => r.ref);
  try {
    await db.ready();
    await db.from('w').insert({ ref: 7n, n: odd, m: { a: [odd, 5n] } });
    await db.from('w').insert({ ref: 2n ** 60n, n: 5n });
    await db.from('w').where('ref', 7n).update({ n: inc(odd) });
    await db.from('w').upsert({ ref: 8n, n: 1n }, { n: 1n });
    await db.from('w').upsert({ ref: 8n, n: 1n }, { n: odd });
    // One the replica waits for the server on, its line walked.
    await db.from('u').insert({ n: odd, m: [odd] });
    // By an id of the caller's own, and taken back where the server refuses it.
    await db.from('u').insert({ id: 40n, n: 1 });
    await db.pushed();
    const w = await text('get w select ref, n, m order ref');
    assert.equal(w, '[{"ref":7,"n":18014398509481986,"m":{"a":[9007199254740993,5]}},{"ref":8,"n":9007199254740993,"m":null},{"ref":1152921504606846976,"n":5,"m":null}]');
    assert.equal(await text('get u select n, m where id != 40'), '[{"n":9007199254740993,"m":[9007199254740993]}]');
    // Each the server's row by now, none left beside it under an id of the replica's own.
    await until(async () => (await db.from('w').where('id', '>=', 2 ** 52).count()) === 0, 'the server\'s rows in the place of the replica\'s');
    assert.deepEqual(await refs(), [7, 8, 2 ** 60]);
    await s.run('put w {ref: 9, n: 1}');
    await s.run('put u {id: 41, n: 2}');
    await until(async () => (await refs()).length === 4 && (await db.from('u').count()) === 3, 'the rows another client wrote');
    await assert.rejects(db.from('u').insertNew({ id: 41n, n: 3 }), FennecError);
    assert.deepEqual(await db.from('u').select('id', 'n').where('id', 'in', [40n, 41n]).order('id').rows(), [{ id: 40, n: 1 }, { id: 41, n: 2 }]);
    // One no JavaScript number holds names no row a replica finds: refused
    // before anything is applied or sent.
    await assert.rejects(db.from('w').insert({ ref: odd }), { message: `ref is ${odd}, which no JavaScript number holds, and a replica finds its rows by numbers` });
    await assert.rejects(db.from('w').upsert({ ref: odd }, { n: 1 }), /^Error: ref is 9007199254740993, which no JavaScript number holds/);
    await assert.rejects(db.from('u').insert({ id: odd, n: 1 }), /^Error: id is 9007199254740993, which no JavaScript number holds/);
    assert.equal((await db.from('u').count()) + (await refs()).length, 7);
    assert.equal(db.status()[0].pending, 0);
    // An app that gave the type a way to write itself has a key and a value
    // of one go so, here and to the server.
    t.after(() => delete BigInt.prototype.toJSON);
    BigInt.prototype.toJSON = function () {
      return this.toString();
    };
    await db.from('x').insert({ sid: odd, n: 1, m: { of: odd } });
    await db.from('x').upsert({ sid: odd, n: 1 }, { n: 2 });
    await db.from('x').where('sid', odd).update({ n: inc(1) });
    await db.pushed();
    assert.equal(await text('get x select sid, n, m'), '[{"sid":"9007199254740993","n":3,"m":{"of":"9007199254740993"}}]');
    assert.equal(await db.from('x').where('sid', odd).count(), 1);
  } finally {
    db.close();
    s.close();
  }
});

// The replica writes a seed's and a change's rows as `put <c> $1`, the rows
// one parameter -- but a collection with a vector, which keeps the
// builder's text -- and each lands as the server holds it: a vector's f32s,
// a whole number past 2^53 every digit of its int, a json field's numbers,
// a time, a point, a sparse vector.
test('a seed and a change land in the replica as the server holds them, a vector and a number past 2^53 among them', opts, async () => {
  const s = await server();
  await s.run('create collection v (n int, e vector<3> @hnsw(cosine))');
  await s.run('create collection p (n int, m json, at timestamp, loc geo, u text @unique, sp sparse<4>, xs [float])');
  await s.run('put v [{n: 1152921504606847232, e: [0.1, -0.5, 3.4e38]}, {n: 2, e: [1e-40, 0, 1]}]');
  await s.run(`put p [
    {n: 1152921504606847232, m: {big: -1152921504606846976, xs: [19.99, 16777217]}, at: "2026-01-02T03:04:05.678Z",
     loc: [29.0123456789, 41.0987654321], u: "a", sp: "{1:0.5,4:-2}/4", xs: [0.1, 1e300]},
    {n: null, m: [1, 2.5], u: "b"}
  ]`);
  const db = await sync({
    url: s.url,
    local: await Fennec.open(wasm),
    leader: false,
    shapes: [{ collection: 'v' }, { collection: 'p' }],
  });
  const same = async (c) => assert.deepEqual(db.local.rows(`get ${c} order id`), await s.run(`get ${c} order id`), c);
  try {
    await db.ready();
    await same('v');
    await same('p');
    const ids = (c) => db.local.rows(`get ${c} where n = 1152921504606847232 select id`).length;
    assert.equal(ids('v'), 1, 'the vector collection holds every digit of the int');
    assert.equal(ids('p'), 1, 'the parameter holds every digit of the int');
    assert.equal(db.local.rows('get p where m.big = -1152921504606846976').length, 1);
    // Its f32s, written as the shortest digits reading back as each.
    assert.deepEqual(db.local.rows('get v where n = 2 select e')[0].e.map(Math.fround), [Math.fround(1e-40), 0, 1]);
    // A change: written over a held row and a new one, through the stream.
    await s.run('put v {id: 1, n: -1152921504606847232, e: [0.3, 0.2, 0.1]}');
    await s.run('put p [{id: 2, n: 1152921504606846976, u: "c", loc: [-180, -85.05112878]}, {u: "d", m: {d: 1e-7}}]');
    await until(() => db.local.rows('get v where id = 1')[0]?.n < 0, 'the change to v');
    await until(() => db.local.rows('get p').length === 3, 'the change to p');
    await same('v');
    await same('p');
    assert.equal(db.local.rows('get v where n = -1152921504606847232').length, 1);
    assert.equal(db.local.rows('get p where n = 1152921504606846976 select u')[0]?.u, 'c');
  } finally {
    db.close();
    s.close();
  }
});

// An int no JavaScript number holds was the nearest one in a replica, which
// a filter by the int its server holds passed over, and an end of an int64,
// read as a number past it, was refused by the replica's own field, its
// stream opened again at each backoff for good.
test("a replica holds every digit of its server's ints, whichever way a row reaches it", opts, async (t) => {
  const s = await server();
  await s.run('create collection w (key text @unique, n int @hash, l [int], m json, t text)');
  await s.run('create collection e (key text @unique, n int, v vector<2>)');
  const ints = [2n ** 53n + 1n, 1234567890123456789n, -1234567890123456789n, 2n ** 63n - 1n, -(2n ** 63n), 2n ** 60n];
  // A text of the row's own holds its like, where a list's or a member's int stands.
  const like = '[1234567890123456789,1234567890123456789],"n":1234567890123456789,"';
  const write = async (as) => {
    for (const [i, n] of ints.entries()) {
      await s.run(`put w {key: "${as}${i}", n: ${n}, l: [1, ${n}], m: {id: ${n}, of: [${n}, 0.5]}, t: $1}`, [like]);
      await s.run(`put e {key: "${as}${i}", n: ${n}, v: [0.1, ${i}]}`);
    }
  };
  const held = (db, as) => {
    for (const [i, n] of ints.entries()) {
      // `has` reads no literal of the lowest int64, whose digits alone are past one.
      const has = n === ints[4] ? [] : [`l has ${n}`, `m.of has ${n}`];
      for (const cond of [`n = ${n}`, `m.id = ${n}`, ...has]) {
        assert.equal(db.local.rows(`get w where key = "${as}${i}" and t = $1 and ${cond} count`, [like])[0].count, 1, `${as}${i}: ${cond}`);
      }
      assert.equal(db.local.rows(`get e where key = "${as}${i}" and n = ${n} count`)[0].count, 1, `${as}${i} beside a vector`);
    }
  };
  const told = [];
  let refuse = false;
  const locks = fakeLocks();
  const tab = async () =>
    sync({
      url: s.url,
      local: await Fennec.open(wasm),
      locks,
      shapes: ['w', 'e'].map((collection) => ({ collection, key: 'key' })),
      onError: (e) => told.push(e.message),
      fetch: async (u, init) => (refuse && init?.method === 'POST' ? new Response('{"error":"nope"}', { status: 403 }) : fetch(u, init)),
    });
  const count = (db, c) => db.local.rows(`get ${c} count`)[0].count;
  const seeded = (db) => until(() => db.status().every((x) => x.seeded), 'the seeds landed');
  const both = [];
  try {
    await write('seed');
    const a = await tab();
    both.push(a);
    await seeded(a);
    held(a, 'seed');
    // The tab that follows is handed the rows the leader holds, and each change.
    const b = await tab();
    both.push(b);
    await seeded(b);
    held(b, 'seed');
    // The stream's ints go as digits, however the app has its own written.
    t.after(() => delete BigInt.prototype.toJSON);
    BigInt.prototype.toJSON = function () {
      return this.toString();
    };
    await write('change');
    for (const db of both) {
      await until(() => count(db, 'w') === 12 && count(db, 'e') === 12, 'the changes in both tabs');
      held(db, 'change');
    }
    // What a refused write puts back is what stood there.
    refuse = true;
    for (const c of ['w', 'e']) {
      await assert.rejects(a.from(c).where('key', 'seed0').update({ n: 5 }), /nope/);
      await assert.rejects(a.from(c).upsert({ key: 'seed1' }, { n: 5 }), /nope/);
      await assert.rejects(a.from(c).where('key', 'like', 'seed%').delete(), /nope/);
      const [row] = await a.from(c).where('key', 'seed3').rows();
      await assert.rejects(a.from(c).insert({ id: row.id, key: 'seed3', n: 5 }), /nope/);
      // One waiting behind the refused one is put back to it too.
      const two = [1, 2].map((n) => a.from(c).where('key', 'seed4').update({ n }));
      for (const p of two) await assert.rejects(p, /nope/);
    }
    refuse = false;
    held(a, 'seed');
    // Their rows are kept as the collection is made again, till its next seed.
    for (const c of ['w', 'e']) await s.run(`alter collection ${c} add field z int`);
    for (const db of both) {
      await until(() => ['w', 'e'].every((c) => db.local.schemas().find((x) => x.name === c).fields.some((f) => f.name === 'z')), 'the field in both tabs', 30_000);
      await until(() => count(db, 'w') === 12 && count(db, 'e') === 12, 'the rows in both tabs', 30_000);
      held(db, 'seed');
      held(db, 'change');
    }
    // An id is the number a replica reads its row back with, as it was.
    for (const c of ['w', 'e']) {
      await s.run(`put ${c} {id: 1234567890123456789, key: "wide", n: 1}`);
      await s.run(`put ${c} {id: 9223372036854775807, key: "last", n: 1}`);
      for (const db of both) await until(() => count(db, c) === 14, 'two rows of ids no number holds');
      const [{ id }] = await a.from(c).where('key', 'wide').rows();
      assert.deepEqual((await a.from(c).where('id', id).rows()).map((r) => r.key), ['wide']);
      await s.run(`del ${c} where key = "wide"`);
      for (const db of both) await until(() => count(db, c) === 13, 'the row gone');
    }
    assert.deepEqual(told, []);
  } finally {
    for (const db of both) db.close();
    s.close();
  }
});

// An id past 2^53 reads as the nearest number, which stands for its neighbours
// too. A write by it found another row on the server, or none, and the page's row
// stood changed, or was gone, till the answer. By the id's own digits the server's
// is reached; two that round alike are one row here, and the page is told.
test('no write goes by the number a wide id reads as, and rows whose ids round alike are told of', opts, async () => {
  const s = await server();
  await s.run('create collection w (key text @unique, n int)');
  await s.run('put w [{id: 5, key: "small", n: 1}, {id: 1152921504606846976, key: "first", n: 1}, {id: 1152921504606846977, key: "second", n: 1}, {id: 1234567890123456789, key: "wide", n: 1}]');
  const told = [];
  const db = await open(s.url, { shapes: [{ collection: 'w', key: 'key' }], onError: (e) => told.push(e.message) });
  const w = () => db.from('w');
  const row = (key) => w().where('key', key).first();
  const there = () => s.run('get w select key, n order key');
  try {
    await db.ready();
    assert.deepEqual((await w().order('key').rows()).map((r) => r.key), ['second', 'small', 'wide']);
    assert.deepEqual(told, ["1 of the rows of `w` are not in the replica: their ids, past 2^53, round to the number of another row's, and it finds its rows by numbers"]);
    const { id } = await row('second');
    const before = await there();
    for (const write of [
      () => w().where('id', id).delete(),
      () => w().where('id', 'in', [5, id]).update({ n: 2 }),
      () => w().insert({ id, key: 'second', n: 2 }),
      () => w().insert({ id, key: 'second', n: 2 }, { ifAbsent: true }),
      () => w().insertNew({ id, key: 'third' }),
      () => w().upsert({ id, key: 'second' }, { n: 2 }),
      () => db.batch((b) => b.from('w').where('id', id).delete()),
    ]) {
      await assert.rejects(async () => write(), { message: 'id is 1152921504606847000, past 2^53, where a number stands for the ids beside it too: write by the id as a BigInt, or by another field' });
    }
    assert.equal((await row('second')).n, 1);
    assert.equal(db.status()[0].pending, 0);
    assert.deepEqual(await there(), before);
    await w().where('id', 1234567890123456789n).update({ n: 3 });
    await until(async () => (await row('wide')).n === 3, "the write by the id's digits");
    await w().where('key', 'second').update({ n: 4 });
    // One a number holds is written by it as a BigInt, here at once and there.
    await w().insert({ id: 2n ** 61n, key: 'mine', n: 1 });
    assert.equal(await w().where('id', 2n ** 61n).update({ n: 5 }), 1);
    assert.equal(await w().upsert({ id: 2n ** 61n, key: 'mine' }, { n: inc(1) }), 1);
    assert.equal((await row('mine')).id, 2 ** 61);
    assert.deepEqual(await there(), [{ key: 'first', n: 1 }, { key: 'mine', n: 6 }, { key: 'second', n: 4 }, { key: 'small', n: 1 }, { key: 'wide', n: 3 }]);
    assert.equal(await w().where('id', 2n ** 61n).delete(), 1);
    assert.equal(told.length, 1);
  } finally {
    db.close();
    s.close();
  }
});

// `@fennecdb/web/client`: no module at all, the queries run on the server
// and a live query follows its subscriptions.
test("a live query over HTTP follows the server's writes, with no module", { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  const db = client.connect(s.url);
  const seen = [];
  const stop = db.live(db.from('tasks').where('status', 'open').order('priority', 'desc').limit(2), (rows) =>
    seen.push(rows.map((r) => r.title)),
  );
  try {
    await until(() => seen.length === 1, 'the first rows');
    assert.deepEqual(seen[0], ['two', 'one']);
    await s.run('put tasks {key: "d", title: "four", status: "open", priority: 9}');
    await until(() => seen.at(-1)?.[0] === 'four', 'the rows again after a write');
    assert.deepEqual(seen.at(-1), ['four', 'two']);
    // A write to a collection the query does not read runs nothing.
    await s.run('create collection other (n int)');
    await new Promise((r) => setTimeout(r, 150));
    const count = seen.length;
    await s.run('put other {n: 1}');
    await new Promise((r) => setTimeout(r, 150));
    assert.equal(seen.length, count);
    stop();
    await s.run('put tasks {key: "e", title: "five", status: "open", priority: 10}');
    await new Promise((r) => setTimeout(r, 150));
    assert.equal(seen.length, count, 'nothing after the stop');
  } finally {
    stop();
    s.close();
  }
});

// A polled live query holds no stream: its rows again only once what it
// reads was written, the rounds between answered 304.
test('a polled live query over HTTP runs again only after a write to what it reads', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  await s.run('create collection other (n int)');
  const statuses = [];
  const fetchSeen = (url, init) =>
    fetch(url, init).then((r) => {
      statuses.push(r.status);
      return r;
    });
  const db = client.connect(s.url, { fetch: fetchSeen });
  const seen = [];
  const stop = db.live(db.from('tasks').where('status', 'open').order('priority', 'desc').limit(2), (rows) => seen.push(rows.map((r) => r.title)), { poll: 100 });
  try {
    await until(() => seen.length === 1, 'the first rows');
    assert.deepEqual(seen[0], ['two', 'one']);
    await s.run('put other {n: 1}');
    await until(() => statuses.filter((x) => x === 304).length >= 3, 'rounds answered 304');
    assert.equal(seen.length, 1, 'a write elsewhere runs nothing');
    await s.run('put tasks {key: "d", title: "four", status: "open", priority: 9}');
    await until(() => seen.length === 2, 'the rows again after a write');
    assert.deepEqual(seen[1], ['four', 'two']);
    assert.throws(() => db.live('get tasks', () => {}, { poll: 10 }), /100 ms/);
  } finally {
    stop();
    s.close();
  }
});

// A shape holding an inner `get`, its subscription, a live query and a
// polled one of it: a write to the inner collection moves the rows as one
// to the board does. On main the stream ended in an error at its first
// change and was seeded again on each reopening, and the poll, untagged,
// ran at every round.
test('a shape holding an inner get follows writes to both collections over HTTP', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  await s.run('create collection notes (title text @hash)');
  await s.run('create collection board (msg text)');
  await s.run('put notes {title: "a1"}');
  await s.run('put board [{msg: "a1"}, {msg: "b1"}]');
  const statuses = [];
  const db = client.connect(s.url, { fetch: (url, init) => fetch(url, init).then((r) => (statuses.push(r.status), r)) });
  const events = [];
  const errors = [];
  const lived = [];
  const polled = [];
  const q = db.from('board').select('msg').where({ msg: { in: db.from('notes').select('title') } }).order('msg');
  const changed = (test) => events.some((e) => e.type === 'change' && test(e));
  const stops = [
    db.subscribe('board', { where: 'msg in (get notes select title)' }, (ev) => events.push(ev), { onError: (e) => errors.push(e) }),
    db.live(q, (rows) => lived.push(rows.map((r) => r.msg)), { onError: (e) => errors.push(e) }),
    db.live(q, (rows) => polled.push(rows.map((r) => r.msg)), { poll: 100, onError: (e) => errors.push(e) }),
  ];
  try {
    await until(() => events.length === 1 && lived.length === 1 && polled.length === 1, 'the seed and the first rows');
    assert.deepEqual(events[0].rows.map((r) => r.msg), ['a1']);
    assert.deepEqual(polled[0], ['a1']);
    await until(() => statuses.filter((x) => x === 304).length >= 2, 'polls answered 304 while nothing was written');
    await s.run('put board {msg: "a1"}');
    await until(() => changed((e) => e.puts.some((r) => r.id === 3)), 'a write to the board');
    await s.run('put notes {title: "b1"}');
    await until(() => changed((e) => e.puts.some((r) => r.id === 2 && r.msg === 'b1')), 'b1 let in by a note');
    await until(() => lived.at(-1)?.includes('b1') && polled.at(-1)?.includes('b1'), 'both queries again');
    await s.run('del notes where title = "b1"');
    await until(() => changed((e) => e.dels.includes(2)), 'b1 shut out with its note');
    await until(() => !lived.at(-1)?.includes('b1') && !polled.at(-1)?.includes('b1'), 'both queries again');
    assert.deepEqual(polled.at(-1), ['a1', 'a1']);
    assert.equal(events.filter((e) => e.type === 'seed').length, 1, 'seeded once');
    assert.deepEqual(errors, []);
  } finally {
    for (const stop of stops) stop();
    s.close();
  }
});

/** An HS256 token for `claims`, signed with `secret`. */
async function jwt(secret, claims) {
  const { createHmac } = await import('node:crypto');
  const b64 = (s) => Buffer.from(s).toString('base64url');
  const body = `${b64('{"alg":"HS256","typ":"JWT"}')}.${b64(JSON.stringify(claims))}`;
  return `${body}.${createHmac('sha256', secret).update(body).digest('base64url')}`;
}

// A live query under a scoped token: its stream's shape holds nothing, and
// ANDed with the token's filter it heard nothing, so the query ran once.
// It runs again at a write to a row the token may read, and not at another
// user's -- by stream and by poll alike.
test('a live query over HTTP follows the writes a scoped token may read, and no others', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-scoped-live-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await (await import('node:fs/promises')).writeFile(policy, 'notes read,write where owner = $jwt.sub\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection notes (owner text @hash, title text)');
    const exp = Math.floor(Date.now() / 1000) + 600;
    const alice = client.connect(s.url, { token: await jwt(secret, { sub: 'alice', exp }) });
    const bob = client.connect(s.url, { token: await jwt(secret, { sub: 'bob', exp }) });
    const streamed = [];
    const polled = [];
    const statuses = [];
    const counting = client.connect(s.url, {
      token: await jwt(secret, { sub: 'alice', exp }),
      fetch: (url, init) => fetch(url, init).then((r) => (statuses.push(r.status), r)),
    });
    const q = alice.from('notes').select('title').order('title');
    const stops = [
      alice.live(q, (rows) => streamed.push(rows.map((r) => r.title))),
      counting.live(counting.from('notes').select('title').order('title'), (rows) => polled.push(rows.map((r) => r.title)), { poll: 100 }),
    ];
    try {
      await until(() => streamed.length === 1 && polled.length === 1, 'the first rows');
      await bob.from('notes').insert({ title: 'bob 1' });
      await root.run('put notes {owner: "bob", title: "bob 2"}');
      await until(() => statuses.filter((x) => x === 304).length >= 3, 'polls answered 304 after bob wrote');
      assert.equal(streamed.length, 1, 'bob writing ran alice\'s stream');
      assert.equal(polled.length, 1, 'bob writing ran alice\'s poll');
      await alice.from('notes').insert({ title: 'alice 1' });
      await until(() => streamed.at(-1)?.[0] === 'alice 1' && polled.at(-1)?.[0] === 'alice 1', 'her own write');
      assert.deepEqual(streamed.at(-1), ['alice 1']);
    } finally {
      for (const stop of stops) stop();
    }
  } finally {
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A replica of a token whose read rule names the fields it shows, shaped by
// a select of those fields alone: the server keeps a digest of each row it
// sent such a stream, so a write changing only a withheld field reaches it
// as nothing -- sent, its arrival told the token when that field changed
// (Wickfen's F1) -- and a shown one as the row. Its stream is tapped: the
// replica's rows read the same either way.
test("a replica's select of shown fields hears nothing of a withheld write", { skip, concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-withheld-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'board read(hex, state) for keeper\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  let db;
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection board (hex int @unique, state text, heat int)');
    await root.run('put board [{hex: 1, state: "open", heat: 0}, {hex: 2, state: "open", heat: 0}]');
    const heard = [];
    db = await sync({
      url: s.url,
      token: await jwt(secret, { sub: 'kB', role: 'keeper', exp: Math.floor(Date.now() / 1000) + 600 }),
      local: await Fennec.open(wasm),
      leader: false,
      shapes: [{ collection: 'board', select: ['hex', 'state'] }],
      fetch: async (u, init) => {
        const r = await fetch(u, init);
        if (!new URL(String(u)).pathname.endsWith('/changes') || !r.body) return r;
        const [mine, theirs] = r.body.tee();
        (async () => {
          const dec = new TextDecoder();
          let buf = '';
          try {
            for await (const chunk of mine) {
              buf += dec.decode(chunk, { stream: true });
              for (let i; (i = buf.indexOf('\n\n')) >= 0; buf = buf.slice(i + 2)) {
                const m = buf.slice(0, i).match(/^event: change\ndata: (.*)$/m);
                if (m) heard.push(m[1]);
              }
            }
          } catch {
            /* the stream was cancelled */
          }
        })();
        return new Response(theirs, { status: r.status, statusText: r.statusText, headers: r.headers });
      },
    });
    await db.ready();
    // Another keeper kindles hex 1, its heat alone; then hex 2 is lit. Hex
    // 2's event comes, and hex 1 rides on no event before it or with it.
    await root.run('set board {heat: 1} where hex = 1');
    await root.run('set board {state: "lit"} where hex = 2');
    await until(() => heard.some((e) => e.includes('"id":2,')), 'hex 2 lit');
    assert.ok(!heard.some((e) => e.includes('"id":1,')), `the kindling told: ${heard.join('\n')}`);
    // Hex 1 lit, a shown change: heard and landed.
    await root.run('set board {state: "lit"} where hex = 1');
    await until(async () => (await db.from('board').where('hex', 1).first())?.state === 'lit', 'hex 1 lit');
    assert.ok(heard.some((e) => e.includes('"id":1,')), heard.join('\n'));
  } finally {
    db?.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A policy filters another's row out of a write, as it does out of a read, and
// the server answers a 200 counting none: no row changed, so no stream said
// so, no one was told, and the replica went on without bob's note until its
// next whole seed -- in the tab that made the write, one that follows too.
test("a write a policy filters away is put back at its answer, which the write's promise gives", { skip, concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-unwritten-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'notes read(key, owner, body)\n' + ['insert', 'update', 'delete'].map((may) => `notes ${may} where owner = $jwt.sub\n`).join(''));
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  const locks = fakeLocks();
  const told = [];
  const tabs = [];
  const tab = async () => {
    const db = await sync({
      url: s.url,
      token: await jwt(secret, { sub: 'ann', exp: Math.floor(Date.now() / 1000) + 600 }),
      local: await Fennec.open(wasm),
      leader: 'auto',
      locks,
      shapes: [{ collection: 'notes', key: 'key' }],
      onError: (e) => told.push(e.message),
      onRefused: (e) => told.push(`${e.status} ${e.reason}`),
    });
    tabs.push(db);
    await db.ready();
    return db;
  };
  try {
    const root = client.connect(s.url, { token: 'root' });
    const notes = [['a', 'ann'], ['b', 'bob'], ['c', 'bob']].map(([key, owner], i) => ({ id: i + 1, key, owner, body: `of ${owner}` }));
    await root.run('create collection notes (key text @unique, owner text, body text)');
    await root.run('put notes $1', [notes]);
    await tab();
    const follows = await tab();
    assert.deepEqual(tabs.map((db) => db.status()[0].leader), [true, false]);
    for (const db of tabs) {
      const mine = db.from('notes').order('key');
      const seen = [];
      const stop = db.live(mine.select('body'), (rows) => seen.push(rows.map((r) => r.body).join()));
      await until(() => seen.length, 'the first rows');
      for (const write of [
        (q) => q.where('key', 'b').update({ body: 'ann was here' }),
        (q) => q.where('owner', 'bob').delete(),
      ]) {
        const p = write(db.from('notes'));
        assert.notDeepEqual(await mine.rows(), notes, 'shown at once');
        assert.equal(await p, 0);
        assert.deepEqual(await mine.rows(), notes);
      }
      // Hers there and back in one batch, with every other note: it shows what
      // it last showed, so the stream of a rule naming fields says nothing of it.
      await db.batch(async (t) => {
        await t.from('notes').where('key', 'a').update({ body: 'ticked' });
        await t.from('notes').where('id', '>', 0).update({ body: 'of ann' });
      });
      assert.deepEqual(await mine.rows(), notes);
      // Every note: hers alone is written, and comes with the stream.
      const p = db.from('notes').where('id', '>', 0).update({ body: 'new' });
      assert.deepEqual((await mine.rows()).map((r) => r.body), ['new', 'new', 'new'], 'shown at once');
      assert.equal(await p, 1);
      await until(async () => (await mine.rows()).map((r) => r.body).join() === 'new,of bob,of bob', "hers alone, the others' as they were");
      await until(() => seen.at(-1) === 'new,of bob,of bob', 'a live query shows it');
      stop();
      assert.deepEqual(told, [], 'no refusal: the server refused nothing');
      // Who must know asks for it, which the server refuses.
      await assert.rejects(db.from('notes').where('key', 'b').update({ body: 'mine' }, { require: 1, reason: 'not yours' }), { status: 412, reason: 'not yours' });
      assert.deepEqual(told.splice(0), ['412 not yours']);
      assert.equal(await db.from('notes').where('key', 'a').update({ body: 'of ann' }), 1);
      for (const each of tabs) await until(async () => (await each.from('notes').where('key', 'a').first()).body === 'of ann', 'her own in both tabs');
      assert.deepEqual(await mine.rows(), notes);
    }
    assert.deepEqual((await root.run('get notes order key')).rows, notes);
    assert.equal(follows.status()[0].pending, 0);
  } finally {
    for (const db of tabs) db.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A replica's sync hands its tokenProvider why a token is wanted, against a
// real server and Node's own fetch: the token's `exp` passed
// (`token_expired`) -- at the stream's end, and at a stream refused at its
// open, whose body a fetch throws away once the stream is cancelled, so it
// is read first -- or a token refused otherwise, one handed over refused
// too asked for again after a wait (`attempt` 2), and none sent at all
// (`hadToken` false).
test("a replica's tokenProvider is handed why a token is wanted", { skip, concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-expiry-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'notes read,write where owner = $jwt.sub\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  const now = () => Math.floor(Date.now() / 1000);
  const said = (r) => ({ errorCode: r.errorCode, expired: r.expired, hadToken: r.hadToken, attempt: r.attempt });
  const opened = [];
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection notes (owner text @hash, title text)');
    const asked = [];
    const db = await sync({
      url: s.url,
      token: await jwt(secret, { sub: 'alice', exp: now() + 3 }),
      local: await Fennec.open(wasm),
      leader: false,
      shapes: [{ collection: 'notes' }],
      tokenProvider: (r) => {
        asked.push(said(r));
        return jwt(secret, { sub: 'alice', exp: now() + 600 });
      },
    });
    opened.push(db);
    await db.ready();
    // The stream is ended at the token's `exp`: a token is asked for as
    // expired, and the stream opened again with the fresh one hears the
    // next write.
    await until(() => asked.length === 1, 'the token asked for at its exp', 15000);
    await root.run('put notes {owner: "alice", title: "after"}');
    await until(async () => (await db.from('notes').rows()).some((r) => r.title === 'after'), 'the write after the fresh token');
    assert.deepEqual(asked, [{ errorCode: 'token_expired', expired: true, hadToken: true, attempt: 1 }]);
    assert.equal(db.status()[0].errorCode, null);

    // A stream refused at its open for its token's expiry: the body read
    // before the stream is cancelled names the code, which an abort first
    // threw away -- the provider told nothing of an expiry.
    db.setToken(await jwt(secret, { sub: 'alice', exp: now() - 5 }));
    db.setOnline(false);
    db.setOnline(true);
    await until(() => asked.length === 2, 'the token asked for at the open');
    assert.deepEqual(asked[1], { errorCode: 'token_expired', expired: true, hadToken: true, attempt: 1 });
    await root.run('put notes {owner: "alice", title: "reopened"}');
    await until(async () => (await db.from('notes').rows()).some((r) => r.title === 'reopened'), 'the write after the open');

    // A token no key of the server's signed: refused, never an expiry, past
    // its `exp` or not -- and the one handed over refused too, asked for
    // again no sooner than a second later, `attempt` 2. A provider that
    // throws then hands over nothing: the status says it failed and what it
    // was asked -- already by the time `onError` is told, so a handler that
    // throws leaves it said -- and `setOnline(true)` asks it again.
    const told = [];
    const at = [];
    const toldError = [];
    const forged = () => jwt('another-secret-of-32-bytes-or-more!', { sub: 'alice', exp: now() + 600 });
    const refused = await sync({
      url: s.url,
      token: await forged(),
      local: await Fennec.open(wasm),
      leader: false,
      shapes: [{ collection: 'notes' }],
      tokenProvider: (r) => {
        told.push(said(r));
        at.push(performance.now());
        if (r.attempt > 1) throw new FennecError('the issuer is out of reach');
        return forged();
      },
      onError: (e) => {
        if (String(e?.message).includes('out of reach')) toldError.push(refused.status()[0].token?.stage);
      },
    });
    opened.push(refused);
    await until(() => told.length === 2, 'the token asked for twice');
    const second = { errorCode: null, expired: false, hadToken: true, attempt: 2 };
    assert.deepEqual(told, [{ errorCode: null, expired: false, hadToken: true, attempt: 1 }, second]);
    assert.ok(at[1] - at[0] >= 1000, `asked again after ${at[1] - at[0]} ms`);
    await until(() => toldError.length === 1, 'onError told of the failure');
    assert.deepEqual(toldError, ['failed']);
    assert.equal(refused.status()[0].errorCode, null);
    assert.equal(refused.status()[0].token.stage, 'failed');
    assert.deepEqual(said(refused.status()[0].token.refusal), second);
    assert.equal(refused.status()[0].error, 'the token provider failed: the issuer is out of reach');
    refused.setOnline(true);
    await until(() => told.length === 3, 'the token asked for again');
    assert.deepEqual(told[2], second);

    // A provider at work is called once: `setOnline(true)` while it is asks
    // nothing, nor does the ask after the app's own token, refused, waited
    // for -- the provider's answer answers it, and the replica goes on.
    let gate;
    const held = new Promise((r) => (gate = r));
    const once = [];
    const slow = await sync({
      url: s.url,
      local: await Fennec.open(wasm),
      leader: false,
      shapes: [{ collection: 'notes' }],
      tokenProvider: async (r) => {
        once.push(said(r));
        await held;
        return jwt(secret, { sub: 'alice', exp: now() + 600 });
      },
    });
    opened.push(slow);
    await until(() => once.length === 1, 'the provider asked');
    slow.setOnline(true);
    slow.setToken(await forged());
    await until(() => {
      const t = slow.status()[0].token;
      return t?.stage === 'asked' && t.refusal.attempt === 2;
    }, 'the ask after the wait');
    slow.setOnline(true);
    gate();
    await slow.ready();
    assert.deepEqual(once, [{ errorCode: null, expired: false, hadToken: false, attempt: 1 }]);

    // Started with no token: asked for one, told none was sent.
    const bare = [];
    const unsigned = await sync({
      url: s.url,
      local: await Fennec.open(wasm),
      leader: false,
      shapes: [{ collection: 'notes' }],
      tokenProvider: (r) => {
        bare.push(said(r));
        return jwt(secret, { sub: 'alice', exp: now() + 600 });
      },
    });
    opened.push(unsigned);
    await unsigned.ready();
    assert.deepEqual(bare, [{ errorCode: null, expired: false, hadToken: false, attempt: 1 }]);
    assert.ok((await unsigned.from('notes').rows()).some((r) => r.title === 'reopened'));
  } finally {
    for (const d of opened) d.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A token read whole from a file, wherever a replica is handed one: the
// white space around it is none of it, and one no request carries is
// refused there: `fetch` threw it whole, which the status said.
test('a replica takes a token without the white space around it, and refuses one no request carries, never shown', { skip, concurrency: false }, async () => {
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 's3cr3t'], 'fennec-http');
  const control = 'the token holds a line break or another control character, which no request can send';
  const opened = [];
  const start = async (opts) => {
    const db = await sync({ url: s.url, local: await Fennec.open(wasm), leader: false, shapes: [{ collection: 'notes' }], ...opts });
    opened.push(db);
    return db;
  };
  const shown = (db, told) => assert.doesNotMatch(inspect([db.status(), told], { depth: null }), /s3c|r3t/, 'the token shown');
  try {
    const root = client.connect(s.url, { token: 's3cr3t' });
    await root.run('create collection notes (title text)');
    await root.run('put notes {title: "there"}');
    await assert.rejects(start({ token: 's3c\nr3t' }), (e) => e instanceof FennecError && e.message === control);
    const given = await start({ token: 's3cr3t\r\n' });
    await given.ready();
    assert.equal((await given.remote.run('get notes')).rows.length, 1);
    // Handed over by the app: refused by a throw, the token held kept.
    assert.throws(() => given.setToken('s3c\nr3t'), (e) => e instanceof FennecError && e.message === control);
    await given.from('notes').insert({ title: 'under the one held' });
    shown(given);

    // The provider's: one no request carries is an ask that failed, told as
    // one, and so is white space alone; asked again, the one read whole
    // from a file goes on.
    const told = [];
    const hands = ['s3c\nr3t', ' \n', '\ts3cr3t\n'];
    const asked = await start({ tokenProvider: () => hands.shift(), onError: (e) => told.push(e.message) });
    const failed = () => asked.status()[0].token?.stage === 'failed';
    await until(failed, 'the first ask failed');
    assert.equal(asked.status()[0].error, `the token provider failed: ${control}`);
    assert.deepEqual(told, [control]);
    asked.setOnline(true);
    await until(() => failed() && hands.length === 1, 'the second ask failed');
    assert.equal(asked.status()[0].error, 'the token provider failed: it handed over no token');
    shown(asked, told);
    asked.setOnline(true);
    await asked.ready();
    assert.equal(asked.status()[0].error, null);
  } finally {
    for (const db of opened) db.close();
    s.close();
  }
});

// A replica is one account's (js-client.md#one-account): kept through a
// sign-out for its unsent writes, it refuses another account's start -- the
// store as it stands, nothing sent -- and another's token handed over, the
// provider's among them; its own account's next start sends the writes.
test("a replica refuses another account's start and token, its store and unsent writes kept for its own", { skip, concurrency: false }, async () => {
  installIndexedDB();
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-account-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'notes read,write where owner = $jwt.sub\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  const exp = Math.floor(Date.now() / 1000) + 600;
  const as = (sub, n = 0) => jwt(secret, { sub, exp: exp + n });
  const opened = [];
  const start = async (token, more = {}) => {
    const db = await sync({
      url: s.url,
      token,
      local: await Fennec.open(wasm),
      leader: false,
      persist: 'notes',
      shapes: [{ collection: 'notes' }],
      ...more,
    });
    opened.push(db);
    return db;
  };
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection notes (owner text @hash, title text)');
    await root.run('put notes [{owner: "alice", title: "hers"}, {owner: "bob", title: "his"}]');
    const first = await start(await as('alice'), { fetch: flaky({ on: 'refused' }).fetch });
    await first.ready();
    first.from('notes').insert({ owner: 'alice', title: 'unsent' }).catch(() => {});
    assert.equal(first.status()[0].pending, 1);
    await first.stored();
    first.close();

    // Bob signs in over her replica: refused before anything is sent.
    const asked = [];
    const bob = await as('bob');
    await assert.rejects(
      start(bob, { fetch: (u, init) => (asked.push(String(u)), fetch(u, init)) }),
      /another account/,
    );
    assert.deepEqual(asked, [], 'nothing asked of the server');

    // Hers again, another token: her write goes, under her token.
    const again = await start(await as('alice', 1));
    assert.equal(again.status()[0].pending, 1, 'her unsent write was kept');
    await again.pushed();
    assert.deepEqual((await root.run('get notes where title = "unsent" select owner')).rows, [{ owner: 'alice' }]);
    await until(
      async () => (await again.from('notes').order('title').rows()).map((r) => r.title).join() === 'hers,unsent',
      'her rows',
    );

    // Bob's token handed over: it throws, nothing goes under it, and the
    // status says why; a write after goes under hers, which the rule `owner
    // = $jwt.sub` takes.
    assert.throws(() => again.setToken(bob), /another account/);
    assert.match(again.status()[0].error, /another account/);
    await again.from('notes').insert({ owner: 'alice', title: 'after' });
    assert.equal((await root.run('get notes where title = "after" and owner = "alice" count')).rows[0].count, 1);
    again.close();

    // A provider handing over bob's: the ask failed, `onError` told.
    const told = [];
    const third = await start(await as('alice', 2), { tokenProvider: () => bob, onError: (e) => told.push(e.message) });
    await third.ready();
    third.setToken(await jwt(secret, { sub: 'alice', exp: Math.floor(Date.now() / 1000) - 5 }));
    third.setOnline(false);
    third.setOnline(true);
    await until(() => third.status()[0].token?.stage === 'failed', 'the ask failed');
    assert.match(third.status()[0].error, /another account/);
    assert.ok(told.some((m) => /another account/.test(m)), 'onError was told');
  } finally {
    for (const db of opened) db.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
    delete globalThis.indexedDB;
  }
});

// Two accounts' tabs started together on one key, each reading it empty:
// each leads its own, and the one waiting for the key's lock takes over a
// store the other bound to its account -- whose unsent writes would have
// gone under this tab's token -- only to store nothing there.
test("a tab taking the lead from another account's store stores nothing there and sends none of its writes", { skip, concurrency: false }, async () => {
  installIndexedDB();
  const dir = await mkdtemp(join(tmpdir(), 'fennec-sync-takeover-'));
  const secret = 'web-tests-jwt-secret-of-32-bytes-or-more';
  const policy = join(dir, 'policy.txt');
  await writeFile(policy, 'notes read,write where owner = $jwt.sub\n');
  const s = await listening(bin, ['--http', '127.0.0.1:0', '--http-token', 'root', '--jwt-secret', secret, '--policy', policy], 'fennec-http');
  const exp = Math.floor(Date.now() / 1000) + 600;
  const locks = fakeLocks();
  const opened = [];
  const start = async (sub, more = {}) => {
    const db = await sync({
      url: s.url,
      token: await jwt(secret, { sub, exp }),
      local: await Fennec.open(wasm),
      leader: 'auto',
      locks,
      persist: 'shared',
      shapes: [{ collection: 'notes' }],
      ...more,
    });
    opened.push(db);
    return db;
  };
  try {
    const root = client.connect(s.url, { token: 'root' });
    await root.run('create collection notes (owner text @hash, title text)');
    // Her tab takes the key's lock first, and stores nothing till bob's tab
    // has read the key empty. Started together, the first to the lock was
    // whichever start ran ahead -- its module compiled first, its store read
    // first -- and where his was, hers waited for the key as his does below,
    // and its `ready()` with it, till his tab closed: beside busy loops the
    // test hung one run in 34 and one in 50, and on macOS CI. Her stream
    // held instead did not keep her from storing: she stores as she leads.
    let took;
    let read;
    const tookKey = new Promise((r) => (took = r));
    const hisRead = new Promise((r) => (read = r));
    const hers = {
      request: (name, opts, fn) =>
        locks.request(name, opts, async (lock) => {
          if (name === 'fennecdb/persist:shared' && lock !== null) {
            took();
            await hisRead;
          }
          return fn(lock);
        }),
    };
    const down = flaky({ on: 'refused' });
    const starting = start('alice', { fetch: down.fetch, locks: hers });
    await Promise.race([tookKey, starting.then(() => tookKey)]);
    const b = await start('bob');
    read();
    const a = await starting;
    await a.ready();
    assert.equal(a.status()[0].leader, true);
    // Elected in an election of its own, bob's waits for the key to lead.
    await until(() => /stored by another replica/.test(b.status()[0].unkept ?? ''), "bob's tab waits for the key");
    a.from('notes').insert({ owner: 'alice', title: 'unsent' }).catch(() => {});
    await a.stored();
    a.close();
    await b.ready();
    assert.equal(b.status()[0].leader, true);
    assert.match(b.status()[0].unkept, /another account/, 'b took the store over and found it hers');
    assert.equal(b.status()[0].pending, 0, 'none of her writes adopted');
    await b.from('notes').insert({ owner: 'bob', title: 'his' });
    await assert.rejects(b.stored(), /another account/);
    assert.equal((await root.run('get notes where title = "unsent" count')).rows[0].count, 0);
  } finally {
    for (const db of opened) db.close();
    s.close();
    await rm(dir, { recursive: true, force: true });
    delete globalThis.indexedDB;
  }
});

// `/batch` and `Idempotency-Key` through the client: the shop's checkout
// posted them with a `fetch` of its own.
test('a batch over HTTP lands whole, once a key, and names the statement that stopped it', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  const db = client.connect(s.url);
  try {
    const tasks = db.from('tasks');
    const take = (key, by) => tasks.where('key', key).where('priority', '>=', by).toUpdate({ priority: inc(-by) }, { require: 1 });
    const got = await db.batch([take('b', 2), tasks.select('priority').where('key', 'b'), 'get tasks count'], { idempotencyKey: 'k-1' });
    assert.deepEqual(got.results, [{ affected: 1 }, { rows: [{ priority: 3 }] }, { rows: [{ count: 3 }] }]);
    assert.equal(got.replayed, false);
    assert.ok(got.seq > 0 && db.seq === got.seq);
    // Sent again with its key: the answer kept, nothing written twice.
    const again = await db.batch([take('b', 2), tasks.select('priority').where('key', 'b'), 'get tasks count'], { idempotencyKey: 'k-1' });
    assert.equal(again.replayed, true);
    assert.deepEqual(again.results, got.results);
    assert.equal((await tasks.where('key', 'b').first()).priority, 3);
    // A `require` not met: 412, the statement's place, and nothing landed.
    const e = await db.batch([take('a', 1), take('b', 9)]).catch((e) => e);
    assert.ok(e instanceof client.FennecError);
    assert.equal(e.status, 412);
    assert.equal(e.at, 1);
    assert.equal(e.completed, 0);
    assert.match(e.message, /require/);
    assert.equal((await tasks.where('key', 'a').first()).priority, 1);
    // The same key with another request is refused.
    await assert.rejects(db.batch(['set tasks {priority: 0} where key = "zz"'], { idempotencyKey: 'k-1' }), (e) => e.status === 422);
    // A single write under a key, and a builder's through a keyed copy.
    const one = await db.run('put tasks {key: "d", title: "four", status: "open", priority: 2}', [], { idempotencyKey: 'k-2' });
    assert.deepEqual([one.count, one.replayed], [1, false]);
    assert.equal((await db.run('put tasks {key: "d", title: "four", status: "open", priority: 2}', [], { idempotencyKey: 'k-2' })).replayed, true);
    const keyed = db.withIdempotencyKey('k-3');
    assert.equal(await keyed.from('tasks').insert({ key: 'e', title: 'five', status: 'open', priority: 4 }), 1);
    assert.equal(await keyed.from('tasks').insert({ key: 'e', title: 'five', status: 'open', priority: 4 }), 1);
    assert.equal(await tasks.count(), 5);
    assert.equal(db.seq, keyed.seq);
    await assert.rejects(db.batch([]), /a list of statements/);
    await assert.rejects(db.batch([42]), /batch statement 0/);
  } finally {
    s.close();
  }
});

// The server keeps 64 KB of an answer with its key: past them a retry is
// answered by a note in its place. `batch` made empty results of it in
// silence, so `results[1].rows` broke on the retry alone, and `run` handed
// the note on, an answer of neither rows nor a count.
test('a write sent again whose first answer was past the 64 KB kept says that it landed', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  const db = client.connect(s.url);
  const docs = Array.from({ length: 200 }, (_, i) => ({ n: i, body: 'x'.repeat(500) }));
  const note = /^the first answer was \d{6} bytes, more than is kept$/;
  try {
    await db.run('create collection docs (n int, body text)');
    const insert = db.from('docs').toInsert(docs, { returning: true });
    const batch = () => db.batch([db.from('docs').toInsert({ n: -1 }), insert], { idempotencyKey: 'load' });
    const first = await batch();
    assert.deepEqual([first.results.length, first.results[1].rows.length, first.replayed, 'note' in first], [2, 200, false, false]);
    // A bulk load that never reads its answer goes on, told all the same.
    const again = await batch();
    assert.deepEqual([again.results, again.replayed, again.seq], [[], true, first.seq]);
    assert.match(again.note, note);
    assert.equal(await db.from('docs').count(), 201);

    // Asked for rows, a statement has none to give: an error, and its words
    // and its status say that the write landed.
    await db.run('create statement loaded($n int) public scans as begin set docs {n: 0} where n = $n; get docs select n, body end');
    const writes = {
      text: () => db.run('set docs {n: 7} where true returning *', [], { idempotencyKey: 'text' }),
      builder: () => db.from('docs').where('n', 7).update({ n: 8 }, { returning: true, idempotencyKey: 'builder' }),
      call: () => db.call('loaded', { n: 8 }, { idempotencyKey: 'call' }),
    };
    for (const [name, write] of Object.entries(writes)) {
      const got = await write();
      assert.equal((got.rows ?? got).length, 201, name);
      const e = await write().catch((e) => e);
      assert.ok(e instanceof client.FennecError, name);
      assert.equal(e.status, 200, name);
      const [, said] = /^the write landed the first time, and its rows are not kept: (.*)$/.exec(e.message);
      assert.match(said, note, name);
    }
    assert.equal(await db.from('docs').where('n', 0).count(), 201, 'each landed, once');
    // One whose answer was kept is answered as it was.
    const small = () => db.run('set docs {n: 1} where id = 1 returning n', [], { idempotencyKey: 'small' });
    assert.deepEqual((await small()).rows, [{ n: 1 }]);
    assert.deepEqual((await small()).rows, [{ n: 1 }]);
  } finally {
    s.close();
  }
});

// A statement bound to a write that refuses it is named in the error, to
// the server's token: `binding` beside the guard's `reason`, a lone
// statement's and a batch's, and none where no binding refused.
test('a binding that refuses a write over HTTP is named in the error', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  const db = client.connect(s.url);
  try {
    await db.run('create collection orders (status text)');
    await db.run('create collection ledger (o int @hash)');
    await db.run(`create statement voided after set orders where new.status = 'void' as begin
      get ledger select o where o = new.id limit 1 require 1 else 'no ledger line';
      insert ledger {o: new.id}
    end`);
    await db.run("put orders {status: 'open'}");
    const e = await db.from('orders').where('id', 1).update({ status: 'void' }).catch((x) => x);
    assert.ok(e instanceof client.FennecError);
    assert.deepEqual([e.status, e.reason, e.binding], [412, 'no ledger line', 'voided']);
    assert.match(e.message, /bound statement `voided`, after `set` on `orders`/);
    const b = await db.batch(["put orders {status: 'open'}", "set orders {status: 'void'} where id = 1"]).catch((x) => x);
    assert.deepEqual([b.status, b.at, b.binding], [412, 1, 'voided']);
    assert.equal(await db.from('orders').count(), 1);
    const none = await db.run("set orders {status: 'x'} where id = 1 require 2").catch((x) => x);
    assert.deepEqual([none.status, none.binding], [412, undefined]);
  } finally {
    s.close();
  }
});

// The statements a server holds, listed to its token: a scheduled one with
// its clause and next slot -- New Year's, so no run lands while the test
// looks -- and no run yet; a called one with its signature and no clock.
test('the statements a server holds are listed, a scheduled one with its clock', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  const db = client.connect(s.url);
  try {
    await db.run('create collection ticks (n int, at timestamp)');
    await db.run("create statement tick at '0 3 1 1 *' in 'Europe/Berlin' comment 'A tick a year' as insert ticks {n: 1, at: slot()}");
    await db.run('create statement ticked() as get ticks count');
    const listed = Object.fromEntries((await db.statements()).map((x) => [x.name, x]));
    // Berlin's 03:00 on 1 January is 02:00 UTC: this year's, or next.
    const year = new Date().getUTCFullYear();
    const next = Date.now() < Date.UTC(year, 0, 1, 2) ? year : year + 1;
    const { tick, ticked } = listed;
    assert.deepEqual(
      [tick.schedule, tick.next, tick.last, tick.held, tick.comment, tick.writes, tick.signature, tick.after, tick.broken],
      ["at '0 3 1 1 *' in 'Europe/Berlin'", `${next}-01-01T02:00:00Z`, null, null, 'A tick a year', true, '()', null, null],
    );
    assert.equal(tick.version.length, 2);
    assert.deepEqual([ticked.signature, ticked.writes, ticked.schedule, ticked.next, ticked.last, ticked.held], ['()', false, null, null, null, null]);
    // The server's token runs it now, marking no slot.
    assert.equal((await db.call('tick')).count, 1);
    const after = (await db.statements()).find((x) => x.name === 'tick');
    assert.deepEqual([after.next, after.last], [`${next}-01-01T02:00:00Z`, null]);
  } finally {
    s.close();
  }
});

// A webhook consumer, listed to the server's token: its hook, and whether
// this server holds the hook's secret -- armed where its hooks file names
// the hook, not where it does not; a called statement has neither. The
// server's token sends one a test event with `call`, the event its one
// argument, run as a delivery is.
test('the statements a server holds name a webhook consumer\'s hook and whether it is armed', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennec-js-hooks-'));
  await writeFile(join(dir, 'stripe.whsec'), 'whsec_js_test');
  await writeFile(join(dir, 'hooks'), `stripe stripe ${join(dir, 'stripe.whsec')}\n`);
  // A server over a file: one in memory takes no webhook consumer.
  const s = await server(['--file', join(dir, 'db.fennec'), '--hooks', join(dir, 'hooks')]);
  const db = client.connect(s.url);
  try {
    await db.run("create statement paid($key text from event.data.object.metadata.key) on hook stripe where event.type = 'payment_intent.succeeded' as set tasks {status: 'paid'} where key = $key require 1");
    await db.run("create statement pushed($key text from event.ref) on hook github as set tasks {status: 'pushed'} where key = $key require 1");
    await db.run("create statement open_ones() as get tasks where status = 'open' count");
    const listed = Object.fromEntries((await db.statements()).map((x) => [x.name, x]));
    assert.deepEqual([listed.paid.hook, listed.paid.armed, listed.paid.signature, listed.paid.writes], ['stripe', true, '($key text from event.data.object.metadata.key)', true]);
    assert.deepEqual([listed.pushed.hook, listed.pushed.armed], ['github', false]);
    assert.deepEqual([listed.open_ones.hook, listed.open_ones.armed], [null, null]);
    // A test event: its condition asked, its parameter read from it.
    assert.equal((await db.call('paid', { type: 'payment_intent.succeeded', data: { object: { metadata: { key: 'a' } } } })).count, 1);
    assert.deepEqual(await db.rows("get tasks select status where key = 'a'"), [{ status: 'paid' }]);
    await assert.rejects(db.call('paid', { type: 'charge.refunded' }), (e) => e instanceof FennecError && e.status === 400 && /passes this event over/.test(e.message));
  } finally {
    s.close();
    await rm(dir, { recursive: true, force: true });
  }
});

// A claim held at the server until a job comes (`{ wait }`, `Fennec-Wait`):
// taken by the builder's update and by `run`, ended on time with no row,
// and given up by an AbortSignal; a database in the page refuses `wait`.
//
// A job is ready by an instant the test holds, not by now(): a lease of
// now() + a minute runs out whenever a minute passes between two claims
// (an iOS simulator's run of the Swift twin once stalled 75 s between
// them), the later claim taking a job the first held. now() writes the
// leases still, every one of them past that instant.
test('a held claim over HTTP takes the job enqueued meanwhile, and a signal gives it up', { skip: bin ? false : 'no fennec-server binary (cargo build)', concurrency: false }, async () => {
  const s = await server();
  const db = client.connect(s.url);
  try {
    await db.run('create collection jobs (kind text, run_at timestamp @sorted, owner text)');
    // Past every job's run_at (milliseconds since the epoch).
    const readyBy = 1000;
    const ready = () => db.from('jobs').where(client.raw('run_at <= ?', readyBy)).order('run_at').limit(1);
    const lease = (owner) => ({ owner, run_at: client.expr('now() + ?', 60000) });
    const held = ready().update(lease('w1'), { returning: ['kind'], wait: 10000 });
    await new Promise((r) => setTimeout(r, 200));
    await db.from('jobs').insert({ kind: 'mail', run_at: 1 });
    assert.deepEqual(await held, [{ kind: 'mail' }]);
    // Nothing more to take: the wait ends on time, with no row.
    const began = Date.now();
    assert.deepEqual(await ready().update(lease('w2'), { returning: true, wait: 300 }), []);
    assert.ok(Date.now() - began >= 290, `${Date.now() - began} ms`);
    // A signal gives a held claim up, and the client goes on.
    const stop = new AbortController();
    const given = db.run('del jobs where run_at <= $1 order run_at limit 1 returning kind', [readyBy], { wait: 10000, signal: stop.signal });
    setTimeout(() => stop.abort(), 100);
    await assert.rejects(given, (e) => e.name === 'AbortError');
    assert.equal(await db.from('jobs').count(), 1);
    await assert.rejects(ready().update(lease('w3'), { wait: -1 }), /wait is milliseconds/);
  } finally {
    s.close();
  }
  if (wasm) {
    const local = await Fennec.open(wasm);
    local.run('create collection q (n int)');
    await assert.rejects(
      async () => local.from('q').limit(1).update({ n: 0 }, { wait: 1000 }),
      /a database in the page/,
    );
  }
});

// sync() opens the full module unless given one, and the module it is
// given by URL when asked: here the one without indexes, whose `near`
// measures every vector as `exact` does.
const liteWasm = await readFile(new URL('./fennec-lite.wasm', import.meta.url)).catch(() => null);
needs(['web/fennec-lite.wasm', liteWasm, 'make wasm-lite']);

// Each tab has an `onError` of its own: the one that leads reads the server's
// schema, and hands it to the tabs that follow.
test("a tab that follows is told what its collection is kept without, and one its onError closes nothing more", opts, async () => {
  const s = await server();
  const locks = fakeLocks();
  // `due` as a later server lists it.
  const later = async (u, init) => {
    const r = await fetch(u, init);
    if (!String(u).endsWith('/collections')) return r;
    const as = (f) => (f.name === 'due' ? { ...f, type: 'decimal(12, 2)' } : f);
    return Response.json((await r.json()).map((c) => ({ ...c, fields: c.fields.map(as) })));
  };
  const told = [[], [], []];
  const tabs = [];
  let opened;
  const isOpen = new Promise((r) => (opened = r));
  try {
    for (const heard of told.slice(0, 2)) {
      tabs.push(await open(s.url, { leader: 'auto', locks, fetch: later, onError: (e) => heard.push(e.message) }));
      await tabs.at(-1).ready();
    }
    await s.run('alter collection tasks add due json');
    await until(() => told[0].length && told[1].length, 'told in both tabs', 30_000);
    tabs.push(
      await open(s.url, {
        leader: 'auto',
        locks,
        fetch: async (u, init) => {
          if (!String(u).endsWith('/collections')) return fetch(u, init);
          await isOpen;
          return Response.json([]);
        },
        onError: (e) => {
          told[2].push(e.message);
          tabs[2].close();
        },
      }),
    );
    opened();
    await until(() => told[2].length, 'told of a collection not listed', 30_000);
    await new Promise((r) => setImmediate(r));
    const said =
      "`tasks` is kept without what this client does not read of its server's schema: " +
      'the type `decimal(12, 2)` of `due`, held as json; a release of the app with a later client reads it';
    assert.deepEqual(told, [[said], [said], ['the server has no `tasks` collection']]);
  } finally {
    for (const t of tabs) t.close();
    s.close();
  }
});

const minWasm = await readFile(new URL('./fennec-min.wasm', import.meta.url)).catch(() => null);
needs(['web/fennec-min.wasm', minWasm, 'make wasm-min']);

// A module made without a feature reads its words and refuses them as they
// run: a page of one synced nothing from a server with one collated field.
test('a module made without collations keeps a collection of what it reads, and is told once what it does not', { ...opts, skip: skip || (minWasm ? false : 'no web/fennec-min.wasm (make wasm-min)') }, async () => {
  const s = await server();
  await s.run('create collection names (key text @unique, name text collate tr nocase @sorted, at timestamp)');
  const told = [];
  let db;
  try {
    db = await sync({
      url: s.url,
      local: await Fennec.open(minWasm),
      leader: false,
      shapes: [{ collection: 'names', key: 'key' }],
      onError: (e) => told.push(e.message),
      fetch: async (u, init) => {
        if (!String(u).includes('/changes')) return fetch(u, init);
        // In parts, which a collated field's data is fetched for: there is none for this module.
        return streamOf(init.signal, [
          'event: seed\ndata: {"seq":1,"rows":[{"id":1,"key":"a","name":"Ali"}],"more":true}\n\n',
          'event: seed\ndata: {"seq":1,"part":1,"rows":[{"id":2,"key":"b","name":"Çiğdem"}]}\n\n',
        ]);
      },
    });
    await until(() => db.status()[0].seeded, 'its rows', 30_000);
    const said =
      "`names` is kept without what this client does not read of its server's schema: " +
      'the collation `tr` of `name`, the `nocase` of `name`; a release of the app with a later client reads it';
    assert.deepEqual(told, [said]);
    assert.equal(db.status()[0].error, said, 'the status says it while it stands');
    await db.from('names').insert({ key: 'c', name: 'Zeynep' });
    assert.deepEqual((await db.from('names').order('key').rows()).map((r) => r.name), ['Ali', 'Çiğdem', 'Zeynep']);
    assert.equal(db.local.schemas().find((x) => x.name === 'names').fields[1].index, 'sorted');
  } finally {
    db?.close();
    s.close();
  }
});

// A listing no client reads much of is a hostile server's or a broken one's:
// each piece tried in turn, 100 000 indexes held the page's thread four minutes.
test("a listing's pieces are tried a thousand at most, fields declared alike once, and the rest are left out", opts, async () => {
  const of = async (fields) => {
    const local = await Fennec.open(wasm);
    const run = local.run;
    let tries = 0;
    local.run = function (q, ...more) {
      if (q.startsWith('create collection _sync_reads')) tries++;
      return run.call(this, q, ...more);
    };
    const told = [];
    const db = await sync({
      url: 'http://127.0.0.1:1',
      local,
      leader: false,
      shapes: [{ collection: 'tasks', key: 'f0' }],
      onError: (e) => told.push(e.message),
      fetch: async (u, init) => (String(u).endsWith('/collections') ? Response.json([{ name: 'tasks', fields }]) : streamOf(init.signal, [])),
    });
    try {
      await until(() => told.length, 'the collection made', 60_000);
      return [tries, told[0], local.describe().collections.find((c) => c.name === 'tasks').fields];
    } finally {
      db.close();
      local.close();
    }
  };
  const field = (i, more) => ({ name: `f${i}`, type: 'text', index: null, required: false, collate: 'de', ...more });
  const [once, , alike] = await of(Array.from({ length: 600 }, (_, i) => field(i)));
  assert.ok(once < 10, `${once} tries for fields declared alike`);
  assert.equal(alike[599].collate, 'und');
  // Two tries a field, but for what the first says of them all.
  const face = (i) => ({ name: `f${i}`, type: 'vector<4>', index: `hnsw(l2, m=16, ef_search=${i + 1}, prune=${i})`, required: false });
  const [tries, told, made] = await of(Array.from({ length: 600 }, (_, i) => face(i)));
  assert.equal(tries, 1000);
  assert.match(told, /schema: the setting `prune=0` of `f0`'s index, .*`prune=19` of `f19`'s index, and 682 more; a release of the app/);
  assert.deepEqual([9, 497, 599].map((i) => made[i].index.ef_search), [10, 498, 100]);
});

test('sync opens the full module by default, and the module it is given', { ...opts, skip: skip || (liteWasm ? false : 'no web/fennec-lite.wasm (make wasm-lite)') }, async () => {
  const s = await server();
  await s.run('create collection docs (key text @hash, title text @text, embed vector<3> @hnsw(cosine))');
  await s.run(`put docs [{key: "a", title: "east", embed: [1.0, 0.0, 0.0]},
                         {key: "b", title: "north", embed: [0.0, 1.0, 0.0]},
                         {key: "c", title: "between", embed: [0.7, 0.7, 0.0]}]`);
  // The module's URL is asked of fetch, as a page asks it; the rest goes
  // to the server.
  const asked = [];
  const real = globalThis.fetch;
  globalThis.fetch = (url, init) => {
    if (typeof url === 'string' && url.endsWith('.wasm')) {
      asked.push(url);
      const bytes = url.endsWith('fennec-lite.wasm') ? liteWasm : wasm;
      return Promise.resolve(new Response(bytes, { headers: { 'content-type': 'application/wasm' } }));
    }
    return real(url, init);
  };
  let db;
  try {
    const shapes = [{ collection: 'docs', key: 'key' }];
    const full = await sync({ url: s.url, leader: false, shapes });
    await full.ready();
    assert.deepEqual(asked, ['./fennec.wasm']);
    full.local.run('create collection own (v vector<2>)');
    full.local.run('create index on own (v) @hnsw(l2)');
    full.close();

    db = await sync({ url: s.url, leader: false, shapes, wasm: './fennec-lite.wasm' });
    await db.ready();
    assert.deepEqual(asked, ['./fennec.wasm', './fennec-lite.wasm']);
    const near = await db.from('docs').near('embed', [0.9, 0.5, 0.0]).limit(2).rows();
    assert.deepEqual(near.map((r) => r.key), ['c', 'a']);
    // No graph in it: an index of one is refused, naming the feature.
    db.local.run('create collection own (v vector<2>)');
    assert.throws(() => db.local.run('create index on own (v) @hnsw(l2)'), /`vector` feature/);
  } finally {
    globalThis.fetch = real;
    db?.close();
    s.close();
  }
});
