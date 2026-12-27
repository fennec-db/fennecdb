// persist and restore: `npm test` here. Against stand-ins for a Durable
// Object's storage (fakes.js) that hold to its limits and can be made to
// fail part way: a SQLite-backed object's `sql` over node:sqlite, and a
// key-value backed object's values. Needs web/fennec.wasm (make wasm), and
// skips without it.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { checkpoint, copyTo, due, maintain, persist, release, restore, schedule, takeFrom, PIECE, ROW } from './index.js';
import { Bucket, Rows, Values } from './fakes.js';

const wasm = await readFile(new URL('../../web/fennec.wasm', import.meta.url)).catch(() => null);
const skip = wasm ? false : 'no web/fennec.wasm (make wasm)';
const { Fennec } = await import('../../web/fennec.js');
const sqlite = await import('node:sqlite').catch(() => null);

/** Each storage a test runs over: `sql` skipped where node:sqlite is missing. */
const kinds = {
  sql: { make: () => new Rows(sqlite.DatabaseSync), skip: skip || (!sqlite && 'no node:sqlite') },
  values: { make: () => new Values(), skip },
};

/** `name` over each kind of storage. */
function each(name, fn) {
  for (const [kind, { make, skip }] of Object.entries(kinds)) test(`${name} (${kind})`, { skip }, () => fn(make, kind));
}

async function open() {
  return Fennec.open(wasm);
}

/** A turn of the event loop. */
const turn = () => new Promise(setImmediate);

/** Every row of `t`, as the database answers them. */
const rows = (db) => db.rows('get t select n, s, e order n');

/** A database restored from `storage`, as an object woken would have it. */
async function back(storage, options) {
  const db = await open();
  assert.equal(await restore(db, storage, options), true);
  return db;
}

const many = (n, from, s, len = 150) =>
  `put t [${Array.from({ length: n }, (_, i) => `{n: ${from + i}, s: "${s.repeat(len)}", e: [${[i, 1, 0, 0, 0, 0, 0, 0]}]}`).join(', ')}]`;

each('a database comes back as it was kept', async (make) => {
  const storage = make();
  const db = await open();
  assert.equal(await restore(db, storage), false);
  db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  // An image of many pieces, then writes appended after it.
  const big = Array.from({ length: 3000 }, (_, i) => `{n: ${i}, s: "${'x'.repeat(100)}", e: [${[1, i, 2, 3, 4, 5, 6, 7]}]}`);
  db.run(`put t [${big.join(', ')}]`);
  assert.ok((await persist(db, storage)) > 2 * PIECE);
  for (let i = 0; i < 20; i++) {
    db.run(`put t {n: ${3000 + i}, s: "late", e: [0, 1, ${i}, 0, 0, 0, 0, 1]}`);
    db.run(`set t {s: "changed"} where n = ${i}`);
    assert.ok((await persist(db, storage)) > 0);
  }
  assert.equal(await persist(db, storage), 0, 'nothing written, nothing stored');

  const again = await back(storage);
  assert.deepEqual(rows(again), rows(db));
  assert.deepEqual(
    again.rows('get t select n near e [0, 1, 7, 0, 0, 0, 0, 1] limit 1'),
    db.rows('get t select n near e [0, 1, 7, 0, 0, 0, 0, 1] limit 1'),
  );
  // And it goes on from there: a write after the restore is kept too.
  again.run('put t {n: -1, s: "after", e: [1, 1, 1, 1, 1, 1, 1, 1]}');
  await persist(again, storage);
  assert.deepEqual(rows(await back(storage)), rows(again));
});

// Passed over, each kept the database under the default key, over the one
// there, or in pieces no restore reads.
each('options nobody reads are refused before anything is stored', async (make) => {
  const storage = make();
  const kept = await open();
  kept.run('create collection t (n int, s text, e vector<8>)');
  kept.run(many(3, 0, 'a'));
  await persist(kept, storage);
  const before = storage.rows;
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(5, 100, 'b'));
  const names = 'fennecdb: the options are `key`, `piece`, `min`, `every`, `quiet`, `grace`, `sweep` and `rebuild`, not';
  const calls = { persist, checkpoint, restore, due, schedule, maintain };
  for (const [name, call] of Object.entries(calls)) {
    const refused = (options, message) =>
      assert.rejects(async () => call(db, storage, options), { message }, `${name}: ${JSON.stringify(options)}`);
    await refused({ name: 'b' }, `${names} \`name\``);
    await refused({ Key: 'mine' }, `${names} \`Key\``);
    await refused('mine', 'fennecdb: the options are an object, { key: \'mine\' }: "mine"');
    await refused(null, "fennecdb: the options are an object, { key: 'mine' }: null");
    for (const [v, what] of [[new Map([['key', 'b']]), 'Map'], [Promise.resolve({ key: 'b' }), 'Promise'], [() => ({ key: 'b' }), 'function'], [['b'], 'list']]) {
      await refused(v, `fennecdb: the options are an object, { key: 'mine' }: a ${what}`);
    }
    for (const [piece, said] of [['x', '"x"'], [NaN, 'NaN'], [0, '0'], [-5, '-5'], [1.5, '1.5']]) {
      await refused({ piece }, `fennecdb: piece is a whole number of bytes from 1: ${said}`);
    }
  }
  assert.equal(storage.rows, before, 'nothing stored');
  assert.deepEqual(rows(await back(storage)), rows(kept));

  // One set for every call, a name left undefined among it, and pieces of a size.
  const options = { key: 'mine', piece: 1000, min: 1, every: 1000, quiet: 10, grace: 0, sweep: 10, rebuild: 0, name: undefined };
  await persist(db, storage, options);
  db.run(many(5, 200, 'c'));
  await checkpoint(db, storage, options);
  assert.equal(due(db, storage, options), null);
  assert.equal(await schedule(db, storage, options), null);
  assert.equal((await maintain(db, storage, options)).swept, 0);
  assert.deepEqual(rows(await back(storage, options)), rows(db));
  assert.deepEqual(rows(await back(storage)), rows(kept));
  // An instance of a class of the app's, holding its options, is one too.
  await persist(db, storage, new (class { key = 'theirs'; })());
  assert.deepEqual(rows(await back(storage, Object.assign(Object.create(null), { key: 'theirs' }))), rows(db));
});

each('a write is one row, and a new image its rows', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(20000, 0, 'z'));
  let before = storage.rows;
  const image = await persist(db, storage);
  // The image's rows, and on a SQLite-backed object the table, made in two.
  const pieces = Math.ceil(image / (kind === 'sql' ? ROW : PIECE));
  if (kind === 'sql') assert.equal(storage.rows - before, pieces + 2);
  else assert.ok(storage.rows - before >= pieces + 1, `${storage.rows - before} rows for ${pieces} pieces`);
  before = storage.rows;
  db.run('put t {n: -1, s: "one", e: [1, 0, 0, 0, 0, 0, 0, 0]}');
  await persist(db, storage);
  // The write's row; a record naming it beside, as values.
  assert.equal(storage.rows - before, kind === 'sql' ? 1 : 2);
});

/** How many rows or values hold the database, and how many an opening reads. */
async function opening(storage, kind, db) {
  const [t] = kind === 'sql' ? storage.tables() : [];
  const kept = kind === 'sql' ? storage.db.prepare(`SELECT count(*) AS n FROM "${t}"`).get().n : storage.map.size;
  const before = storage.reads;
  const again = await back(storage);
  const read = storage.reads - before;
  assert.deepEqual(rows(again), rows(db));
  return [kept, read];
}

// A row read is billed, a thousandth of one written: read once for how much
// there is to load and once to load it, 6 822 rows were 13 646 an opening.
each('an opening reads each row once', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(300, 0, 'a'));
  const piece = 4096;
  await persist(db, storage, { piece });
  // Beside them, the names of the tables and the last two rows, which say
  // where the bytes end; the record of a generation is a value itself.
  const once = async (what) => {
    const [kept, read] = await opening(storage, kind, db);
    assert.equal(read, kept + (kind === 'sql' ? 1 + Math.min(kept, 2) : 0), what);
    return kept;
  };
  assert.ok((await once('an image')) > 5);
  for (let i = 0; i < 30; i++) {
    db.run(many(1, 300 + i, 'b'));
    await persist(db, storage, { piece });
  }
  assert.ok((await once('and writes after it')) > 30);
  // Writes of a flush cut over several rows.
  db.run(many(60, 400, 'c'));
  await persist(db, storage, { piece });
  await once('one flush over several');
  // A `compact`'s image, the writes after it in the same flush.
  db.run('del t where n < 50; compact');
  db.run(many(1, 500, 'd'));
  await persist(db, storage, { piece });
  await once("a compact's image");
  db.run(many(1, 501, 'e'));
  await persist(db, storage, { piece });
  assert.ok((await checkpoint(db, storage, { min: 1 })) > 0);
  assert.equal(await once('one row alone'), kind === 'sql' ? 1 : 2);
  // And an empty database.
  const empty = make();
  await persist(await open(), empty);
  const before = empty.reads;
  assert.equal(await restore(await open(), empty), true);
  assert.equal(empty.reads - before, kind === 'sql' ? 3 : 2);
});

// A version before this one gave its rows the next number, 1, 2, 3, where
// this one's say where their bytes end: both are read, whichever wrote last,
// as a deploy goes forward, is rolled back, and goes forward again.
test('a table of an earlier version opens, and one it wrote on after this', { skip: kinds.sql.skip }, async () => {
  const storage = kinds.sql.make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(300, 0, 'a'));
  await persist(db, storage, { piece: 4096 });
  for (let i = 0; i < 4; i++) {
    db.run(many(1, 300 + i, 'b'));
    await persist(db, storage);
  }
  const [t] = storage.tables().map((n) => `"${n}"`);
  const ids = () => storage.db.prepare(`SELECT id, length(data) AS size FROM ${t} ORDER BY id`).all().map((r) => [r.id, r.size]);
  let end = 0;
  assert.deepEqual(ids().map(([id]) => id), ids().map(([, size]) => (end += size)), 'where each ends');
  /** The rows as the earlier version numbered them. */
  const all = storage.db.prepare(`SELECT image, data FROM ${t} ORDER BY id`).all();
  storage.db.exec(`DELETE FROM ${t}`);
  const earlier = (image, data) => storage.db.prepare(`INSERT INTO ${t} (image, data) VALUES (?, ?)`).run(image, data);
  for (const r of all) earlier(r.image, r.data);
  assert.deepEqual(ids().map(([id]) => id), all.map((_, i) => i + 1));
  // Summed, then read: each row twice, as that version did.
  let [kept, read] = await opening(storage, 'sql', db);
  assert.equal(read, 2 * kept + 3);

  // This version writes after them: one row of its own is not enough to say
  // where the bytes end, the row before it numbered by the other; two are.
  let now = await back(storage);
  for (const [i, times] of [[0, 2], [1, 1]]) {
    now.run(many(1, 400 + i, 'c'));
    await persist(now, storage);
    [kept, read] = await opening(storage, 'sql', now);
    assert.equal(read, times * kept + 3, `${i + 1} written after them`);
  }
  // Rolled back: the earlier version restores it and writes on.
  for (let i = 0; i < 3; i++) {
    now.run(many(1, 500 + i, 'd'));
    earlier(0, now.drain().bytes);
    [kept, read] = await opening(storage, 'sql', now);
    assert.equal(read, 2 * kept + 3, 'summed again');
  }
  // And forward again, on to an image, which starts anew.
  now = await back(storage);
  now.run(many(1, 600, 'e'));
  await persist(now, storage);
  assert.deepEqual(rows(await back(storage)), rows(now));
  await checkpoint(now, storage, { min: 1 });
  now.run(many(1, 601, 'f'));
  await persist(now, storage);
  [kept, read] = await opening(storage, 'sql', now);
  assert.deepEqual([kept, read], [2, 5]);
});

