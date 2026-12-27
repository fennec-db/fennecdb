// A database kept in a file of the origin private file system (`openFile`).
// Node has no such file system, so a directory of in-memory files stands in
// for it: the synchronous access handle's read, write, truncate, getSize,
// flush and close, one handle a file at a time. A write lands as it is made,
// the way a crashed page leaves its file -- the operating system still holds
// what the browser wrote -- and a "crash" stops a write halfway.
//
// The last test hands files between a page and a real `fennec-server`, both
// ways; it is skipped when the binary (cargo build) is missing.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn, execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { readFile, writeFile, access, mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Fennec, FennecError, openFile, persist, sync } from './fennec.js';
import { needs } from './ci-prereq.mjs';

const wasm = await readFile(new URL('./fennec.wasm', import.meta.url)).catch(() => null);
const skip = !wasm && 'no web/fennec.wasm (make wasm)';
// Before the first test, not with the binaries' below: asked there alone,
// a run under CI with no module reported the 23 tests above that line
// skipped before the suite failed at it (ci.yml's test job takes the module
// away to hold that none is).
needs(['web/fennec.wasm', wasm, 'make wasm']);
const open = () => Fennec.open(wasm);

/**
 * Files by name. `crashAfter(n)` lets n more writes, truncates and flushes
 * through and stops the next -- a write halfway -- and every one after it,
 * until `restart()`, which also lets go of the handles a dead page held.
 * `onRefused` is told each file a handle was refused for, held elsewhere.
 */
function fakeDir() {
  const files = new Map();
  let budget = Infinity;
  const spend = () => {
    if (budget <= 0) throw new Error('crash');
    budget--;
  };
  const dir = {
    files,
    onRefused: null,
    crashAfter(n) {
      budget = n;
    },
    restart() {
      budget = Infinity;
      for (const f of files.values()) f.open = false;
    },
    put(name, bytes) {
      files.set(name, { bytes: new Uint8Array(bytes), open: false });
    },
    bytes(name) {
      return files.get(name)?.bytes ?? new Uint8Array(0);
    },
    async getFileHandle(name, { create = false } = {}) {
      if (!files.has(name)) {
        if (!create) throw Object.assign(new Error(name), { name: 'NotFoundError' });
        files.set(name, { bytes: new Uint8Array(0), open: false });
      }
      const f = files.get(name);
      const resize = (n) => {
        const b = new Uint8Array(n);
        b.set(f.bytes.subarray(0, Math.min(n, f.bytes.length)));
        f.bytes = b;
      };
      return {
        async createSyncAccessHandle() {
          if (f.open) {
            dir.onRefused?.(name);
            throw Object.assign(new Error('locked'), { name: 'NoModificationAllowedError' });
          }
          f.open = true;
          return {
            getSize: () => f.bytes.length,
            read(buf, { at = 0 } = {}) {
              const n = Math.max(0, Math.min(buf.length, f.bytes.length - at));
              buf.set(f.bytes.subarray(at, at + n));
              return n;
            },
            write(buf, { at = 0 } = {}) {
              let n = buf.length;
              let crash = false;
              if (budget <= 0) {
                n = buf.length >> 1;
                crash = true;
              } else budget--;
              if (at + n > f.bytes.length) resize(at + n);
              f.bytes.set(buf.subarray(0, n), at);
              if (crash) throw new Error('crash');
              return n;
            },
            truncate(n) {
              spend();
              resize(n);
            },
            flush() {
              spend();
            },
            close() {
              f.open = false;
            },
          };
        },
      };
    },
  };
  return dir;
}

/** A database opened from `name` in `dir`, as a page opens it again. */
async function reopen(dir, name) {
  dir.restart();
  const db = await open();
  const file = await openFile(db, name, { dir });
  return { db, file };
}

const titles = (db) => db.rows('get docs select title order title').map((r) => r.title);

test('a file is checked against the schema it is opened with, what that adds written into it', { skip }, async () => {
  const dir = fakeDir();
  const v1 = 'create collection notes (title text required)';
  // An empty file takes the database the schema made.
  const db = await Fennec.open(wasm, { schema: v1 });
  const file = await openFile(db, 'n.fennec', { dir });
  db.run('put notes {title: "a"}');
  file.close();

  // A newer app: its database holds what its schema made and nothing else,
  // so the file takes its place, checked; the field it adds lands in the file.
  const v2 = 'create collection notes (title text required, at timestamp @sorted)';
  const next = await Fennec.open(wasm, { schema: v2 });
  const kept = await openFile(next, 'n.fennec', { dir });
  assert.deepEqual(next.rows('get notes select title, at'), [{ title: 'a', at: null }]);
  kept.close();
  const { db: again, file: f } = await reopen(dir, 'n.fennec');
  assert.deepEqual(again.schemas()[0].fields.map((x) => x.name), ['title', 'at']);
  f.close();

  // Refused: nothing is written, and the file is let go of as it was found.
  const size = dir.bytes('n.fennec').length;
  await assert.rejects(
    openFile(await open(), 'n.fennec', { dir, schema: 'create collection notes (name text)' }),
    (e) => e instanceof FennecError && /`notes.title` is in the database and not in the code/.test(e.message),
  );
  assert.equal(dir.bytes('n.fennec').length, size);
  const { file: last } = await reopen(dir, 'n.fennec');
  last.close();
});

// `openFile` wrote a plain file beside a `cryptoKey` it said nothing of, and
// a file called `[object Object]` where the name was left out.
test('openFile takes no key, and a name that is a text', { skip }, async () => {
  const dir = fakeDir();
  const refused = async (args, message) =>
    assert.rejects(openFile(await open(), ...args), (e) => e instanceof FennecError && (assert.equal(e.message, message), true));
  const takes = 'openFile takes `dir`, `schema`, `migrations` and `relations`, not';
  await refused(['s.fennec', { dir, cryptoKey: {} }], `${takes} \`cryptoKey\`: it seals nothing, the file is fennec-server's own`);
  await refused(['s.fennec', { dir, schemas: '' }], `${takes} \`schemas\` -- did you mean \`schema\`?`);
  await refused([{ dir }], 'openFile(db, name, { dir }): the name is a text, not an Object');
  await assert.rejects(openFile(await open(), 's.fennec', { dir, migrations: [{}] }), { message: '{ migrations } goes with a schema: { schema, migrations }' });
  assert.deepEqual([...dir.files.keys()], []);
  // Refused, a call takes no turn: the database opens its file after.
  const db = await open();
  await assert.rejects(openFile(db, 's.fennec', { dir, cryptoKey: {} }), FennecError);
  const file = await openFile(db, 's.fennec', { dir, schema: undefined, cryptoKey: undefined });
  file.close();
});

test('a new file takes the image, then each statement as it answers', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'a.fennec', { dir });
  const empty = file.size;
  assert.ok(empty > 0, 'the image of an empty database');
  db.run('create collection docs (title text @hash)');
  const created = file.size;
  assert.ok(created > empty);
  db.run('put docs {title: "a"}');
  assert.ok(file.size > created, 'in the file before run returned');
  assert.equal(file.size, dir.bytes('a.fennec').length);
  // A read writes nothing.
  const before = file.size;
  db.rows('get docs');
  assert.equal(file.size, before);

  const { db: again } = await reopen(dir, 'a.fennec');
  assert.deepEqual(titles(again), ['a']);
});

test('the file is what a server keeps: it loads as one', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'b.fennec', { dir });
  db.run('create collection docs (title text, embed vector<3> @hnsw(cosine))');
  db.run('put docs [{title: "x", embed: [1, 0, 0]}, {title: "y", embed: [0, 1, 0]}]');
  const bytes = file.bytes();
  assert.equal(new TextDecoder().decode(bytes.subarray(0, 7)), 'FENECDB');
  const other = await open();
  assert.equal(other.load(bytes), bytes.length);
  assert.deepEqual(titles(other), ['x', 'y']);
});

test('a write cut short by a crash is cut off, and the next lands after it', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  await openFile(db, 'c.fennec', { dir });
  db.run('create collection docs (title text)');
  db.run('put docs {title: "kept"}');
  const whole = dir.bytes('c.fennec').length;
  dir.crashAfter(0);
  assert.throws(() => db.run('put docs {title: "torn"}'), /refused a write/);
  assert.ok(dir.bytes('c.fennec').length > whole, 'half the record reached the file');

  let { db: again, file } = await reopen(dir, 'c.fennec');
  assert.deepEqual(titles(again), ['kept']);
  assert.equal(file.size, whole, 'cut back to the last whole record');
  again.run('put docs {title: "after"}');
  ({ db: again } = await reopen(dir, 'c.fennec'));
  assert.deepEqual(titles(again), ['after', 'kept']);
});

test("a compact's image replaces the file through the copy beside it", { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'd.fennec', { dir });
  db.run('create collection docs (n int @hash, title text)');
  for (let i = 0; i < 50; i++) db.run('put docs {n: $1, title: "t"}', [i]);
  db.run('del docs where n < 40');
  const grown = file.size;
  db.run('compact');
  assert.ok(file.size < grown, `${file.size} < ${grown}`);
  assert.equal(dir.bytes('d.fennec~').length, 0, 'the copy is emptied once the file holds it');
  const { db: again } = await reopen(dir, 'd.fennec');
  assert.equal(again.rows('get docs count')[0].count, 10);
});

/** `rows` documents whose image is well past the fold's floor: 64 KB appended. */
function fill(db, rows) {
  db.run('create collection docs (n int @hash, title text)');
  const pad = 'x'.repeat(40);
  for (let at = 0; at < rows; at += 500) {
    const page = Array.from({ length: Math.min(500, rows - at) }, (_, i) => `{n: ${at + i}, title: "${pad}"}`);
    db.run(`put docs [${page.join(', ')}]`);
  }
}

test('writes appended past half the image are folded into a new one', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'e.fennec', { dir });
  fill(db, 4000);
  let folds = 0;
  for (let i = 0; i < 6000; i++) {
    const before = file.size;
    db.run('set docs {title: $1} where n = 7', [`update ${i}`]);
    if (file.size < before) folds++;
    // What the next open replays past the image. The image itself keeps
    // what the updates left behind, as a checkpoint does: `compact` is what
    // gives that back.
    const image = imageOf(dir.bytes('e.fennec'));
    assert.ok(file.size - image <= Math.max(image / 2, 64 * 1024), `${file.size - image} bytes past an image of ${image}`);
  }
  assert.ok(folds > 0, 'it folded');
  const { db: again } = await reopen(dir, 'e.fennec');
  assert.deepEqual(again.rows('get docs where n = 7 select title'), [{ title: 'update 5999' }]);
  assert.equal(again.rows('get docs count')[0].count, 4000);
});