// Its rows numbered 1, 2, 3, the last id was one past the row before, which
// a last row of one byte ends as well: taken for where the bytes end, a
// database of 4 rows of 2 MB and that one was read as 5 bytes, and never
// opened again.
test("a table of an earlier version whose last row is one byte opens", { skip: kinds.sql.skip }, async () => {
  for (const [written, of] of [[0, 'an image'], [1, 'a write']]) {
    const storage = kinds.sql.make();
    const db = await open();
    db.run('create collection t (n int, s text, e vector<8>)');
    db.run(many(30, 0, 'a'));
    await persist(db, storage);
    for (let i = 0; i < written; i++) {
      db.run(many(1, 100 + i, 'b'));
      await persist(db, storage);
    }
    const [t] = storage.tables().map((n) => `"${n}"`);
    const all = storage.db.prepare(`SELECT image, data FROM ${t} ORDER BY id`).all();
    storage.db.exec(`DELETE FROM ${t}`);
    const earlier = (image, data) => storage.db.prepare(`INSERT INTO ${t} (image, data) VALUES (?, ?)`).run(image, data);
    for (const [i, { image, data }] of all.entries()) {
      if (i < all.length - 1) earlier(image, data);
      else for (const part of [data.subarray(0, -1), data.subarray(-1)]) earlier(image, part);
    }
    const again = await back(storage);
    assert.deepEqual(rows(again), rows(db), of);
    // And a write after it goes on from there.
    again.run(many(1, 200, 'c'));
    await persist(again, storage);
    assert.deepEqual(rows(await back(storage)), rows(again), of);
  }
});

each('writes that land while a flush is on its way share the next', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(100, 0, 'a'));
  await persist(db, storage);
  // Its flush let go of, as a request's answer would be by the next.
  await new Promise(setImmediate);
  const before = storage.rows;
  // As requests a Durable Object takes in while one waits: each its
  // statement, then `persist`, none waited for before the next.
  const waits = [];
  for (let i = 0; i < 32; i++) {
    db.run(`put t {n: ${1000 + i}, s: "g", e: [0, 1, 0, 0, 0, 0, 0, 0]}`);
    waits.push(persist(db, storage));
  }
  // A read among them waits for the writes it may have read.
  let read = false;
  const reading = persist(db, storage).then((n) => (read = n === 0));
  const wrote = await Promise.all(waits);
  await reading;
  assert.ok(read, 'the read resolved to 0, after the writes');
  assert.ok(wrote.every((n) => n > 0));
  // The first went out at once, and the 31 after it in one flush.
  assert.equal(storage.rows - before, kind === 'sql' ? 2 : 4, 'two flushes for the 32 writes');
  assert.deepEqual(rows(await back(storage)), rows(db));
});

each('a new image lets the one before go', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(200, 0, 'a'));
  await persist(db, storage);
  const first = kind === 'sql' ? storage.tables() : (await storage.get('fennec:meta')).gen;
  // Writes past half the image, and past 64 KiB, fold into a new one.
  for (let i = 0; i < 20; i++) {
    db.run(many(20, 1000 + 20 * i, 'y', 300));
    await persist(db, storage);
  }
  if (kind === 'sql') {
    const tables = storage.tables();
    assert.equal(tables.length, 1, 'one generation kept');
    assert.notDeepEqual(tables, first);
  } else {
    const gen = (await storage.get('fennec:meta')).gen;
    assert.ok(gen > first);
    const gens = new Set([...storage.map.keys()].filter((k) => k !== 'fennec:meta').map((k) => k.split(':')[1]));
    assert.deepEqual([...gens], [String(gen)], 'only the last generation is kept');
  }
  assert.deepEqual(rows(await back(storage)), rows(db));
});

each('storage that fails part way keeps the last whole database', async (make, kind) => {
  // A row appended after the image, rows enough to have a new image of
  // several rows or pieces written, and a compact's image: stopped after
  // every number of operations each takes.
  const [base, more] = kind === 'sql' ? [12000, 9000] : [2000, 1500];
  const writes = {
    append: ['put t {n: -5, s: "lost?", e: [1, 1, 1, 1, 1, 1, 1, 1]}'],
    image: [many(more, base, 'w')],
    compact: ['del t where n < 500', 'compact'],
  };
  let failed = 0;
  for (const [what, sqls] of Object.entries(writes)) {
    for (let failAfter = 0; failAfter < 12; failAfter++) {
      const storage = make();
      const count = () => (kind === 'sql' ? storage.ops : storage.puts);
      const db = await open();
      db.run('create collection t (n int, s text, e vector<8>)');
      db.run(many(base, 0, 'z'));
      await persist(db, storage);
      const whole = rows(db);
      for (const sql of sqls) db.run(sql);
      storage.failAfter = count() + failAfter;
      const wrote = await persist(db, storage).then(() => true, () => false);
      storage.failAfter = Infinity;
      failed += !wrote;
      const again = await back(storage);
      assert.deepEqual(rows(again), wrote ? rows(db) : whole, `${what}, failing after ${failAfter}`);
      if (!wrote) {
        // The database that failed holds writes its storage does not, and
        // stores nothing more: a new one is restored instead.
        await assert.rejects(persist(db, storage), /open it again and restore/);
        await assert.rejects(checkpoint(db, storage), /open it again and restore/);
      }
      // The database restored goes on from what storage holds.
      again.run('put t {n: -7, s: "then", e: [0, 0, 0, 0, 0, 0, 0, 1]}');
      await persist(again, storage);
      assert.deepEqual(rows(await back(storage)), rows(again), `${what}, after ${failAfter}, then again`);
    }
  }
  assert.ok(failed >= 12, `only ${failed} writes were cut short`);
});

each('a flush that fails fails every write it carried', async (make, kind) => {
  const storage = make();
  const count = () => (kind === 'sql' ? storage.ops : storage.puts);
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(100, 0, 'a'));
  await persist(db, storage);
  await new Promise(setImmediate);
  const whole = rows(db);
  // The first goes out at once and is kept; the eight landing while it is
  // on its way go out together, and storage stops under them: one
  // operation more is the rest of the first flush, a record or a commit.
  db.run('put t {n: -1, s: "first", e: [1, 0, 0, 0, 0, 0, 0, 0]}');
  const first = persist(db, storage);
  const kept = rows(db);
  storage.failAfter = count() + (kind === 'sql' ? 0 : 1);
  const rest = [];
  for (let i = 0; i < 8; i++) {
    db.run(`put t {n: ${2000 + i}, s: "lost", e: [0, 1, 0, 0, 0, 0, 0, 0]}`);
    rest.push(persist(db, storage).then(() => 'stored', () => 'refused'));
  }
  assert.ok((await first) > 0);
  assert.deepEqual(await Promise.all(rest), Array(8).fill('refused'));
  storage.failAfter = Infinity;
  assert.notDeepEqual(kept, whole);
  assert.deepEqual(rows(await back(storage)), kept);
  await assert.rejects(persist(db, storage), /open it again and restore/);
});

// Past the commit the writes may be kept, and before it they are not: only
// the library knows which side of it an error came from. Read off a `sync`
// that failed, a module that stopped between the two, or a storage handed
// over unwatched, had a write told as not kept, sent again and made twice.
each('an error says where the writes may be kept all the same', async (make, kind) => {
  const failed = async (db, storage) => {
    const [one, behind] = [persist(db, storage), (db.run(many(1, 901, 'z')), persist(db, storage))];
    const e = await one.then(() => assert.fail('stored'), (e) => e);
    const later = [await behind.catch((e) => e), await persist(db, storage).catch((e) => e)];
    const stored = await (await back(storage)).rows('get t where n = 900 count')[0].count;
    return { e, later, stored };
  };
  const begun = async () => {
    const storage = make();
    const db = await open();
    db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
    db.run(many(200, 0, 'a'));
    await persist(db, storage);
    return [storage, db];
  };
  for (const image of [false, true]) {
    // The sync fails, the writes committed.
    let [storage, db] = await begun();
    db.run(many(image ? 400 : 1, 900, 'b'));
    const { sync } = storage;
    storage.sync = async () => {
      storage.sync = sync;
      throw new Error('the disk went away');
    };
    let { e, later, stored } = await failed(db, storage);
    assert.deepEqual([e.message, e.outcome, stored], ['the disk went away', 'unknown', 1]);
    // Behind it nothing was handed over, and what came of the first is named.
    for (const l of later) assert.deepEqual([l.outcome, l.cause.outcome], [undefined, 'unknown']);

    // The commit does.
    [storage, db] = await begun();
    db.run(many(image ? 400 : 1, 900, 'b'));
    if (kind === 'sql') {
      storage.transactionSync = () => {
        delete storage.transactionSync;
        throw new Error('it took nothing');
      };
    } else storage.failAfter = storage.puts;
    const before = failed(db, storage);
    await turn();
    storage.failAfter = Infinity;
    ({ e, stored } = await before);
    assert.deepEqual([e.outcome, stored], [undefined, 0]);
  }

  // The module stops as it makes the image, which reads as one it has no
  // room for: found before the writes are stored, none of them is.
  const [storage, db] = await begun();
  db.run(many(400, 900, 'b'));
  const { stats } = db;
  db.snapshotChunks = function* () {
    db.stats = () => {
      throw new Error('the module stopped');
    };
    throw new Error('the module stopped');
  };
  const { e, stored } = await failed(db, storage);
  assert.deepEqual([e.message, e.outcome, stored], ['the module stopped', undefined, 0]);
  db.stats = stats;
});

each('a checkpoint writes the writes since into a new image', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  db.run(many(500, 0, 'a', 10));
  await persist(db, storage);
  // Nothing since the image: nothing to write.
  let rowsBefore = storage.rows;
  assert.equal(await checkpoint(db, storage), 0);
  assert.equal(storage.rows, rowsBefore);
  db.run('put t {n: 900, s: "b", e: [0, 0, 1, 0, 0, 0, 0, 0]}');
  await persist(db, storage);
  // Under the 64 KiB a checkpoint waits for by default.
  rowsBefore = storage.rows;
  assert.equal(await checkpoint(db, storage), 0);
  assert.equal(storage.rows, rowsBefore);
  const gen = () => (kind === 'sql' ? storage.tables()[0] : storage.get('fennec:meta').then((m) => m.gen));
  const before = await gen();
  assert.ok((await checkpoint(db, storage, { min: 1 })) > 0);
  assert.notEqual(await gen(), before);
  if (kind === 'values') assert.deepEqual((await storage.get('fennec:meta')).log, [0, 0], 'nothing after the new image');
  assert.deepEqual(rows(await back(storage)), rows(db));
  // And writes after it are kept after it.
  db.run('put t {n: 901, s: "c", e: [0, 0, 0, 1, 0, 0, 0, 0]}');
  await persist(db, storage);
  assert.deepEqual(rows(await back(storage)), rows(db));
});