// An empty file takes the database's image first. Refused by the module,
// the open failed with the journal begun: it kept every write after, with
// no file to drain it. The journal begins once the image is in the file.
test('an open whose image the module refuses keeps no journal of the writes after', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  db.run('create collection docs (n int)');
  db.snapshot = () => {
    throw new FennecError("quota: the module's memory has no room for the image: the database stands");
  };
  await assert.rejects(openFile(db, 'j.fennec', { dir }), /no room for the image/);
  delete db.snapshot;
  db.run('put docs {n: 1}');
  assert.equal(db.drain().bytes.length, 0, 'nothing kept for a drain');
  const file = await openFile(db, 'j.fennec', { dir });
  db.run('put docs {n: 2}');
  file.close();
  const { db: again } = await reopen(dir, 'j.fennec');
  assert.deepEqual(again.rows('get docs select n order n'), [{ n: 1 }, { n: 2 }]);
});

// The fold's image refused by the module (`snapshotChunks` throws, no room
// for a graph's record) failed the file, the writes drained for it nowhere:
// they are appended as they would have been, and folded later.
test('a fold the module refuses appends the writes instead, and the file goes on', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'r.fennec', { dir });
  fill(db, 4000);
  const image = imageOf(dir.bytes('r.fennec'));
  db.snapshot = () => {
    throw new Error("quota: the module's memory has no room for the image: the database stands");
  };
  let i = 0;
  while (file.size - image <= Math.max(image / 2, 64 * 1024)) db.run('set docs {title: $1} where n = 7', [`update ${i++}`]);
  assert.equal(imageOf(dir.bytes('r.fennec')), image, 'no fold: the writes appended past half the image');
  delete db.snapshot;
  db.run('set docs {title: $1} where n = 7', [`update ${i}`]);
  assert.ok(file.size < image * 2, `folded once the module makes the image: ${file.size} bytes`);
  const { db: again } = await reopen(dir, 'r.fennec');
  assert.deepEqual(again.rows('get docs where n = 7 select title'), [{ title: `update ${i}` }]);
  assert.equal(again.rows('get docs count')[0].count, 4000);
});

test('a small database appends: the fold waits for 64 KB', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 's.fennec', { dir });
  db.run('create collection docs (title text)');
  let shrank = false;
  for (let i = 0; i < 500; i++) {
    const before = file.size;
    db.run('put docs {title: $1}', [`row ${i}`]);
    shrank ||= file.size < before;
  }
  assert.ok(!shrank && file.size < 64 * 1024, `${file.size} bytes, appended`);
});

test('a crash anywhere in a rewrite loses no write it answered', { skip }, async () => {
  let crashes = 0;
  for (let k = 0; ; k++) {
    const dir = fakeDir();
    const db = await open();
    await openFile(db, 'f.fennec', { dir });
    db.run('create collection docs (n int @hash, title text)');
    for (let i = 0; i < 30; i++) db.run('put docs {n: $1, title: "t"}', [i]);
    db.run('del docs where n < 20');
    dir.crashAfter(k);
    let crashed = false;
    try {
      db.run('compact');
    } catch {
      crashed = true;
    }
    const { db: again, file } = await reopen(dir, 'f.fennec');
    const ns = again.rows('get docs select n order n').map((r) => r.n);
    assert.deepEqual(ns, Array.from({ length: 10 }, (_, i) => 20 + i), `a crash after ${k} steps`);
    assert.equal(dir.bytes('f.fennec~').length, 0, `the copy is emptied after ${k} steps`);
    // The file goes on taking writes where it stands.
    again.run('put docs {n: 99, title: "after"}');
    assert.equal(file.size, dir.bytes('f.fennec').length);
    if (!crashed) break;
    crashes++;
  }
  // The copy's truncate, write and flush, the file's, and the copy's
  // truncate and flush: a crash at each.
  assert.equal(crashes, 8);
});

/** Where the image at the front of a file ends: its head's body length on. */
function imageOf(bytes) {
  return 25 + Number(new DataView(bytes.buffer, bytes.byteOffset).getBigUint64(17, true));
}

test('a crash in a fold keeps every answered write, and the one in flight whole or not at all', { skip }, async () => {
  for (let k = 0; k <= 8; k++) {
    const dir = fakeDir();
    const db = await open();
    const file = await openFile(db, 'g.fennec', { dir });
    fill(db, 4000);
    // Titles of one length, so every update appends as many bytes, until
    // the next would outgrow half the image: that one folds.
    const title = (i) => `v${String(i).padStart(5, '0')}`;
    let i = 0;
    for (;;) {
      const before = file.size;
      db.run('set docs {title: $1} where n = 1', [title(i++)]);
      const image = imageOf(dir.bytes('g.fennec'));
      if (file.size - image + (file.size - before) > Math.max(image * 0.5, 64 * 1024)) break;
      assert.ok(i < 50000, 'no fold in sight');
    }
    const size = file.size;
    dir.crashAfter(k);
    let crashed = false;
    try {
      db.run('set docs {title: $1} where n = 1', [title(i)]);
    } catch {
      crashed = true;
    }
    assert.equal(crashed, k < 8, `a fold is 8 steps; a crash after ${k}`);
    if (!crashed) assert.ok(file.size < size, 'it folded');
    const { db: again } = await reopen(dir, 'g.fennec');
    const got = again.rows('get docs where n = 1 select title')[0].title;
    if (crashed) assert.ok(got === title(i - 1) || got === title(i), `after ${k} steps: ${got}`);
    else assert.equal(got, title(i));
    assert.equal(again.rows('get docs count')[0].count, 4000);
  }
});

test('a file that refused a write refuses every later one, and reads go on', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  await openFile(db, 'h.fennec', { dir });
  db.run('create collection docs (title text)');
  db.run('put docs {title: "a"}');
  dir.crashAfter(0);
  assert.throws(() => db.run('put docs {title: "b"}'), FennecError);
  dir.crashAfter(Infinity);
  assert.throws(() => db.run('put docs {title: "c"}'), /refused a write/);
  assert.equal(db.rows('get docs count')[0].count, 3, 'what the database holds');
  const { db: again } = await reopen(dir, 'h.fennec');
  assert.deepEqual(titles(again), ['a'], 'what the file holds');
});

test('one keeper a file and a database: the rest are refused', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'i.fennec', { dir });
  await assert.rejects(openFile(db, 'j.fennec', { dir }), /already kept/);
  await assert.rejects(persist(db, 'k'), /kept in a file/);
  assert.throws(() => db.load(db.snapshot()), /kept in a file/);
  await assert.rejects(openFile(await open(), 'i.fennec', { dir }), /i\.fennec is kept by another database of this worker: one database at a time writes a file; close that one, or its file, first/);

  db.run('create collection docs (title text)');
  file.close();
  await assert.rejects(openFile(await open(), 'i.fennec', { dir: noSync(dir) }), /dedicated worker/);
  const full = await open();
  full.run('create collection other (n int)');
  await assert.rejects(openFile(full, 'i.fennec', { dir }), /holds a database/);
});

// `openFile` names the database kept only once its file is open: a second
// call, or a `persist`, made meanwhile found it kept nowhere, and the second
// file took the database while the first went on holding its handles,
// never written again.
test('a call made while openFile is out waits for it, and is refused by what it kept', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const first = openFile(db, 'p.fennec', { dir });
  const second = openFile(db, 'q.fennec', { dir });
  const stored = persist(db, 'p');
  const file = await first;
  await assert.rejects(second, /already kept/);
  await assert.rejects(stored, /kept in a file/);
  assert.equal(dir.files.has('q.fennec'), false, 'the second file never opened');
  db.run('create collection docs (title text)');
  db.run('put docs {title: "a"}');
  file.close();
  const { db: again } = await reopen(dir, 'p.fennec');
  assert.deepEqual(titles(again), ['a']);
});

// A database closed while `openFile` asked for its file was kept in it all
// the same: an empty file took the closed database's empty image, and its
// handles stayed held, so the next `openFile` of that file in this worker
// was refused at once as open elsewhere.
test('an openFile that has not run by the close is refused, its file let go of', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  db.run('create collection docs (title text)');
  const asking = openFile(db, 'c.fennec', { dir });
  const waiting = openFile(db, 'w.fennec', { dir });
  db.close();
  await assert.rejects(asking, /openFile refused: the database was closed/);
  await assert.rejects(waiting, /openFile refused: the database was closed/);
  assert.equal(dir.files.get('c.fennec').open, false, 'its handle let go of');
  assert.equal(dir.bytes('c.fennec').length, 0, 'nothing written');
  assert.equal(dir.files.has('w.fennec'), false, 'the one waiting never asked');
  const other = await open();
  const file = await openFile(other, 'c.fennec', { dir });
  other.run('create collection docs (title text)');
  other.run('put docs {title: "a"}');
  file.close();
  const { db: again } = await reopen(dir, 'c.fennec');
  assert.deepEqual(titles(again), ['a']);

  // Nor is an empty image written into a file, however it came.
  const empty = await open();
  empty.snapshot = () => new Uint8Array(0);
  await assert.rejects(openFile(empty, 'e.fennec', { dir }), /empty image/);
  assert.equal(dir.files.get('e.fennec').open, false);
});

// Closed while `openFile` fetched the collation data the file's image
// needs, the load met a closed handle and called the file corrupt; closed
// while it checked the database against the code's schema, the check
// called it a handle not found, or -- the check answered before the close
// -- the file kept a closed database.
test('an openFile the database is closed under as it loads or checks is refused, its file let go of', { skip }, async () => {
  const dir = fakeDir();
  const fetched = (name) => readFile(new URL(`./collate/${name}.bin`, import.meta.url));
  const schema = 'create collection words (w text collate und @sorted)';
  const writer = await Fennec.open(wasm, { schema, collation: fetched });
  await writer.from('words').insert([{ w: 'Ελλάδα' }]);
  dir.put('g.fennec', writer.snapshot());
  const size = dir.bytes('g.fennec').length;
  const closed = /openFile refused: the database was closed/;
  const untouched = (name, n) => {
    assert.equal(dir.files.get(name).open, false, `${name} let go of`);
    assert.equal(dir.bytes(name).length, n, `${name} as it was`);
  };

  const fetching = await Fennec.open(wasm, {
    schema,
    collation: async (name) => {
      fetching.close();
      return fetched(name);
    },
  });
  await assert.rejects(openFile(fetching, 'g.fennec', { dir }), closed);
  untouched('g.fennec', size);

  // The check asks for nothing over the network: the close comes as one
  // would while it fetched collation data a migration needs, the check
  // after meeting the closed handle -- or while it waited for the answer.
  const plain = await Fennec.open(wasm, { schema: 'create collection t (n int)' });
  plain.run('put t {n: 1}');
  dir.put('p.fennec', plain.snapshot());
  const n = dir.bytes('p.fennec').length;
  const failing = await Fennec.open(wasm, { schema: 'create collection t (n int)' });
  failing.checkSchema = function (...args) {
    this.close();
    return Fennec.prototype.checkSchema.apply(this, args);
  };
  await assert.rejects(openFile(failing, 'p.fennec', { dir }), closed);
  untouched('p.fennec', n);
  const answered = await Fennec.open(wasm, { schema: 'create collection t (n int)' });
  answered.checkSchema = function (...args) {
    const out = Fennec.prototype.checkSchema.apply(this, args);
    queueMicrotask(() => this.close());
    return out;
  };
  await assert.rejects(openFile(answered, 'p.fennec', { dir }), closed);
  untouched('p.fennec', n);

  const { db: again, file } = await reopen(dir, 'p.fennec');
  assert.deepEqual(again.rows('get t select n').map((r) => r.n), [1]);
  file.close();
});