// An image the module has no room to make -- a vector graph's record past
// its memory: `snapshotChunks` throws at its first chunk -- failed the
// flush, the writes it drained nowhere: every request after was refused
// until the object opened the database again. A fold in a request and a
// checkpoint append the writes instead after the generation stored, and
// the next image, the module with room again, holds them all. The first
// image, which nothing stored can be followed by, still fails.
each('an image the module has no room for appends the writes instead, and the object goes on', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  db.run(many(200, 0, 'a'));
  await persist(db, storage);
  const gen = async () => (kind === 'sql' ? storage.tables()[0] : (await storage.get('fennec:meta')).gen);
  const first = await gen();
  let asked = 0;
  db.snapshotChunks = function* () {
    asked++;
    throw new Error("quota: the module's memory has no room for the image: the database stands");
  };
  // Past the fold, in a request.
  db.run(many(400, 200, 'b'));
  assert.ok((await persist(db, storage)) > 0);
  assert.equal(asked, 1, 'the fold asked for an image');
  // And a checkpoint and a maintenance: no image, the writes stored.
  db.run(many(10, 600, 'c'));
  assert.equal(await checkpoint(db, storage, { min: 1 }), 0);
  db.run(many(10, 610, 'c'));
  assert.equal((await maintain(db, storage, { min: 1 })).image, 0);
  assert.equal(asked, 3);
  assert.equal(await gen(), first, 'the generation stored, the writes after it');
  assert.deepEqual(rows(await back(storage)), rows(db));
  // With room again, the next fold writes the image, every write in it.
  delete db.snapshotChunks;
  db.run(many(10, 700, 'd'));
  assert.ok((await checkpoint(db, storage, { min: 1 })) > 0);
  assert.notEqual(await gen(), first);
  assert.deepEqual(rows(await back(storage)), rows(db));
  // A database's first image has nothing stored to follow.
  const fresh = await open();
  fresh.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  fresh.snapshotChunks = function* () {
    throw new Error("quota: the module's memory has no room for the image: the database stands");
  };
  await assert.rejects(persist(fresh, make()), /no room for the image/);
});

// A later chunk the module refuses -- no room for it, or the image found
// cut short at its last -- is thrown as the flush writes the image, out of
// the storage's writes: it failed the flush as a storage error would. The
// SQL transaction rolls back, the pieces put are let go of, and the writes
// the image held follow the generation stored, as at the first chunk.
each('an image whose later chunk the module refuses appends the writes instead', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  db.run(many(200, 0, 'a'));
  await persist(db, storage);
  const gen = async () => (kind === 'sql' ? storage.tables() : (await storage.get('fennec:meta')).gen);
  const first = await gen();
  const real = db.snapshotChunks;
  let asked = 0;
  db.snapshotChunks = function* () {
    asked++;
    const chunks = [...real.call(this)];
    assert.ok(chunks.length > 1, `an image of ${chunks.length} chunk`);
    yield* chunks.slice(0, -1);
    throw new Error("the module's image is cut short");
  };
  // Past the fold, an image of two chunks.
  db.run(many(4000, 200, 'b', 300));
  assert.ok((await persist(db, storage)) > 0);
  assert.equal(asked, 1, 'the fold asked for an image');
  assert.deepEqual(await gen(), first, 'the generation stored, the writes after it');
  if (kind === 'values') assert.equal((await storage.list({ prefix: 'fennec:2:' })).size, 0, 'no piece of the image refused is left');
  assert.deepEqual(rows(await back(storage)), rows(db));
  // With room again, the next image holds every write.
  delete db.snapshotChunks;
  db.run(many(10, 4200, 'd'));
  assert.ok((await checkpoint(db, storage, { min: 1 })) > 0);
  assert.notDeepEqual(await gen(), first);
  assert.deepEqual(rows(await back(storage)), rows(db));
});

/** Cuts the last write `storage` holds 3 bytes short, as a crash part way through it would. */
async function tear(storage, kind) {
  if (kind === 'sql') {
    const t = `"${storage.tables()[0]}"`;
    storage.db.exec(`UPDATE ${t} SET data = substr(data, 1, length(data) - 3) WHERE id = (SELECT max(id) FROM ${t})`);
    return;
  }
  const record = await storage.get('fennec:meta');
  const key = `fennec:${record.gen}:l:${String(record.log[0] - 1).padStart(9, '0')}`;
  const last = await storage.get(key);
  await storage.put(key, last.subarray(0, last.length - 3));
  record.log[1] -= 3;
  await storage.put('fennec:meta', record);
}

// A write a crash cut short is cut off by the restore, and the next flush
// owes an image: a write appended after the torn bytes would be read back
// as the rest of them. The module refusing that image still fails the
// flush, and storage keeps what it held.
each('the image a torn write owes fails the flush where the module refuses it', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  db.run(many(200, 0, 'a'));
  await persist(db, storage);
  const whole = rows(db);
  db.run(many(1, 200, 'b'));
  await persist(db, storage);
  await tear(storage, kind);
  const torn = await back(storage);
  assert.deepEqual(rows(torn), whole, 'the cut write cut off');
  torn.snapshotChunks = function* () {
    throw new Error("quota: the module's memory has no room for the image: the database stands");
  };
  torn.run(many(1, 300, 'c'));
  await assert.rejects(persist(torn, storage), /no room for the image/);
  assert.deepEqual(rows(await back(storage)), whole, 'storage as it was');
});

each('databases under two keys are kept apart', async (make) => {
  const storage = make();
  const a = await open();
  const b = await open();
  for (const [db, n] of [[a, 1], [b, 2]]) {
    db.run('create collection t (n int, s text, e vector<8>)');
    db.run(`put t {n: ${n}, s: "k", e: [1, 0, 0, 0, 0, 0, 0, 0]}`);
  }
  await persist(a, storage, { key: 'alpha' });
  await persist(b, storage, { key: 'beta "quoted"' });
  assert.deepEqual(rows(await back(storage, { key: 'beta "quoted"' })), rows(b));
  assert.deepEqual(rows(await back(storage, { key: 'alpha' })), rows(a));
});

// -------------------------------------------------------------- maintenance

const HOUR = 3_600_000;
const GRACE = 60_000;
const T0 = 1_700_000_000_000;
const iso = (ms) => new Date(ms).toISOString();

/** A database whose clock is `clock.now`, as a test moves it. */
async function at(clock) {
  const db = await open();
  db.now = () => clock.now;
  return db;
}

/** `back` at `clock`: a read leaves out the rows past their time by it. */
async function backAt(storage, clock) {
  const db = await at(clock);
  assert.equal(await restore(db, storage), true);
  return db;
}

/** The generation storage holds: an image written is a new one. */
const generation = async (storage, kind) =>
  kind === 'sql' ? storage.tables().join() : (await storage.get('fennec:meta')).gen;

const expired = (db) => db.rows('get s where expired() count')[0].count;

each('maintain deletes rows past their time, a bounded number a call, and keeps the deletes', async (make, kind) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection s (n int, at timestamp @ttl(1h))');
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run('put s $1', [Array.from({ length: 2500 }, (_, n) => ({ n, at: iso(T0 + n) }))]);
  // No time, no expiry.
  db.run('put s $1', [Array.from({ length: 10 }, (_, n) => ({ n: -1 - n }))]);
  // Rows enough beside them that the sweep leaves the image worth keeping.
  db.run(many(4000, 0, 'a', 200));
  await persist(db, storage);
  const first = await generation(storage, kind);
  // Due once the first row is a minute past its time, and set once.
  assert.equal(due(db, storage), T0 + HOUR + GRACE);
  assert.equal(await schedule(db, storage), T0 + HOUR + GRACE);
  db.run('put s {n: 9999, at: $1}', [iso(T0 + 2 * HOUR)]);
  await persist(db, storage);
  assert.equal(await schedule(db, storage), T0 + HOUR + GRACE, 'a row that expires later moves nothing');
  assert.deepEqual([storage.alarm, storage.alarms], [T0 + HOUR + GRACE, 1]);

  // 2 000 rows a minute past their time, 500 past it by less.
  clock.now = T0 + HOUR + GRACE + 1999;
  const rowsBefore = storage.rows;
  let r = await maintain(db, storage, { sweep: 1500 });
  assert.deepEqual([r.swept, r.more, r.next, r.image], [1500, true, clock.now, 0]);
  // Woken to sweep, it stores the deletes and writes no image.
  assert.equal(storage.rows - rowsBefore, kind === 'sql' ? 1 : 2);
  r = await maintain(db, storage, { sweep: 1500 });
  assert.deepEqual([r.swept, r.more, r.image], [500, false, 0]);
  // The next row is due in a millisecond, and swept no sooner than a
  // minute after this sweep.
  assert.equal(r.next, clock.now + 60_000);
  assert.equal(storage.alarm, r.next);
  assert.equal(await generation(storage, kind), first);
  assert.equal(expired(db), 500);

  // Restored, the deletes are there: the rows left past their time are
  // the 500 inside the grace, and the rest reads as it did.
  let again = await backAt(storage, clock);
  assert.equal(expired(again), 500);
  assert.deepEqual(again.rows('get s select n order n'), db.rows('get s select n order n'));
  assert.deepEqual(rows(again), rows(db));

  // And the restored database sweeps the rest, then has nothing due.
  clock.now = T0 + 3 * HOUR + GRACE;
  storage.alarm = clock.now; // the alarm rang
  r = await maintain(again, storage);
  assert.deepEqual([r.swept, r.more, r.next], [501, false, null]);
  assert.equal(due(again, storage), null);
  // The alarm that rang is gone: a row that will expire sets one again.
  storage.alarm = null;
  const alarms = storage.alarms;
  again.run('put s {n: 1, at: $1}', [iso(clock.now)]);
  await persist(again, storage);
  assert.equal(await schedule(again, storage), clock.now + HOUR + GRACE);
  assert.equal(storage.alarms, alarms + 1);
  again = await backAt(storage, clock);
  assert.equal(expired(again), 0);
  assert.deepEqual(again.rows('get s count'), [{ count: 11 }]);
});

each('maintain writes an image by the rule, and not without it', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(4000, 0, 'a', 500));
  const image = await persist(db, storage);
  const first = await generation(storage, kind);
  // A tenth of the image written after it: no image owed, no alarm.
  for (let i = 0; i < 4; i++) {
    db.run(many(100, 10_000 + 100 * i, 'b', 500));
    await persist(db, storage);
    assert.equal(due(db, storage), null);
    assert.equal(await schedule(db, storage), null);
  }
  let r = await maintain(db, storage);
  assert.deepEqual([r.image, r.next], [0, null]);
  assert.equal(await generation(storage, kind), first);
  assert.equal(storage.alarms, 0);
  // Past half of it: owed now, and written by `maintain`, not by the
  // request that crossed it -- which folds them at half where no alarm
  // keeps the database, and here only past the whole image.
  for (let i = 4; i < 24; i++) {
    db.run(many(100, 10_000 + 100 * i, 'b', 500));
    assert.notEqual(await persist(db, storage), 0);
  }
  assert.equal(await generation(storage, kind), first, 'no request folded them');
  const before = Date.now();
  const when = due(db, storage);
  assert.ok(when >= before && when <= Date.now(), `due at ${when}`);
  r = await maintain(db, storage);
  assert.ok(r.image > image, `${r.image}`);
  const second = await generation(storage, kind);
  assert.notEqual(second, first);
  assert.equal(due(db, storage), null);
  assert.deepEqual(rows(await back(storage)), rows(db));

  // Past the whole image with no alarm rung, a request folds them still.
  let folded = 0;
  for (let i = 24; i < 100 && !folded; i++) {
    db.run(many(100, 10_000 + 100 * i, 'b', 500));
    if ((await persist(db, storage)) > r.image) folded = i;
  }
  assert.ok(folded > 60, `folded at ${folded}`);
  const third = await generation(storage, kind);
  assert.notEqual(third, second);

  // Deletes write little, and leave the image dead: under a mebibyte and
  // half of what storage holds, not worth an image; past both, worth one.
  db.run('del t where n < 1500');
  await persist(db, storage);
  assert.equal(due(db, storage), null);
  db.run('del t where n < $1', [10_000 + 100 * folded - 200]);
  await persist(db, storage);
  assert.notEqual(due(db, storage), null);
  r = await maintain(db, storage);
  assert.ok(r.image > 0 && r.image < image / 4, `${r.image} of ${image}`);
  assert.notEqual(await generation(storage, kind), third);
  assert.deepEqual(rows(await back(storage)), rows(db));
});