// A page loaded again finds its file held by the worker of the page before
// until that worker has ended -- in Chrome 2 s after the page went, when
// it was busy (web/browser/) -- and opens it once it is let go of.
test('a file held by another worker is opened once it is let go of', { skip }, async () => {
  const dir = fakeDir();
  const before = await open();
  const file = await openFile(before, 'w.fennec', { dir });
  before.run('create collection docs (title text)');
  before.run('put docs {title: "kept"}');
  file.close();
  // Held as the worker of the page before holds it: a handle of no file
  // this one keeps.
  const held = await (await dir.getFileHandle('w.fennec')).createSyncAccessHandle();
  let refusals = 0;
  dir.onRefused = (name) => {
    assert.equal(name, 'w.fennec');
    if (++refusals === 2) held.close();
  };
  const db = await open();
  await openFile(db, 'w.fennec', { dir });
  assert.equal(refusals, 2, 'asked again until it was let go of');
  assert.deepEqual(titles(db), ['kept']);
});

test('close lets the file go and stops keeping the writes', { skip }, async () => {
  const dir = fakeDir();
  const db = await open();
  const file = await openFile(db, 'l.fennec', { dir });
  db.run('create collection docs (title text)');
  file.close();
  const size = dir.bytes('l.fennec').length;
  db.run('put docs {title: "after"}');
  assert.equal(dir.bytes('l.fennec').length, size);
  assert.equal(db.drain().bytes.length, 0, 'no journal left to grow');
  // And the file opens in the next worker.
  const { db: again } = await reopen(dir, 'l.fennec');
  assert.deepEqual(again.rows('get docs'), []);
});

/** `Fennec.open` over the module's exports as `wrap` makes them. */
async function openWrapped(wrap) {
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...args) => {
    const { module, instance } = await instantiate(...args);
    return { module, instance: { exports: wrap(instance.exports) } };
  };
  try {
    return await open();
  } finally {
    WebAssembly.instantiate = instantiate;
  }
}

/** `x` as `openWrapped` takes it, the export `name` replaced by `f` of the same arity. */
const swapped = (x, name, f) => ({ ...x, [name]: Object.defineProperty(f, 'length', { value: x[name].length }) });

/**
 * A module whose next `run` traps once `trap.on` is set -- the statement
 * landed, as `boxed`'s abort leaves it -- as `openWrapped` takes it.
 */
function trapping() {
  const trap = { on: false };
  trap.wrap = (x) =>
    swapped(x, 'fennec_query', (...a) => {
      const out = x.fennec_query(...a);
      if (trap.on) throw new WebAssembly.RuntimeError('unreachable');
      return out;
    });
  return trap;
}

const stopped = (e) => e instanceof FennecError && e.message === 'the module stopped (unreachable): nothing more runs on its databases; open the database again';

/** The bytes of `name` and of the copy beside it, as they stand. */
const held = (dir, name) => [dir.bytes(name).slice(), dir.bytes(`${name}~`).slice()];

/** A database kept in `name` holding one row, `a`, whose module then trapped on a second. */
async function trapped(dir, name) {
  const trap = trapping();
  const db = await openWrapped(trap.wrap);
  const file = await openFile(db, name, { dir });
  db.run('create collection docs (title text)');
  db.run('put docs {title: "a"}');
  trap.on = true;
  assert.throws(() => db.run('put docs {title: "b"}'), stopped);
  return { db, file };
}

// After a trap nothing enters the module again, and a close that did --
// its flush, its journal's call -- threw "the module stopped" in the
// place of letting the file go: handles left open refused the reopen the
// error asks for, in the same worker, as "open elsewhere".
test('a file is let go of when the module stopped, and opens again', { skip }, async () => {
  const dir = fakeDir();
  const { file } = await trapped(dir, 't.fennec');
  const before = held(dir, 't.fennec');
  file.close();
  assert.equal(dir.files.get('t.fennec').open, false, 'the file let go of');
  assert.equal(dir.files.get('t.fennec~').open, false, 'the copy beside it let go of');
  // Opened again in this worker, as the error says: what was flushed
  // before the trap, and not the statement it stopped.
  const again = await open();
  await openFile(again, 't.fennec', { dir });
  assert.deepEqual(titles(again), ['a']);
  assert.deepEqual(held(dir, 't.fennec'), before, 'nothing written over');
});

// What the error and the page say after a trap -- the database opened
// again, then its file -- with no close of the file first: the name was
// held by the database that stopped, and the open was refused at once as
// "open elsewhere (another worker or tab)".
test('after a trap the file opens again in the same worker with no close first', { skip }, async () => {
  const dir = fakeDir();
  const { db, file } = await trapped(dir, 'r.fennec');
  const before = held(dir, 'r.fennec');
  const again = await open();
  const kept = await openFile(again, 'r.fennec', { dir });
  assert.deepEqual(titles(again), ['a'], 'what was flushed before the trap');
  assert.deepEqual(held(dir, 'r.fennec'), before, 'nothing written over');
  // The stopped database's own closes, made late, let go of nothing the
  // new one holds.
  file.close();
  db.close();
  again.run('put docs {title: "c"}');
  assert.ok(dir.bytes('r.fennec').length > before[0].length, 'the new database writes its file');
  kept.close();
  const { db: last } = await reopen(dir, 'r.fennec');
  assert.deepEqual(titles(last), ['a', 'c']);
});