each('an object with nothing due sets no alarm', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(100, 0, 'a'));
  await persist(db, storage);
  for (let i = 0; i < 20; i++) {
    db.run(`put t {n: ${1000 + i}, s: "w", e: [0, 1, 0, 0, 0, 0, 0, 0]}`);
    await persist(db, storage);
    assert.equal(await schedule(db, storage), null);
  }
  assert.deepEqual([storage.alarms, storage.alarm], [0, null]);
  const r = await maintain(db, storage);
  assert.deepEqual([r.swept, r.image, r.next], [0, 0, null]);
  assert.equal(storage.alarms, 0);
  // A row that will expire brings the alarm, once.
  db.run('create collection s (n int, at timestamp @ttl(1m))');
  for (let i = 0; i < 5; i++) {
    db.run('put s {n: $1, at: $2}', [i, iso(T0 + i * 1000)]);
    await persist(db, storage);
    assert.equal(await schedule(db, storage), T0 + 60_000 + GRACE);
  }
  assert.equal(storage.alarms, 1);
});

each('maintain asks for a reload once the module holds more dead than live', async (make) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(4000, 0, 'a', 500));
  await persist(db, storage);
  // Every row written over, three times: the module keeps every version.
  for (const s of ['b', 'c', 'd']) {
    db.run('set t {s: $1}', [s.repeat(500)]);
    await persist(db, storage);
  }
  const held = db.stats()[0];
  assert.ok(held.dead_bytes > held.bytes / 2, JSON.stringify(held));
  assert.notEqual(due(db, storage), null);
  const r = await maintain(db, storage);
  assert.equal(r.reload, true);
  // Asked once: the database is to be let go, not asked again and again.
  assert.equal(due(db, storage), null);
  assert.equal((await maintain(db, storage)).reload, false);
  // Opened again, it holds the live records alone.
  const again = await back(storage);
  const fresh = again.stats()[0];
  assert.equal(fresh.dead_bytes, 0);
  assert.ok(fresh.bytes < held.bytes / 3, `${fresh.bytes} of ${held.bytes}`);
  assert.deepEqual(rows(again), rows(db));
});

/** The rows or values of writes after the image, as storage holds them. */
async function writesKept(storage, kind) {
  if (kind === 'sql') return storage.db.prepare(`SELECT count(*) AS n FROM "${storage.tables()[0]}" WHERE image = 0`).get().n;
  return (await storage.get('fennec:meta')).log[0];
}

/** One waking of an object: its database restored, `fn` run on it, the alarm it set rung `quiet` after. */
async function waking(storage, clock, fn, { alarms = true } = {}) {
  const db = await backAt(storage, clock);
  if (alarms) await schedule(db, storage);
  await fn?.(db);
  const wrote = await persist(db, storage);
  if (alarms && wrote > 0) await schedule(db, storage);
  if (storage.alarm !== null) {
    assert.ok(storage.alarm >= clock.now && storage.alarm <= clock.now + 5_000, `the alarm ${storage.alarm - clock.now} ms on`);
    clock.now = storage.alarm;
    storage.alarm = null;
    await maintain(db, storage);
  }
  clock.now += 60_000;
  return db;
}

// A row written costs a thousand read, and an image of one row four: its
// table two, its alarm one. An object that sleeps between its writes reads
// one more at each opening, so the image is due once an opening reads
// sqrt(2 x 4000), 89: written at half the image alone, it waited for 2 000
// writes here, each opening reading them all. As values an image costs a
// delete of each piece before it too.
// The image refused, storage holds what it held, dead records and all: an
// opening gives nothing back. Asked for one all the same, an object opened
// its database again at every request, 3.3 s of CPU each for 3 000 vectors.
each('maintain asks for no reload where the image it rests on was refused', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, s text)');
  db.run('put t $1', [Array.from({ length: 4000 }, (_, n) => ({ n, s: 'x'.repeat(1000) }))]);
  await persist(db, storage);
  for (let i = 0; i < 3; i++) db.run('set t {s: $1}', [String(i).repeat(1000)]);
  db.snapshotChunks = function* () {
    throw new Error("quota: the module's memory has no room for the image: the database stands");
  };
  const r = await maintain(db, storage);
  assert.deepEqual([r.image, r.reload, r.error], [0, false, null]);
  // Once it is written, the reload is worth it.
  delete db.snapshotChunks;
  db.run('put t {n: -1}');
  const again = await maintain(db, storage);
  assert.ok(again.image > 0 && again.reload);
});

each('an object that sleeps between its writes has an image once its openings paid for one', async (make, kind) => {
  for (const alarms of [true, false]) {
    const storage = make();
    const clock = { now: T0 };
    const db = await at(clock);
    db.run('create collection t (n int, s text, e vector<8>)');
    db.run(many(400, 0, 'a', 500));
    await persist(db, storage);
    /** The rows of writes an opening reads before the image stored now is worth writing again. */
    const worth = async () => {
      const pieces = kind === 'sql' ? storage.db.prepare(`SELECT count(*) AS n FROM "${storage.tables()[0]}" WHERE image`).get().n : (await storage.get('fennec:meta')).image[0];
      return Math.ceil(Math.sqrt(2000 * (kind === 'sql' ? pieces + 3 : 2 * pieces + 2)));
    };
    // Each image at an opening that read that many, the write that woke it
    // in the image too.
    let next = await worth();
    let images = 0;
    let i = 0;
    let before = await generation(storage, kind);
    for (; images < 2; i++) {
      await waking(storage, clock, (db) => db.run(many(1, 10_000 + i, 'w')), { alarms });
      const now = await generation(storage, kind);
      assert.equal(now !== before, i === next, `write ${i}, an image due at ${next}, ${alarms ? 'an alarm' : 'no alarm'}`);
      if (now === before) continue;
      assert.equal(await writesKept(storage, kind), 0);
      images++;
      before = now;
      next = i + 1 + (await worth());
    }
    assert.equal(rows(await backAt(storage, clock)).length, 400 + i);
    assert.equal(storage.alarms, alarms ? 2 : 0);
  }
});

// Rows nobody reads cost nothing: awake all day, a database writes them and
// no image, which would stop it for 25 ms a megabyte.
each('an object that never sleeps writes no image for the rows it wrote', async (make, kind) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(4000, 0, 'a', 500));
  await persist(db, storage);
  const first = await generation(storage, kind);
  for (let i = 0; i < 2000; i++) {
    db.run(many(1, 10_000 + i, 'w'));
    await persist(db, storage);
    assert.equal(await schedule(db, storage), null);
    clock.now += 1000;
  }
  assert.equal(await generation(storage, kind), first);
  assert.equal(await writesKept(storage, kind), 2000);
  // Asleep, then only read: the opening that pays for them has the image
  // written, and the ones after read it alone.
  await waking(storage, clock);
  assert.notEqual(await generation(storage, kind), first);
  assert.equal(await writesKept(storage, kind), 0);
  assert.equal(storage.alarms, 1);
  const second = await generation(storage, kind);
  for (let i = 0; i < 5; i++) await waking(storage, clock);
  assert.equal(await generation(storage, kind), second);
  assert.equal(storage.alarms, 1);
});

/** Rows of a vector each, no two alike: the engine keeps a repeated one once. */
function vectors(n, from, dim = 32) {
  return Array.from({ length: n }, (_, i) => {
    let a = from + i;
    return { n: from + i, e: Array.from({ length: dim }, () => ((a = (Math.imul(a ^ (a >>> 15), 0x2c1b3c6d) + 0x6d2b79f5) | 0) / 2 ** 31)) };
  });
}

// A vector written after the image is linked into its graph again at each
// opening, as long as the object's memory for that time costs a row read,
// and thousands of them take seconds: they are in few rows where a load
// writes them, which the rows alone never told of.
each('vectors written since the image owe one, a minute apart', async (make, kind) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, s text, e vector<32> @hnsw(cosine))');
  db.run('put t $1', [vectors(3000, 0)]);
  await persist(db, storage);
  const first = await generation(storage, kind);
  // Under the price of an image: none, and no alarm.
  db.run('put t $1', [vectors(50, 10_000)]);
  await persist(db, storage);
  assert.equal(due(db, storage), null);
  db.run('put t $1', [vectors(200, 20_000)]);
  await persist(db, storage);
  // `every` after the image, which was written just now.
  assert.equal(due(db, storage), T0 + 60_000);
  assert.equal(await schedule(db, storage), T0 + 60_000);
  // Woken before it for something else, `maintain` leaves it to its time.
  clock.now = T0 + 30_000;
  let r = await maintain(db, storage);
  assert.deepEqual([r.image, r.next], [0, T0 + 60_000]);
  assert.equal(await generation(storage, kind), first);
  clock.now = T0 + 60_000;
  r = await maintain(db, storage);
  assert.ok(r.image > 0);
  assert.equal(r.next, null);
  assert.equal(await writesKept(storage, kind), 0);
  const second = await generation(storage, kind);

  // Loaded a flush each, a minute's worth is one image.
  for (let i = 0; i < 30; i++) {
    db.run('put t $1', [vectors(20, 30_000 + 100 * i)]);
    await persist(db, storage);
    clock.now += 1000;
  }
  assert.equal(await generation(storage, kind), second);
  assert.equal(due(db, storage), T0 + 120_000);
  // The object reset before the alarm rang: what woke it knows by the
  // bytes how many vectors its opening may have linked.
  storage.alarm = null;
  const again = await backAt(storage, clock);
  assert.equal(due(again, storage), clock.now);
  r = await maintain(again, storage);
  assert.ok(r.image > 0);
  assert.equal(due(await backAt(storage, clock), storage), null);
  assert.deepEqual((await backAt(storage, clock)).rows('get t select n, e order n'), db.rows('get t select n, e order n'));
});

// The graph of an index made over rows already there is in no image: until
// one is written each opening links every vector of theirs again, 4.3 s for
// 10 000 on Cloudflare and 16 for 20 000. An object reset before its alarm
// rang would take as long to find out, so the flush that makes it writes it.
each('an index made over rows already there is in an image at once', async (make, kind) => {
  const make400 = async (sql, n = 400) => {
    const storage = make();
    const db = await open();
    db.run('create collection t (n int, s text, e vector<32>); create collection u (n int)');
    db.run('put t $1', [vectors(n, 0)]);
    await persist(db, storage);
    const before = await generation(storage, kind);
    await sql(db);
    assert.ok((await persist(db, storage)) > 0);
    return { storage, db, imaged: (await generation(storage, kind)) !== before };
  };
  const index = 'create index on t (e) @hnsw(cosine)';
  for (const [what, sql, imaged, n] of [
    ['alone', (db) => db.run(index), true],
    ['among others', (db) => db.run(`put u {n: 1}; ${index}; put u {n: 2}`), true],
    ['in a block', (db) => db.batch([['put u {n: 1}'], [index], ['put u {n: 2}']]), true],
    ['kept by an alarm', (db, s) => (db.run(index), s), true],
    // Few rows, linked in no time; an index of another kind; a block of none.
    ['over few', (db) => db.run(index), false, 40],
    ['of numbers', (db) => db.run('create index on t (n) @sorted'), false],
    ['none', (db) => db.batch([['put u {n: 1}'], ['put t {n: -1}']]), false],
  ]) {
    const made = await make400(async (db) => {
      if (what === 'kept by an alarm') await schedule(db, make());
      await sql(db);
    }, n);
    assert.equal(made.imaged, imaged, what);
    assert.equal(await writesKept(made.storage, kind), imaged ? 0 : 1, what);
    assert.equal(due(await back(made.storage), made.storage), null, `${what}: an opening pays for nothing`);
  }
  // Refused for want of room, the index's record is stored alone, and the
  // image owed again at the opening that linked the rows.
  const { storage, db } = await make400((db) => {
    let asked = 0;
    db.snapshotChunks = function* () {
      asked++;
      throw new Error("quota: the module's memory has no room for the image: the database stands");
    };
    db.asked = () => asked;
    db.run(index);
  });
  assert.equal(db.asked(), 1);
  assert.equal(await writesKept(storage, kind), 1);
  // Not asked for again at every flush.
  for (let i = 0; i < 5; i++) {
    db.run('put u {n: 1}');
    await persist(db, storage);
  }
  assert.equal(db.asked(), 1);
  assert.equal(due(db, storage), null);
  const again = await back(storage);
  assert.ok(due(again, storage) <= Date.now());
  assert.ok((await maintain(again, storage)).image > 0);
  assert.equal(due(await back(storage), storage), null);
  assert.deepEqual((await back(storage)).rows('get t select n near e $1 limit 3', [vectors(1, 7)[0].e])[0].n, 7);
});

/** The vectors the stored image says its graphs hold. */
async function graphsKept(storage, kind) {
  if (kind === 'sql') return storage.db.prepare(`SELECT image - 1 AS n FROM "${storage.tables()[0]}" WHERE image LIMIT 1`).get().n;
  return (await storage.get('fennec:meta')).image[2];
}

// An opening knows how many vectors it linked by how many the image's graphs
// hold, which the image says beside its bytes; written over ones there, by
// how many documents the writes since could be.
each('an image says how many vectors its graphs hold', async (make, kind) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, s text, e vector<32> @hnsw(cosine)); create collection u (s text)');
  db.run('put t $1', [vectors(300, 0)]);
  await persist(db, storage);
  assert.equal(await graphsKept(storage, kind), 300);
  // Kept as writes follow it.
  db.run('put t $1', [vectors(60, 1000)]);
  await persist(db, storage);
  assert.equal(await graphsKept(storage, kind), 300);
  assert.equal(due(await backAt(storage, clock), storage), null, '60 linked, and a row');
  db.run('put t $1', [vectors(60, 2000)]);
  await persist(db, storage);
  assert.equal(due(await backAt(storage, clock), storage), clock.now, '120 linked, and two rows');
  await checkpoint(db, storage, { min: 0 });
  assert.equal(await graphsKept(storage, kind), 420);
  assert.equal(due(await backAt(storage, clock), storage), null);

  // Written over: as many vectors as before, each linked again.
  const over = vectors(120, 5000).map(({ e }) => e);
  await db.batch(over.map((e, i) => ['set t {e: $1} where n = $2', [e, i]]));
  await persist(db, storage);
  assert.equal(due(await backAt(storage, clock), storage), clock.now, '120 written over');
  await checkpoint(db, storage, { min: 0 });

  // Writes of another collection are taken for as many vectors as they would
  // be documents of the one with an index, not as their bytes would hold.
  await db.batch(Array.from({ length: 10 }, () => ['put u {s: $1}', ['x'.repeat(700)]]));
  await persist(db, storage);
  const lean = await backAt(storage, clock);
  const [{ documents, bytes }] = lean.stats();
  assert.ok(7000 / (4 * 32) < 89 && 7000 / (bytes / documents) < 55);
  assert.equal(due(lean, storage), null);
});

// A version before this one wrote 1 beside every image's row, and nothing in
// a value's record: its image is taken for one that holds no graph, so an
// index it made over rows already there has its image at the next opening.
each('an index a version before this one made over rows is in an image after the first opening', async (make, kind) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, e vector<32>)');
  db.run('put t $1', [vectors(400, 0)]);
  await persist(db, storage);
  // The index alone after the image, as that version left it.
  const { snapshotChunks } = db;
  db.snapshotChunks = () => {
    throw new Error('quota: no room');
  };
  db.run('create index on t (e) @hnsw(cosine)');
  await persist(db, storage);
  db.snapshotChunks = snapshotChunks;
  assert.equal(await writesKept(storage, kind), 1);
  if (kind === 'sql') storage.db.exec(`UPDATE "${storage.tables()[0]}" SET image = 1 WHERE image`);
  else {
    const record = await storage.get('fennec:meta');
    await storage.put('fennec:meta', { ...record, image: record.image.slice(0, 2) });
  }
  const again = await waking(storage, clock);
  assert.equal(await writesKept(storage, kind), 0);
  assert.equal(await graphsKept(storage, kind), 400);
  assert.equal(due(again, storage), null);
  assert.equal(due(await backAt(storage, clock), storage), null);
});

// The image a `compact` leaves holds no graph of an index made after it, in
// the same flush or while one waits: it says none, and is owed the next.
each('an index made after a compact in its flush is in the image after', async (make, kind) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection t (n int, e vector<32>)');
  db.run('put t $1', [vectors(400, 0)]);
  await persist(db, storage);
  db.run('compact t; create index on t (e) @hnsw(cosine)');
  await persist(db, storage);
  assert.equal(await graphsKept(storage, kind), 0);
  assert.equal(due(db, storage), T0 + 60_000);
  assert.equal(due(await backAt(storage, clock), storage), T0);
  clock.now += 60_000;
  assert.ok((await maintain(db, storage)).image > 0);
  assert.equal(await graphsKept(storage, kind), 400);
  assert.equal(due(db, storage), null);
  // A `compact` alone leaves the graphs in its image, which owes nothing.
  db.run('compact t');
  await persist(db, storage);
  assert.equal(await graphsKept(storage, kind), 400);
  clock.now += 60_000;
  assert.equal(due(db, storage), null);
});

// A write past a row's 2 MB is cut wherever that falls, so the row after may
// begin inside a document. Read as records there, tabs were blocks in blocks,
// and the opening that did so ended in a stack overflow; `\5\0\0` was an index
// made, 700 000 times.
each('a document that reads as records is none', async (make, kind) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text)');
  db.run('put t {n: 0, s: $1}', ['x'.repeat(10_000_000)]);
  await persist(db, storage);
  const before = await generation(storage, kind);
  for (const [i, s] of ['\t', '\u0005\u0000\u0000'].entries()) {
    db.run('put t {n: $1, s: $2}', [i + 1, s.repeat(2_200_000 / s.length)]);
    await persist(db, storage);
  }
  assert.equal(await generation(storage, kind), before);
  assert.equal(await writesKept(storage, kind), kind === 'sql' ? 4 : 34);
  const again = await back(storage);
  assert.equal(due(again, storage), null);
  assert.deepEqual(again.rows('get t select n, s order n'), db.rows('get t select n, s order n'));
});

// A vector written over stays in the graph, and in the image with it: only a
// graph built again leaves it out, which a server does and the module does at
// a `compact` alone. Never asked, an object's graph grew until no isolate held
// it: 10 000 vectors written over three times were an image of 25 MB, for 6.
each('a graph worn by the vectors written over is built again', async (make, kind) => {
  /** A database of `live` vectors, `over` written over them in turn, and an image taken of it. */
  const written = async ({ live = 400, over = 1200, index = 'hnsw(cosine, ef_construction=16)', type = 'vector<32>' } = {}) => {
    const storage = make();
    const clock = { now: T0 };
    const db = await at(clock);
    db.run(`create collection t (n int @unique, e ${type} @${index}); create collection u (s text)`);
    db.run('put t $1', [vectors(live, 0)]);
    db.run('put u {s: "kept"}');
    await persist(db, storage);
    for (let i = 0; i < over; i += 200) {
      await db.batch(vectors(Math.min(200, over - i), 5000 + i).map(({ e }, j) => ['set t {e: $1} where n = $2', [e, (i + j) % live]]));
      await persist(db, storage);
    }
    // Judged as an image is taken, whoever takes it.
    await checkpoint(db, storage, { min: 0 });
    return { storage, clock, db };
  };
  /** The vectors in the graph, live and retired. */
  const nodes = (db) => db.stats()[0].vector_indexes[0].arena_bytes / (4 * 32);
  const near = (db) => db.rows('get t select n near e $1 limit 5', [vectors(1, 5807)[0].e]);

  const { storage, clock, db } = await written();
  assert.equal(nodes(db), 1600);
  assert.equal(due(db, storage), T0);
  let r = await maintain(db, storage);
  assert.equal(r.reload, true);
  assert.equal(nodes(db), 400);
  assert.equal(await graphsKept(storage, kind), 400);
  assert.equal(await writesKept(storage, kind), 0);
  assert.equal(r.image, kind === 'sql' ? storage.db.prepare(`SELECT sum(length(data)) AS n FROM "${storage.tables()[0]}"`).get().n : (await storage.get('fennec:meta')).image[1]);
  // The object opens it again, as after any reload, and nothing is due.
  const again = await backAt(storage, clock);
  assert.equal(nodes(again), 400);
  assert.deepEqual(again.rows('get t select n, e order n'), db.rows('get t select n, e order n'));
  assert.deepEqual(again.rows('get u'), db.rows('get u'));
  assert.deepEqual(near(again), near(db));
  assert.equal(near(again)[0].n, 7);
  assert.equal(due(again, storage), null);
  // Written on after it, the graph takes them.
  again.run('put t $1', [vectors(3, 9000)]);
  await persist(again, storage);
  assert.equal(nodes(await backAt(storage, clock)), 403);

  // The image `maintain` itself owes -- here for two hundred vectors more, a
  // minute after the last -- is judged in the same call.
  const own = await written({ over: 700 });
  assert.equal(due(own.db, own.storage), null);
  await own.db.batch(vectors(400, 7000).map(({ e }, n) => ['set t {e: $1} where n = $2', [e, n]]));
  own.db.run('put t $1', [vectors(200, 8000)]);
  await persist(own.db, own.storage);
  own.clock.now += 60_000;
  assert.equal(nodes(own.db), 1700);
  r = await maintain(own.db, own.storage);
  assert.ok(r.image > 0 && r.reload);
  assert.equal(nodes(own.db), 600);

  // Fewer retired than a thousand, or than three quarters of the live; more
  // to link than the caller lets it; a graph whose bytes do not say how many
  // it holds: an image alone. None of it is the storage's.
  if (kind !== 'sql') return;
  for (const [what, made, options] of [
    ['999 retired', { over: 999 }],
    ['1 050 of 1 400', { live: 1400, over: 1050 }],
    ['never', {}, { rebuild: 0 }],
    ['too many', {}, { rebuild: 339 }],
    ['by bits', { index: 'hnsw(cosine, ef_construction=16, quant=bit)' }],
  ]) {
    const { storage, db } = await written(made);
    assert.equal(due(db, storage, options), null, what);
    r = await maintain(db, storage, options);
    assert.ok(r.image === 0 && !r.reload, what);
  }
  for (const [what, made, options] of [
    ['1 051 of 1 400', { live: 1400, over: 1051 }],
    ['as many as it lets', {}, { rebuild: 340 }],
    ['of 16 bits', { type: 'vector<32, f16>' }],
    ['by codes', { index: 'hnsw(cosine, ef_construction=16, quant=int8)' }],
  ]) {
    const { storage, db } = await written(made);
    assert.equal(due(db, storage, options), T0, what);
    r = await maintain(db, storage, options);
    assert.ok(r.image > 0 && r.reload, what);
  }
});