// `close` after a trap threw "the module stopped" and kept the name: the
// file it kept, and both of its handles, held.
test('a database whose module stopped closes, letting its file go', { skip }, async () => {
  const dir = fakeDir();
  const { db } = await trapped(dir, 'd.fennec');
  const before = held(dir, 'd.fennec');
  db.close();
  assert.equal(dir.files.get('d.fennec').open, false, 'the file let go of');
  assert.equal(dir.files.get('d.fennec~').open, false, 'the copy beside it let go of');
  assert.deepEqual(held(dir, 'd.fennec'), before, 'nothing written over');
  const again = await open();
  await openFile(again, 'd.fennec', { dir });
  assert.deepEqual(titles(again), ['a']);
});

// A name kept by a database of this worker that is still running is not
// "open elsewhere (another worker or tab)": the refusal says where.
test('a file another database of this worker keeps is refused, naming it', { skip }, async () => {
  const dir = fakeDir();
  const a = await open();
  const kept = await openFile(a, 'h.fennec', { dir });
  a.run('create collection docs (title text)');
  a.run('put docs {title: "a"}');
  const before = held(dir, 'h.fennec');
  await assert.rejects(
    openFile(await open(), 'h.fennec', { dir }),
    (e) =>
      e instanceof FennecError &&
      e.message === 'h.fennec is kept by another database of this worker: one database at a time writes a file; close that one, or its file, first',
  );
  assert.deepEqual(held(dir, 'h.fennec'), before, 'nothing written over');
  a.run('put docs {title: "b"}');
  assert.ok(dir.bytes('h.fennec').length > before[0].length, 'the first still writes its file');
  kept.close();
});

// A close met on the way out of a failed open -- its flush trapping here
// -- threw in the place of the refusal that brought it there: the
// schema's differences were never told.
test("a schema refused at openFile is the error, whatever the file's close throws", { skip }, async () => {
  const dir = fakeDir();
  const v1 = await open();
  const file = await openFile(v1, 's.fennec', { dir });
  v1.run('create collection notes (title text required)');
  v1.run('put notes {title: "a"}');
  file.close();
  const before = held(dir, 's.fennec');
  const db = await openWrapped((x) =>
    swapped(x, 'fennec_drain', () => {
      throw new WebAssembly.RuntimeError('unreachable');
    }),
  );
  await assert.rejects(
    openFile(db, 's.fennec', { dir, schema: 'create collection notes (name text)' }),
    (e) => e instanceof FennecError && /`notes.title` is in the database and not in the code/.test(e.message) && e.refusals?.length > 0,
  );
  assert.equal(dir.files.get('s.fennec').open, false, 'the file let go of');
  assert.equal(dir.files.get('s.fennec~').open, false, 'the copy beside it let go of');
  assert.deepEqual(held(dir, 's.fennec'), before, 'nothing written over');
});

// The trial of a copy beside the file closes its database whatever the
// load did; a close that trapped after a load refused for want of room
// put "the module stopped" where the room was named.
test("a copy that cannot be tried is named for why, whatever the trial's close throws", { skip }, async () => {
  const dir = fakeDir();
  const before = await open();
  before.run('create collection docs (title text)');
  dir.put('k.fennec', before.snapshot());
  before.run('put docs {title: "b"}');
  const copy = before.snapshot();
  dir.put('k.fennec~', copy);
  const db = await openWrapped((x) => ({
    ...swapped(x, 'fennec_close', () => {
      throw new WebAssembly.RuntimeError('unreachable');
    }),
    fennec_alloc: (len) => (len === copy.length ? 0 : x.fennec_alloc(len)),
  }));
  await assert.rejects(
    openFile(db, 'k.fennec', { dir }),
    (e) => e instanceof FennecError && e.message.startsWith(`k.fennec~, the copy a rewrite of k.fennec left beside it, could not be tried (no room for an image of ${copy.length} bytes): `),
  );
  assert.deepEqual(dir.bytes('k.fennec~'), copy, 'the copy kept');
  assert.equal(dir.files.get('k.fennec').open, false);
  assert.equal(dir.files.get('k.fennec~').open, false);
});

// The copy beside the file may be the one whole database left: one the
// module cannot try -- no room for it -- is kept, and the refusal names
// it, where it named neither the copy nor what to do with it.
test('a copy beside the file that cannot be tried is kept, and named', { skip }, async () => {
  const dir = fakeDir();
  const before = await open();
  before.run('create collection docs (title text)');
  before.run('put docs {title: "a"}');
  dir.put('c.fennec', before.snapshot());
  before.run('put docs {title: "b"}');
  const copy = before.snapshot();
  dir.put('c.fennec~', copy);
  const db = await openWrapped((x) => ({ ...x, fennec_alloc: (len) => (len === copy.length ? 0 : x.fennec_alloc(len)) }));
  await assert.rejects(
    openFile(db, 'c.fennec', { dir }),
    (e) =>
      e instanceof FennecError &&
      e.message ===
        `c.fennec~, the copy a rewrite of c.fennec left beside it, could not be tried (no room for an image of ${copy.length} bytes): ` +
          "it is kept, since it may hold the database's last writes; save its bytes and open them where there is room, then remove it",
  );
  assert.deepEqual(dir.bytes('c.fennec~'), copy, 'the copy kept');
  assert.equal(dir.files.get('c.fennec').open, false);
  assert.equal(dir.files.get('c.fennec~').open, false);
  // With room, the copy is taken: it holds every write.
  const { db: again } = await reopen(dir, 'c.fennec');
  assert.deepEqual(titles(again), ['a', 'b']);
});