// An image is stored before the graph is built again, and an opening never
// asks for it: whatever refuses the graph, or ends the object as it links,
// leaves a whole database that owes nothing.
each('a graph that cannot be built again leaves the image before it', async (make, kind) => {
  const storage = make();
  const db = await open();
  const rewrite = async (from) => {
    await db.batch(vectors(400, from).map(({ e }, n) => ['set t {e: $1} where n = $2', [e, n]]));
    await persist(db, storage);
  };
  db.run('create collection t (n int @unique, e vector<32> @hnsw(cosine, ef_construction=16))');
  db.run('put t $1', [vectors(400, 0)]);
  await persist(db, storage);
  for (let r = 1; r <= 3; r++) await rewrite(1000 * r);
  await checkpoint(db, storage, { min: 0 });
  const before = await generation(storage, kind);
  const { run } = db;
  let asked = 0;
  let meanwhile = () => {
    throw new Error("quota: the module's memory has no room");
  };
  db.run = function (sql, ...rest) {
    if (!sql.startsWith('compact')) return run.call(this, sql, ...rest);
    asked++;
    return meanwhile(() => run.call(this, sql, ...rest));
  };
  // Refused: the database goes on, and is not asked again until an image.
  let r = await maintain(db, storage);
  assert.deepEqual([asked, r.image, r.reload, r.error], [1, 0, false, null]);
  assert.equal(due(db, storage), null);
  assert.equal(await generation(storage, kind), before);
  db.run('put t {n: -1}');
  assert.ok((await persist(db, storage)) > 0);
  await maintain(db, storage);
  assert.equal(asked, 1);
  await checkpoint(db, storage, { min: 0 });
  assert.ok(due(db, storage) <= Date.now());

  // The storage stops as the graph built again goes there; and the object is
  // opened from the image before it, which owes nothing.
  meanwhile = (compact) => {
    const out = compact();
    storage.failAfter = kind === 'sql' ? storage.ops : storage.puts;
    return out;
  };
  await assert.rejects(maintain(db, storage), /storage went away/);
  assert.equal(asked, 2);
  await assert.rejects(maintain(db, storage), /open it again and restore/);
  storage.failAfter = Infinity;
  const again = await back(storage);
  assert.equal(again.rows('get t count')[0].count, 401);
  assert.equal(due(again, storage), null);
  r = await maintain(again, storage);
  assert.deepEqual([r.image, r.reload], [0, false]);
});

each('storage that fails part way through maintenance keeps the last whole database', async (make, kind) => {
  const count = (storage) => (kind === 'sql' ? storage.ops : storage.puts);
  let failed = 0;
  // The deletes kept as writes after the image, and enough of them to be
  // kept as a new image: stopped after every number of operations each
  // takes.
  for (const [what, size, beside] of [['deletes', 200, 4000], ['image', 10_000, 2000]]) {
    for (let failAfter = 0; failAfter < 10; failAfter++) {
      const storage = make();
      const clock = { now: T0 };
      const db = await at(clock);
      db.run('create collection s (n int, at timestamp @ttl(1h), s text)');
      db.run('create collection t (n int, s text, e vector<8>)');
      if (beside) db.run(many(beside, 0, 'a', 200));
      db.run('put s $1', [Array.from({ length: size }, (_, n) => ({ n, at: iso(T0 + n), s: 'x'.repeat(150) }))]);
      await persist(db, storage);
      clock.now = T0 + HOUR + GRACE + size;
      storage.failAfter = count(storage) + failAfter;
      const done = await maintain(db, storage).then((r) => r, () => null);
      storage.failAfter = Infinity;
      failed += !done;
      if (done) assert.equal(done.swept, size);
      let again = await backAt(storage, clock);
      assert.equal(expired(again), done ? 0 : size, `${what}, failing after ${failAfter}`);
      assert.deepEqual(rows(again), rows(db));
      if (!done) {
        await assert.rejects(maintain(db, storage), /open it again and restore/);
        await assert.rejects(persist(db, storage), /open it again and restore/);
      }
      // The database restored sweeps what storage still holds.
      await maintain(again, storage);
      again = await backAt(storage, clock);
      assert.equal(expired(again), 0, `${what}, after ${failAfter}, then again`);
    }
  }
  // The deletes' row and its commit, or their piece and the record; the
  // image's table, row, drop and commit, or its four pieces and the record.
  assert.ok(failed >= 7, `only ${failed} maintenances were cut short`);
});

/** The turns pending now, run. */
const turns = () => new Promise(setImmediate);

/** Whether `promise` has settled yet, asked after the turns pending now have run. */
async function settledYet(promise) {
  let done = false;
  promise.then(() => (done = true), () => (done = true));
  await turns();
  return done;
}

each('a database let go of stores nothing more, once its flush under way has settled', async (make) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int)');
  db.run('put t {n: 1}');
  await persist(db, storage);
  await new Promise(setImmediate);
  // A write on its way to being durable, and one waiting behind it.
  const open1 = storage.holdSync();
  db.run('put t {n: 2}');
  const c = persist(db, storage);
  db.run('put t {n: 3}');
  const d = persist(db, storage).then(() => 'stored', (e) => e.message);
  const released = release(db);
  const after = persist(db, storage).then(() => 'stored', (e) => e.message);
  // Neither the release nor a call refused by it answers while the flush
  // is under way: whoever opens the database again on either must find
  // all the first one stored, and nothing of it landing after.
  assert.equal(await settledYet(released), false, 'released with a flush under way');
  assert.equal(await settledYet(after), false, 'refused with a flush under way');
  open1();
  await released;
  assert.ok((await c) > 0, 'the write under way is stored');
  assert.match(await d, /let go of/, 'the write waiting behind it is refused');
  assert.match(await after, /let go of/);
  await assert.rejects(maintain(db, storage), /let go of/);
  await assert.rejects(checkpoint(db, storage), /let go of/);
  await assert.rejects(persist(db, storage, { key: 'another' }), /let go of/, 'under any key');
  // The database restored after it is the only one writing.
  const again = await back(storage);
  assert.deepEqual(again.rows('get t select n order n'), [{ n: 1 }, { n: 2 }]);
  again.run('put t {n: 4}');
  await persist(again, storage);
  assert.deepEqual((await back(storage)).rows('get t select n order n'), [{ n: 1 }, { n: 2 }, { n: 4 }]);
});

each('an alarm that cannot be set fails no maintenance', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection s (n int, at timestamp @ttl(1h))');
  db.run('put s $1', [Array.from({ length: 50 }, (_, n) => ({ n, at: iso(T0 + n * 1000) }))]);
  await persist(db, storage);
  clock.now = T0 + HOUR + GRACE + 10_000;
  // `getAlarm`, read on the first alarm of an object woken from eviction.
  storage.getAlarm = () => Promise.reject(new Error('getAlarm went away'));
  let r = await maintain(db, storage);
  assert.deepEqual([r.swept, r.next, r.error?.message], [11, null, 'getAlarm went away']);
  // Its deletes were stored: past their time, the 39 inside the grace.
  assert.equal(expired(await backAt(storage, clock)), 39);
  // And `setAlarm`.
  storage.getAlarm = async () => null;
  storage.setAlarm = () => Promise.reject(new Error('setAlarm went away'));
  clock.now += 20_000;
  r = await maintain(db, storage);
  assert.deepEqual([r.swept, r.next, r.error?.message], [20, null, 'setAlarm went away']);
  // The database goes on.
  db.run('put s {n: 99, at: $1}', [iso(clock.now)]);
  assert.ok((await persist(db, storage)) > 0);
  const again = await backAt(storage, clock);
  assert.equal(expired(again), 19);
  assert.deepEqual(again.rows('get s count'), [{ count: 1 }]);
});

each('rows of a collection or field named past ASCII are swept and scheduled', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection müşteri (n int, zamanı timestamp @ttl(1h))');
  db.run('put müşteri $1', [Array.from({ length: 30 }, (_, n) => ({ n, zamanı: iso(T0) }))]);
  await persist(db, storage);
  assert.equal(due(db, storage), T0 + HOUR + GRACE);
  assert.equal(await schedule(db, storage), T0 + HOUR + GRACE);
  clock.now = T0 + HOUR + GRACE;
  assert.equal((await maintain(db, storage)).swept, 30);
  assert.deepEqual((await backAt(storage, clock)).rows('get müşteri where expired() count'), [{ count: 0 }]);
});

// Named by a word of the language, a statement of the sweep did not parse:
// the rows were kept for good and no alarm was set after any write. Every
// word the parser knows was tried as each name; these are those that failed.
each('rows of a collection or field named by a word of the language are swept and scheduled', async (make) => {
  const words = ['from', 'by', 'into', 'not', 'null', 'true', 'false', 'select', 'order', 'where', 'limit', 'get', 'expired', 'at'];
  const names = words.flatMap((w) => [[w, 'at'], ['events', w]]);
  for (const [name, field] of names) {
    const storage = make();
    const clock = { now: T0 };
    const db = await at(clock);
    db.run(`create collection ${name} (${field} timestamp @ttl(1h), n int)`);
    db.run(`insert into ${name} $1`, [Array.from({ length: 30 }, (_, n) => ({ n, [field]: iso(T0 + Math.floor(n / 15) * HOUR) }))]);
    await persist(db, storage);
    const said = `${name}.${field}`;
    assert.equal(await schedule(db, storage), T0 + HOUR + GRACE, said);
    clock.now = T0 + HOUR + GRACE;
    // Cut short, and gone on with at once.
    const some = await maintain(db, storage, { sweep: 10 });
    assert.deepEqual([some.swept, some.more, some.next], [10, true, clock.now], said);
    const rest = await maintain(db, storage);
    // Those an hour younger stay, and set the next.
    assert.deepEqual([rest.swept, rest.more, rest.next], [5, false, T0 + 2 * HOUR + GRACE], said);
    assert.deepEqual((await backAt(storage, clock)).rows(`get from ${name} count`), [{ count: 15 }], said);
  }
});

// The one pair no statement can name: a collection `from`, its field a value.
each('a collection that cannot be swept keeps no other from it', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  db.run('create collection from (true timestamp @ttl(1h))');
  db.run('insert into from $1', [[{ true: iso(T0) }]]);
  db.run('create collection s (at timestamp @ttl(1h))');
  db.run('put s $1', [[{ at: iso(T0) }]]);
  const was = console.error;
  const said = [];
  console.error = (m) => said.push(m);
  try {
    await persist(db, storage);
    assert.equal(await schedule(db, storage), T0 + HOUR + GRACE);
    clock.now = T0 + HOUR + GRACE;
    const r = await maintain(db, storage);
    assert.deepEqual([r.swept, r.next, r.error], [1, null, null]);
  } finally {
    console.error = was;
  }
  assert.equal(said.length, 1, 'said once');
  assert.match(said[0], /^fennecdb: the rows of from past their time \(true\) are not swept: /);
});

each('a time past year 9999, or past any date, sets no alarm at NaN', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  // Past any date JavaScript has, made first so its time is asked first.
  db.run('create collection farther (n int, at timestamp @ttl(1h))');
  db.run('put farther {n: 1, at: $1}', ['300000-01-01T00:00:00Z']);
  // Written `10000-01-01T00:00:00Z`, which `Date.parse` cannot read.
  db.run('create collection far (n int, at timestamp @ttl(1h))');
  db.run('put far {n: 1, at: $1}', ['10000-01-01T00:00:00Z']);
  db.run('create collection s (n int, at timestamp @ttl(1h))');
  db.run('put s {n: 1, at: $1}', [iso(T0)]);
  await persist(db, storage);
  // The row due first is asked for, whatever the other collection holds.
  assert.equal(due(db, storage), T0 + HOUR + GRACE);
  assert.equal(await schedule(db, storage), T0 + HOUR + GRACE);
  clock.now = T0 + HOUR + GRACE;
  const r = await maintain(db, storage);
  assert.equal(r.swept, 1);
  // Then the row of year 10000 alone, at its time.
  const year10000 = Date.UTC(10000, 0, 1);
  assert.equal(r.next, year10000 + HOUR + GRACE);
  assert.equal(storage.alarm, year10000 + HOUR + GRACE);
});

/** What storage holds, whatever its kind: what a write that slipped through would change. */
const holding = (storage, kind) => (kind === 'sql' ? JSON.stringify(storage.db.prepare("SELECT name FROM sqlite_master WHERE type = 'table'").all()) + storage.rows : JSON.stringify([...storage.map.keys()]));

each('a database let go of before it was kept, or restored into after, stores nothing', async (make, kind) => {
  const storage = make();
  // A database stored under the key every call below names by default.
  const stored = await open();
  stored.run('create collection t (n int)');
  stored.run('put t {n: 1}');
  await persist(stored, storage);
  const before = holding(storage, kind);
  // One that had kept nothing -- its restore under another key found none.
  const none = await open();
  assert.equal(await restore(none, storage, { key: 'other' }), false);
  await release(none);
  none.run('create collection t (n int)');
  none.run('put t {n: 2}');
  await assert.rejects(persist(none, storage), /let go of/, 'a persist made a state of its own, and an image over the stored one');
  await assert.rejects(checkpoint(none, storage), /let go of/);
  await assert.rejects(maintain(none, storage), /let go of/);
  // One let go of, then restored into: refused, not made anew.
  await release(stored);
  await assert.rejects(restore(stored, storage), /let go of/);
  stored.run('put t {n: 3}');
  await assert.rejects(persist(stored, storage), /let go of/);
  assert.equal(holding(storage, kind), before, 'nothing written');
  assert.deepEqual((await back(storage)).rows('get t select n'), [{ n: 1 }]);
});

each('a row past its time at a date JavaScript cannot read leaves its collection due', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  // Written `-001-01-01T00:00:00Z`, which `Date.parse` reads as `NaN`.
  db.run('create collection s (n int, at timestamp @ttl(1h))');
  db.run('put s {n: 0, at: $1}', [Date.UTC(-1, 0, 1)]);
  db.run('put s $1', [Array.from({ length: 5 }, (_, i) => ({ n: i + 1, at: iso(T0) }))]);
  // And `-299074-12-26T07:06:40Z`, before any date JavaScript has.
  db.run('create collection z (n int, at timestamp @ttl(1h))');
  db.run('put z {n: 0, at: $1}', [-9.5e15]);
  db.run('put z $1', [Array.from({ length: 5 }, (_, i) => ({ n: i + 1, at: iso(T0) }))]);
  await persist(db, storage);
  // Due long since, the year before year 0 read, and the alarm set for
  // now: neither collection passed over.
  assert.equal(due(db, storage), Date.UTC(-1, 0, 1) + HOUR + GRACE);
  assert.equal(await schedule(db, storage), T0 + 5_000);
  // Each on its own, the first at its own time.
  const one = await at(clock);
  one.run('create collection s (n int, at timestamp @ttl(1h))');
  one.run('put s {n: 0, at: $1}', [Date.UTC(-1, 0, 1)]);
  assert.equal(due(one, storage, { key: 'one' }), Date.UTC(-1, 0, 1) + HOUR + GRACE);
  const far = await at(clock);
  far.run('create collection z (n int, at timestamp @ttl(1h))');
  far.run('put z {n: 0, at: $1}', [-9.5e15]);
  assert.equal(due(far, storage, { key: 'far' }), T0);
  // Swept, all of them, once the rest are past their time too.
  clock.now = T0 + HOUR + GRACE;
  assert.equal((await maintain(db, storage)).swept, 12);
  const again = await backAt(storage, clock);
  assert.deepEqual(again.rows('get s where expired() count'), [{ count: 0 }]);
  assert.deepEqual(again.rows('get z where expired() count'), [{ count: 0 }]);
});

each('a @ttl that reaches before year 0 is swept as any other', async (make) => {
  const storage = make();
  const clock = { now: T0 };
  const db = await at(clock);
  // 2 190 years of 365 days: written as a text the sweep's cut names no time.
  const ttl = 800_000 * 24 * HOUR;
  db.run('create collection s (n int, at timestamp @ttl(800000d))');
  db.run('put s $1', [[{ n: 1, at: T0 - ttl - GRACE - 1 }, { n: 2, at: T0 - ttl + HOUR }, { n: 3, at: T0 }]]);
  await persist(db, storage);
  const was = console.error;
  const said = [];
  console.error = (m) => said.push(m);
  try {
    const r = await maintain(db, storage);
    assert.deepEqual([r.swept, r.next, r.error], [1, T0 + HOUR + GRACE, null]);
  } finally {
    console.error = was;
  }
  assert.deepEqual(said, []);
  assert.deepEqual(db.rows('get s select n where expired() or n > 0 order n'), [{ n: 2 }, { n: 3 }]);
});

// ------------------------------------------------------------------ copies

/** The bytes storage holds, its rows or values end to end. */
async function holds(storage, kind) {
  if (kind === 'sql') {
    const [t] = storage.tables();
    return Buffer.concat(storage.db.prepare(`SELECT data FROM "${t}" ORDER BY id`).all().map((r) => r.data));
  }
  const { gen, image, log } = await storage.get('fennec:meta');
  const parts = [];
  for (const [part, [count]] of [['i', image], ['l', log]]) {
    for (let n = 0; n < count; n++) parts.push(await storage.get(`fennec:${gen}:${part}:${String(n).padStart(9, '0')}`));
  }
  return Buffer.concat(parts);
}

/**
 * The history an image says, right after its head of 25 bytes, as
 * `fennec_core::history` writes it: `[kind][0][length][following][count]`,
 * then `[id: 8 bytes][change]` each. None says none.
 */
function history(bytes) {
  let at = 25;
  const number = () => {
    let n = 0;
    for (let m = 1; ; m *= 128) {
      const b = bytes[at++];
      n += (b & 127) * m;
      if (b < 128) return n;
    }
  };
  if ((bytes[at++] & 0x1f) !== 8) return { record: null, following: 0, lineage: [] };
  at++;
  const length = number();
  const end = at + length;
  const following = bytes[at++];
  const lineage = [];
  for (let n = number(); n > 0; n--) {
    const id = Buffer.from(bytes).readBigUInt64LE(at);
    at += 8;
    lineage.push([id, number()]);
  }
  return { record: Buffer.from(bytes.subarray(25, end)).toString('hex'), following, lineage };
}

each('a copy is the bytes a file holds, and an object takes it in as its own', async (make, kind) => {
  const storage = make();
  const bucket = new Bucket();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8> @hnsw(cosine))');
  db.run(many(300, 0, 'a'));
  // An image of many rows or values, then writes after it.
  await persist(db, storage, { piece: 4096 });
  for (let i = 0; i < 5; i++) {
    db.run(many(1, 300 + i, 'b'));
    await persist(db, storage, { piece: 4096 });
  }
  // A write not stored yet is stored first, and is in the copy.
  db.run(many(1, 400, 'c'));
  const put = await copyTo(db, storage, bucket, 'copies/one', { piece: 4096 });
  const { bytes } = bucket.objects.get('copies/one');
  assert.deepEqual([put.size, put.etag], [bytes.length, 'etag-1'], "what the bucket's put answers");
  assert.deepEqual(Buffer.from(bytes), await holds(storage, kind));
  const file = await open();
  assert.equal(file.load(bytes), bytes.length, 'read whole, as a file is');
  assert.deepEqual(rows(file), rows(db));
  // What is written after is no part of it.
  db.run(many(1, 500, 'd'));
  await persist(db, storage);
  assert.equal(bucket.objects.get('copies/one').bytes.length, bytes.length);

  const other = make();
  const taken = await open();
  assert.equal(await takeFrom(taken, other, bucket, 'copies/one'), true);
  assert.deepEqual(rows(taken), rows(file));
  assert.deepEqual(rows(await back(other)), rows(file));
  // And it goes on from there, a restart between.
  taken.run(many(1, 600, 'e'));
  await persist(taken, other);
  const again = await back(other);
  assert.deepEqual(rows(again), rows(taken));
  again.run(many(1, 601, 'f'));
  await persist(again, other);
  assert.deepEqual(rows(await back(other)), rows(again));
  assert.deepEqual(
    again.rows('get t select n near e [0, 1, 7, 0, 0, 0, 0, 1] limit 3'),
    (await back(other)).rows('get t select n near e [0, 1, 7, 0, 0, 0, 0, 1] limit 3'),
  );
});

each('a database taken in has a history of its own, in every image from then on', async (make, kind) => {
  const storage = make();
  const bucket = new Bucket();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(100, 0, 'a'));
  await copyTo(db, storage, bucket, 'copy');
  const at = db.changeSeq;
  assert.deepEqual(history(await holds(storage, kind)).lineage, [], 'the first one is on the root');
  const ids = [];
  for (let i = 0; i < 2; i++) {
    const other = make();
    const taken = await open();
    await takeFrom(taken, other, bucket, 'copy');
    const { record, lineage, following } = history(await holds(other, kind));
    assert.deepEqual([lineage.length, lineage[0][1], following], [1, at, 0], 'a fork at the change the copy stood at');
    assert.notEqual(lineage[0][0], 0n);
    ids.push(lineage[0][0]);
    // The next image is made by a module that knows of no fork, the one
    // after by a module opened from an image that says it: as the engine
    // writes it, to the byte, its checksum too.
    taken.run(many(10, 100, 'b'));
    await checkpoint(taken, other, { min: 1 });
    assert.equal(history(await holds(other, kind)).record, record);
    const again = await back(other);
    assert.equal(history(again.snapshot()).record, record);
    again.run('compact');
    await persist(again, other);
    assert.equal(history(await holds(other, kind)).record, record);
    // A copy of it, taken in again: its lineage, and one more, whose id
    // says the same database above.
    await copyTo(again, other, bucket, `copy of ${i}`);
    const third = make();
    const last = await open();
    await takeFrom(last, third, bucket, `copy of ${i}`);
    // A `compact`'s image too, handed over whole by a module that knows none.
    last.run('del t where n = 5; compact');
    await persist(last, third);
    const next = history(await holds(third, kind));
    assert.deepEqual(next.lineage[0], lineage[0]);
    assert.deepEqual([next.lineage.length, next.lineage[1][1]], [2, again.changeSeq]);
    assert.equal(next.lineage[1][0] >> 32n, lineage[0][0] >> 32n);
    assert.notEqual(next.lineage[1][0], lineage[0][0]);
    assert.equal(history((await back(third)).snapshot()).record, next.record);
    assert.deepEqual(rows(await back(third)), rows(last));
  }
  assert.notEqual(ids[0], ids[1]);
});

each('a copy whose rows a new image drops begins again from the new ones', async (make) => {
  const storage = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(400, 0, 'a'));
  await persist(db, storage, { piece: 2048 });
  const bucket = new Bucket();
  const put = bucket.put;
  // A new image as the first rows are on their way, once, then every time.
  for (const often of [1, Infinity]) {
    let tries = 0;
    bucket.put = async function (...a) {
      if (tries++ < often) {
        db.run(many(1, 1000 + tries, 'b'));
        await checkpoint(db, storage, { min: 1, piece: 2048 });
      }
      return put.apply(this, a);
    };
    const copied = copyTo(db, storage, bucket, `copy ${often}`, { piece: 2048 });
    if (often === 1) {
      await copied;
      assert.equal(tries, 2);
      const file = await open();
      const { bytes } = bucket.objects.get('copy 1');
      assert.equal(file.load(bytes), bytes.length);
      assert.deepEqual(rows(file), rows(db), 'the image that dropped them, whole');
    } else {
      await assert.rejects(copied, /no such table|missing/);
      assert.equal(tries, 4, 'and not for ever');
      assert.equal(bucket.objects.has('copy Infinity'), false);
    }
  }
  assert.deepEqual(rows(await back(storage)), rows(db));
});