/** `dir` as the main thread sees it: no synchronous access. */
function noSync(dir) {
  return {
    async getFileHandle(name, opts) {
      const { createSyncAccessHandle, ...rest } = await dir.getFileHandle(name, opts);
      return rest;
    },
  };
}

// ------------------------------------------------------------ with a server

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
const cli = await binary('fennec');
needs(['fennec-server', bin, 'cargo build'], ['fennec', cli, 'cargo build']);

// A test that fails or times out never reaches its kill; the server would
// hold the test runner open. Live ones are killed for certain at exit.
const alive = new Set();
process.on('exit', () => {
  for (const p of alive) p.kill('SIGKILL');
});

/** `fennec-server --http` over `file`; reads the address off stderr. */
async function serve(file) {
  const proc = spawn(bin, ['--http', '127.0.0.1:0', '--sync', 'always', '--file', file], {
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  alive.add(proc);
  const url = await new Promise((res, rej) => {
    let buf = '';
    const timer = setTimeout(() => rej(new Error(`server did not start: ${buf}`)), 10000);
    proc.stderr.on('data', (d) => {
      buf += d;
      const m = buf.match(/fennec-http \S+ listening on: (http:\/\/\S+)\s+\[[^\]]*\]/);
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
  const kill = () =>
    new Promise((res) => {
      alive.delete(proc);
      if (proc.exitCode !== null || proc.signalCode !== null) return res();
      proc.on('exit', res);
      proc.kill('SIGKILL');
    });
  return { run, kill };
}

test("a page's file opens in fennec-server, and a server's file in a page", { skip: skip || (!bin && 'no fennec-server binary (cargo build)') }, async () => {
  const tmp = await mkdtemp(join(tmpdir(), 'fennec-file-'));
  try {
    const dir = fakeDir();
    const db = await open();
    const file = await openFile(db, 'm.fennec', { dir });
    db.run('create collection docs (title text @hash, embed vector<3> @hnsw(cosine))');
    db.run('put docs [{title: "a", embed: [1, 0, 0]}, {title: "b", embed: [0, 1, 0]}]');
    db.run('set docs {title: "c"} where title = "b"');
    const path = join(tmp, 'm.fennec');
    await writeFile(path, file.bytes());
    if (cli) {
      const { stdout } = await promisify(execFile)(cli, [path, '-c', 'get docs select title order title']);
      assert.match(stdout, /^title\n-----\na\nc\n\(2 rows/, 'the command line reads it');
    }

    const server = await serve(path);
    try {
      const got = await server.run('get docs select title order title');
      assert.deepEqual(got.map((r) => r.title), ['a', 'c']);
      // Killed with its writes in the tail: what a page gets from a server.
      await server.run('put docs {title: "d", embed: [0, 0, 1]}');
    } finally {
      await server.kill();
    }

    const back = fakeDir();
    back.put('n.fennec', await readFile(path));
    const page = await open();
    await openFile(page, 'n.fennec', { dir: back });
    assert.deepEqual(titles(page), ['a', 'c', 'd']);
    const near = page.rows('get docs near embed $1 limit 1 select title', [[0, 0, 1]]);
    assert.equal(near[0].title, 'd');
    page.run('put docs {title: "e", embed: [1, 1, 0]}');
    assert.deepEqual(titles((await reopen(back, 'n.fennec')).db), ['a', 'c', 'd', 'e']);
  } finally {
    await rm(tmp, { recursive: true, force: true });
  }
});

// In the worker that keeps the file, live queries are the page's own: the
// file loading runs them, and every write after, appended, runs them again.
test('openFile runs the live queries, at the load and at each write', { skip }, async () => {
  const dir = fakeDir();
  const first = await open();
  await openFile(first, 'live.fennec', { dir });
  first.run('create collection docs (title text @hash)');
  first.run('put docs {title: "a"}');

  dir.restart();
  const db = await open();
  const seen = [];
  db.live('get docs select title order title', (rows) => seen.push(rows.map((r) => r.title)), {
    collections: ['docs'],
    onError: () => seen.push('none yet'),
  });
  await new Promise((r) => setTimeout(r, 0));
  const file = await openFile(db, 'live.fennec', { dir });
  await new Promise((r) => setTimeout(r, 0));
  db.run('put docs {title: "b"}');
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(seen, ['none yet', ['a'], ['a', 'b']]);
  assert.equal(file.size, dir.bytes('live.fennec').length);
});

// A replica whose database is kept in a file keeps its sync there too: the
// cursors, the writes the server has not answered and their keys.
test('a replica kept in a file sends, opened again, the writes it had not', { skip }, async () => {
  const dir = fakeDir();
  const posts = [];
  const schema = [{ name: 'tasks', fields: [{ name: 'key', type: 'text', index: 'hash' }, { name: 'title', type: 'text' }] }];
  const fetch = (url, init = {}) => {
    if (init.headers?.accept === 'text/event-stream') {
      const seed = 'event: seed\ndata: {"seq":3,"rows":[{"id":1,"key":"a","title":"one"}]}\n\n';
      const body = new ReadableStream({
        start(c) {
          c.enqueue(new TextEncoder().encode(seed));
          init.signal?.addEventListener('abort', () => c.error(new DOMException('aborted', 'AbortError')));
        },
      });
      return Promise.resolve(new Response(body));
    }
    if (init.method !== 'POST') return Promise.resolve(new Response(JSON.stringify(schema)));
    posts.push(init.headers['idempotency-key']);
    return Promise.resolve(new Response('{"affected":1}', { headers: { 'fennec-seq': '4' } }));
  };
  const opts = { url: 'http://server', leader: false, shapes: [{ collection: 'tasks', key: 'key' }], fetch };
  const db = await open();
  const file = await openFile(db, 'replica.fennec', { dir });
  const first = await sync({ ...opts, local: db });
  await first.ready();
  first.setOnline(false);
  first.from('tasks').insert({ title: 'kept' }).catch(() => {});
  const key = db.rows('get _sync_queue select key')[0].key;
  first.close();
  file.close();
  assert.deepEqual(posts, [], 'offline: nothing sent');

  const { db: again } = await reopen(dir, 'replica.fennec');
  const second = await sync({ ...opts, local: again });
  assert.ok(await second.from('tasks').where('title', 'kept').first(), 'its row came back with it');
  await second.pushed();
  assert.deepEqual(posts, [key], 'sent once it opened, under the key it was made with');
  assert.equal(second.status()[0].cursor, 3, 'and went on from its cursor');
  second.close();
});

// Each statement is in the file as it lands, and a page may end between any two
// of them. The write an answer settles leaves the queue last: gone first, the
// row it had made under a temporary id was no write's any more, and stood for
// good. Of a write being made that row's record comes last, and the row goes
// without it.
test('a replica in a file whose page ends at any write of an answer, or of a write it queues, ends as its server does', { skip }, async (t) => {
  const schema = [{ name: 'notes', fields: [{ name: 'key', type: 'text', index: 'hash' }, { name: 'owner', type: 'text' }] }];
  const anns = (id) => ({ id, key: `k${id}`, owner: 'ann' });
  const until = async (is, what) => {
    for (const by = Date.now() + 5000; !is(); ) {
      assert.ok(Date.now() < by, `never happened: ${what}`);
      await new Promise((r) => setTimeout(r));
    }
  };
  /** A page over `local`, the script its server: it answers a write of it, and sends an event down its stream. */
  const page = async (local) => {
    const sent = [];
    let stream;
    const fetch = async (url, init = {}) => {
      const closed = () => new Promise((_, no) => init.signal.addEventListener('abort', () => no(init.signal.reason)));
      if (init.method === 'POST') return Promise.race([new Promise((r) => sent.push(r)), closed()]);
      if (!String(url).includes('/changes')) return new Response(JSON.stringify(schema));
      const start = (c) => {
        stream = c;
        closed().catch((e) => c.error(e));
      };
      return new Response(new ReadableStream({ start }));
    };
    const db = await sync({ url: 'http://server', local, leader: false, shapes: [{ collection: 'notes', key: 'key', where: { owner: 'ann' } }], fetch });
    t.after(() => db.close());
    const tell = async (event, data) => {
      await until(() => stream, 'its stream opened');
      stream.enqueue(new TextEncoder().encode(`event: ${event}\ndata: ${JSON.stringify(data)}\n\n`));
      await until(() => db.status()[0].cursor === data.seq, `the ${event} taken in`);
    };
    const answer = async () => {
      await until(() => sent.length, 'a write sent');
      sent.shift()(new Response('{"affected":1}', { headers: { 'fennec-seq': '4' } }));
      await until(() => db.status()[0].pending === 0, 'its answer taken in');
    };
    return { db, tell, answer };
  };
  for (const ends of ['made', 'answered']) {
    const stood = new Set();
    // A statement is a write and a flush.
    for (let k = 0; k < 8; k++) {
      const dir = fakeDir();
      const local = await open();
      await openFile(local, 'r.fennec', { dir });
      const first = await page(local);
      await first.tell('seed', { seq: 3, rows: [anns(1)] });
      if (ends === 'made') dir.crashAfter(k);
      // Of bob's, which the shape does not hold: no change ever names it. Made
      // and queued by the time it returns.
      first.db.from('notes').insert({ key: 'x', owner: 'bob' }).catch(() => {});
      if (ends === 'answered') {
        dir.crashAfter(k);
        await first.answer();
      }
      first.db.close();
      const { db: again } = await reopen(dir, 'r.fennec');
      const queued = again.rows('get _sync_queue').length;
      stood.add(`${queued} queued, ${again.rows('get _sync_temps').map((t) => (t.op ? 'its row waits' : 'its row answered')).join() || 'no row kept'}`);
      // Ended before the write was queued, there is none.
      if (ends === 'made' && !queued) continue;
      const second = await page(again);
      if (queued) await second.answer();
      await second.tell('change', { seq: 5, puts: [anns(2)], dels: [] });
      assert.deepEqual(await second.db.from('notes').order('id').rows(), [anns(1), anns(2)], `${ends}, ended after ${k} steps: ${[...stood].at(-1)}`);
    }
    const at = { made: ['0 queued, no row kept', '1 queued, no row kept', '1 queued, its row waits'], answered: ['1 queued, its row waits', '1 queued, its row answered', '0 queued, its row answered'] };
    assert.deepEqual([...stood], at[ends], 'ended at each');
  }
});