each('a copy that fails leaves the object in the bucket, and the database goes on', async (make, kind) => {
  const storage = make();
  const bucket = new Bucket();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(300, 0, 'a'));
  await copyTo(db, storage, bucket, 'copy', { piece: 2048 });
  const { bytes } = bucket.objects.get('copy');
  db.run(many(1, 300, 'b'));
  await persist(db, storage);
  // The bucket away before it reads a byte, and part way.
  const put = bucket.put;
  for (const reads of [0, 3]) {
    bucket.put = async (_, body) => {
      const reader = body.getReader();
      for (let i = 0; i < reads; i++) await reader.read();
      throw new Error('the bucket went away');
    };
    await assert.rejects(copyTo(db, storage, bucket, 'copy', { piece: 2048 }), /^Error: the bucket went away$/);
  }
  bucket.put = put;
  // Storage away part way: said as it is, not as a body cut short.
  const sql = storage.sql?.exec;
  const list = storage.list;
  let left = kind === 'sql' ? 3 : 1;
  const failing = (real) => (...a) => {
    if (left-- <= 0) throw new Error('storage went away');
    return real.apply(storage, a);
  };
  if (kind === 'sql') storage.sql.exec = failing(sql);
  else storage.list = failing(list);
  await assert.rejects(copyTo(db, storage, bucket, 'copy', { piece: 2048 }), /^Error: storage went away$/);
  if (kind === 'sql') storage.sql.exec = sql;
  else storage.list = list;
  assert.equal(bucket.objects.get('copy').bytes, bytes, 'the copy before stands');
  // Nothing of it failed the database.
  db.run(many(1, 301, 'c'));
  assert.ok((await persist(db, storage)) > 0);
  await copyTo(db, storage, bucket, 'copy');
  assert.deepEqual(Buffer.from(bucket.objects.get('copy').bytes), await holds(storage, kind));
  assert.deepEqual(rows(await back(storage)), rows(db));
  // One let go of copies nothing.
  await release(db);
  await assert.rejects(copyTo(db, storage, bucket, 'copy'), /let go of/);
});

each('a copy is taken into an empty object alone', async (make, kind) => {
  const bucket = new Bucket();
  const from = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(200, 0, 'a'));
  await copyTo(db, from, bucket, 'copy');
  const before = holding(from, kind);
  // A database kept there, whether this `Fennec` holds it or another did.
  await assert.rejects(takeFrom(db, from, bucket, 'copy'), /holds a database/);
  await assert.rejects(takeFrom(await open(), from, bucket, 'copy'), /holds a database/);
  // Under another key, this one's.
  await assert.rejects(takeFrom(db, from, bucket, 'copy', { key: 'other' }), /holds a database/);
  // A write not stored yet.
  const storage = make();
  const wrote = await open();
  wrote.run('create collection u (n int)');
  await assert.rejects(takeFrom(wrote, storage, bucket, 'copy'), /holds a database/);
  assert.equal(holding(from, kind), before);
  assert.equal(holding(storage, kind), holding(make(), kind));
  // The databases refused go on.
  await persist(wrote, storage);
  assert.deepEqual((await back(storage)).rows('get u count'), [{ count: 0 }]);
  db.run(many(1, 200, 'b'));
  await persist(db, from);
  assert.deepEqual(rows(await back(from)), rows(db));

  // None of that name: false, as a restore that finds none.
  const empty = make();
  const fresh = await open();
  assert.equal(await takeFrom(fresh, empty, bucket, 'none'), false);
  // An empty database is kept already, by the `persist` after a read of an
  // object just made: taken into all the same, and under its key.
  await persist(fresh, empty);
  assert.equal(await takeFrom(fresh, empty, bucket, 'none'), false);
  assert.equal(await persist(fresh, empty), 0, 'kept as it was');
  assert.equal(await takeFrom(fresh, empty, bucket, 'copy'), true);
  assert.equal(rows(fresh).length, 200);
  assert.deepEqual(rows(await back(empty)), rows(fresh));
  if (kind === 'sql') assert.equal(empty.tables().length, 1);
  await assert.rejects(takeFrom(fresh, empty, bucket, 'copy'), /holds a database/);
  // One let go of takes nothing in.
  const gone = await open();
  await release(gone);
  await assert.rejects(takeFrom(gone, make(), bucket, 'copy'), /let go of/);
});

each('a copy that is no database stores nothing, and the object is as empty as it was', async (make, kind) => {
  const bucket = new Bucket();
  const from = make();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(2000, 0, 'a'));
  await copyTo(db, from, bucket, 'copy');
  const whole = bucket.objects.get('copy').bytes;
  const cut = {
    'no database': new Uint8Array(5000).fill(7),
    'an empty object': new Uint8Array(0),
    'an image cut short': whole.slice(0, whole.length / 2),
    'a sealed file': Buffer.concat([Buffer.from('FENECSL\x03'), whole]),
  };
  for (const [what, bytes] of Object.entries(cut)) {
    bucket.objects.set('copy', { bytes: new Uint8Array(bytes), etag: what });
    const storage = make();
    const empty = holding(storage, kind);
    const taken = await open();
    await assert.rejects(takeFrom(taken, storage, bucket, 'copy'), undefined, what);
    assert.equal(holding(storage, kind), empty, what);
    // And takes a whole one in after, or writes one of its own.
    bucket.objects.set('copy', { bytes: whole, etag: 'whole' });
    assert.equal(await takeFrom(taken, storage, bucket, 'copy'), true, what);
    assert.deepEqual(rows(await back(storage)), rows(db));
    bucket.objects.set('copy', { bytes: new Uint8Array(bytes), etag: what });
    const other = make();
    const own = await open();
    await assert.rejects(takeFrom(own, other, bucket, 'copy'), undefined, what);
    own.run('create collection t (n int, s text, e vector<8>)');
    own.run(many(1, 7, 'z'));
    await persist(own, other);
    assert.deepEqual(rows(await back(other)), rows(own), what);
  }
});

each('nothing else runs on a database while a copy is taken into it', async (make, kind) => {
  const bucket = new Bucket();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(2000, 0, 'a'));
  await copyTo(db, make(), bucket, 'copy');
  const get = bucket.get;
  /** `takeFrom` with `fn` run once its first bytes are asked for. */
  const taking = async (taken, storage, fn) => {
    let ran;
    bucket.get = async function (...a) {
      bucket.get = get;
      ran = fn();
      await turns();
      return get.apply(this, a);
    };
    const took = await takeFrom(taken, storage, bucket, 'copy').then((t) => t, (e) => e.message);
    return [took, await ran];
  };
  const refused = (p) => p.then(() => 'done', (e) => e.message);
  let storage = make();
  let taken = await open();
  let [took, others] = await taking(taken, storage, () =>
    Promise.all([
      refused(persist(taken, storage)),
      refused(persist(taken, storage, { key: 'other' })),
      refused(checkpoint(taken, storage)),
      refused(maintain(taken, storage)),
      refused(copyTo(taken, storage, bucket, 'two')),
      refused(takeFrom(taken, storage, bucket, 'copy')),
      refused(Promise.resolve(due(taken, storage))),
    ]),
  );
  assert.equal(took, true);
  assert.equal(others.pop(), 'done');
  for (const o of others) assert.match(o, /is taking copy in/);
  assert.equal(bucket.objects.has('two'), false);
  assert.deepEqual(rows(await back(storage)), rows(db));
  taken.run(many(1, 2000, 'b'));
  await persist(taken, storage);
  assert.deepEqual(rows(await back(storage)), rows(taken));

  // A write made meanwhile, by a caller that held nothing back, is not
  // taken away: the copy is refused, and the write stored.
  storage = make();
  taken = await open();
  [took] = await taking(taken, storage, async () => taken.run('create collection u (n int)'));
  assert.match(took, /holds a database/);
  await persist(taken, storage);
  assert.deepEqual((await back(storage)).rows('get u count'), [{ count: 0 }]);

  // Let go of meanwhile: nothing stored, so what is restored after it is
  // the only one writing.
  storage = make();
  taken = await open();
  const empty = holding(storage, kind);
  [took] = await taking(taken, storage, () => release(taken));
  assert.match(took, /let go of/);
  assert.equal(holding(storage, kind), empty);
  await assert.rejects(persist(taken, storage), /let go of/);
});

each('storage that fails as a copy is taken in holds none of it', async (make, kind) => {
  const bucket = new Bucket();
  const db = await open();
  db.run('create collection t (n int, s text, e vector<8>)');
  db.run(many(1000, 0, 'a'));
  await copyTo(db, make(), bucket, 'copy');
  let failed = 0;
  for (let failAfter = 0; failAfter < 12; failAfter++) {
    const storage = make();
    storage.failAfter = failAfter;
    const taken = await open();
    const took = await takeFrom(taken, storage, bucket, 'copy', { piece: 32 * 1024 }).then(() => true, () => false);
    storage.failAfter = Infinity;
    const again = await open();
    assert.equal(await restore(again, storage), took, `failing after ${failAfter}`);
    if (took) assert.deepEqual(rows(again), rows(db));
    else {
      failed++;
      // Another `Fennec` takes it in after.
      const next = await open();
      assert.equal(await takeFrom(next, storage, bucket, 'copy'), true, `failing after ${failAfter}, then again`);
      assert.deepEqual(rows(await back(storage)), rows(db));
    }
  }
  assert.ok(failed >= 5, `only ${failed} takes were cut short`);
});

// Files a release's binaries wrote, as tests/compat keeps them: a server's,
// its replica's, which says it follows a primary, and the replica promoted,
// each with the history it was on; one with graphs, one with a last record a
// crash cut short. Taken in, each takes writes of its own. The first three
// hold text the module needs collation data for, and so are read twice: the
// load asks for the data once it met the text.
each('a file a server wrote is taken in', async (make, kind) => {
  const core = new URL('../../crates/fennec-core/', import.meta.url);
  /** A database whose clock stands, and which is handed the data it asks for. */
  const opened = async () => {
    const db = await Fennec.open(wasm, { collation: (name) => readFile(new URL(`src/collate/${name}.bin`, core)) });
    db.now = () => T0;
    return db;
  };
  const bucket = new Bucket();
  const get = bucket.get;
  let gets = 0;
  bucket.get = function (...a) {
    gets++;
    return get.apply(this, a);
  };
  const said = [];
  for (const name of ['server', 'replica', 'promoted', 'graph', 'torn-tail']) {
    const bytes = new Uint8Array(await readFile(new URL(`tests/compat/v0.2.0/${name}.fennec`, core)));
    bucket.objects.set(name, { bytes, etag: name });
    const file = await opened();
    await file.loadAsync(bytes);
    const was = history(file.snapshot());
    const storage = make();
    const taken = await opened();
    gets = 0;
    assert.equal(await takeFrom(taken, storage, bucket, name), true);
    said.push([was.following, was.lineage.length, gets]);
    const { lineage, following } = history(await holds(storage, kind));
    assert.equal(following, 0, `${name} follows no one`);
    assert.deepEqual(lineage.slice(0, -1), was.lineage, name);
    assert.equal(lineage.at(-1)[1], file.changeSeq, name);
    const names = file.schemas().map((c) => c.name);
    assert.ok(names.length > 0, name);
    taken.run('create collection own (n int); put own {n: 1}');
    await persist(taken, storage);
    const again = await opened();
    assert.equal(await restore(again, storage), true);
    for (const c of names) assert.deepEqual(again.rows(`get ${c}`), file.rows(`get ${c}`), `${name}: ${c}`);
    assert.deepEqual(again.rows('get own select n'), [{ n: 1 }]);
  }
  assert.deepEqual(said, [[0, 1, 2], [1, 1, 2], [0, 2, 2], [0, 0, 1], [0, 0, 1]], 'what each said before, and how often it was read');
  // Another put over it between the two reads is not the one asked for.
  const storage = make();
  const empty = holding(storage, kind);
  bucket.get = async function (...a) {
    const found = await get.apply(this, a);
    this.objects.set('server', { bytes: new Uint8Array(100), etag: 'another' });
    return found;
  };
  await assert.rejects(takeFrom(await opened(), storage, bucket, 'server'), /server was replaced while it was taken in/);
  assert.equal(holding(storage, kind), empty);
});
