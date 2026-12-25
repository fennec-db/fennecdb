// Stand-ins for a Durable Object's storage, for test.js and memory.mjs: each
// holds to the limits of the kind it stands for, counts the rows it writes
// as Cloudflare bills them, and can be made to stop after a number of
// operations, as storage that goes away part way would. Both keep an alarm
// as an object does, `setAlarm` billed as a row written and counted apart in
// `alarms`, and a `sync` a test can hold, as a flush waits to be durable
// (`Durable`). And for the copies, an R2 bucket (`Bucket`) with the
// `FixedLengthStream` its `put` asks for.

import assert from 'node:assert/strict';

/**
 * A key-value backed object's storage, in memory: a value of 128 KiB at
 * most, 128 keys a call, values cloned on the way in and out. Each key put
 * or deleted is a row written, each value handed out a row read (`reads`).
 * `failAfter` puts, it throws.
 */
/**
 * What both kinds share: the object's one alarm -- `getAlarm` a read,
 * `setAlarm` a row written, counted in `alarms` -- and `sync`, which
 * `holdSync` holds until the function it returns is called.
 */
class Durable {
  alarm = null;
  alarms = 0;
  #held = null;
  async sync() {
    await this.#held;
  }
  holdSync() {
    let open;
    this.#held = new Promise((r) => (open = r));
    return () => {
      this.#held = null;
      open();
    };
  }
  async getAlarm() {
    return this.alarm;
  }
  async setAlarm(at) {
    this.alarms++;
    this.alarm = typeof at === 'number' ? at : at.getTime();
  }
  async deleteAlarm() {
    this.alarm = null;
  }
}

export class Values extends Durable {
  map = new Map();
  puts = 0;
  rows = 0;
  reads = 0;
  failAfter = Infinity;
  async get(key) {
    this.reads++;
    return structuredClone(this.map.get(key));
  }
  async put(key, value) {
    if (++this.puts > this.failAfter) throw new Error('storage went away');
    const v = structuredClone(value);
    if (v instanceof Uint8Array) assert.ok(v.length <= 128 * 1024, `${key}: ${v.length} bytes`);
    this.map.set(key, v);
    this.rows++;
  }
  async delete(keys) {
    assert.ok(keys.length <= 128);
    for (const k of keys) this.rows += this.map.delete(k) ? 1 : 0;
  }
  async list({ prefix = '', start = '', limit = Infinity } = {}) {
    const keys = [...this.map.keys()].filter((k) => k.startsWith(prefix) && k >= start).sort().slice(0, limit);
    this.reads += keys.length;
    return new Map(keys.map((k) => [k, structuredClone(this.map.get(k))]));
  }
}

/**
 * A SQLite-backed object's storage: `sql.exec` and `transactionSync` over
 * node:sqlite, a BLOB of 2 MB at most, a statement's bindings at most 100.
 * Rows written are counted as workerd counts them under `wrangler dev`: a
 * row inserted or deleted one, a table made two, a table dropped none. Rows
 * read (`reads`) too, for the statements index.js makes: each a cursor
 * comes to, and for a sum every row of the table.
 * Each `exec` and each commit is an operation, and past `failAfter` of
 * them it throws; a transaction it stops is rolled back, and every `exec`
 * outside one is its own, as SQLite's autocommit has it.
 */
export class Rows extends Durable {
  ops = 0;
  rows = 0;
  reads = 0;
  failAfter = Infinity;
  #tx = false;

  constructor(DatabaseSync, file = ':memory:') {
    super();
    this.db = new DatabaseSync(file);
    const fake = this;
    this.sql = {
      exec(query, ...bindings) {
        fake.#op();
        assert.ok(bindings.length <= 100);
        for (const b of bindings) if (ArrayBuffer.isView(b)) assert.ok(b.byteLength <= 2_000_000, `a BLOB of ${b.byteLength} bytes`);
        const stmt = fake.db.prepare(query);
        if (/^\s*(SELECT|PRAGMA)\b/i.test(query)) {
          const summed = /\bsum\(.*\bFROM\s+(.*)$/i.exec(query);
          if (summed) fake.reads += fake.db.prepare(`SELECT count(*) AS n FROM ${summed[1]}`).get().n;
          return cursor(stmt.iterate(...bindings), () => (fake.reads += summed ? 0 : 1));
        }
        const { changes } = stmt.run(...bindings);
        fake.rows += /^\s*CREATE\b/i.test(query) ? 2 : /^\s*DROP\b/i.test(query) ? 0 : changes;
        return cursor([][Symbol.iterator]());
      },
    };
  }

  #op() {
    if (++this.ops > this.failAfter) throw new Error('storage went away');
  }

  transactionSync(fn) {
    assert.ok(!this.#tx, 'transactions do not nest');
    this.#tx = true;
    this.db.exec('BEGIN');
    try {
      const out = fn();
      this.#op();
      this.db.exec('COMMIT');
      return out;
    } catch (e) {
      this.db.exec('ROLLBACK');
      throw e;
    } finally {
      this.#tx = false;
    }
  }

  /** The tables there are, but SQLite's own. */
  tables() {
    return this.db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name").all().map((r) => r.name);
  }
}

/** The streams whose length is known, which is all `put` takes: a readable half of `FixedLengthStream`. */
const known = new WeakSet();

/**
 * A Worker's `FixedLengthStream`, which Node has none of: a stream told its
 * length first, that refuses a byte past it and an end before it.
 */
globalThis.FixedLengthStream ??= class FixedLengthStream extends TransformStream {
  constructor(length) {
    let left = length;
    super({
      transform(chunk, out) {
        left -= chunk.byteLength;
        if (left < 0) throw new TypeError('Attempt to write too many bytes through a FixedLengthStream.');
        // The bytes as they are now: the writer may use its buffer again.
        out.enqueue(new Uint8Array(chunk.slice()));
      },
      flush() {
        if (left > 0) throw new TypeError('FixedLengthStream did not see all expected bytes before close().');
      },
    });
    known.add(this.readable);
  }
};

/**
 * An R2 bucket's binding, in memory: `put` takes a stream whose length it
 * is told, whole or not at all, and `get` answers an object with its body a
 * stream of the pieces a network cuts it into, or with none where the
 * object is no longer the one its `etagMatches` names.
 */
export class Bucket {
  objects = new Map();
  /** How many bytes of a body `get` streams at once. */
  piece = 60_000;
  #puts = 0;

  async put(key, value) {
    if (value instanceof ReadableStream) {
      assert.ok(known.has(value), 'Provided readable stream must have a known length');
      const parts = [];
      for await (const part of value) parts.push(part);
      value = Buffer.concat(parts);
    }
    const object = { key, bytes: new Uint8Array(value), etag: `etag-${++this.#puts}` };
    this.objects.set(key, object);
    return { key, size: object.bytes.length, etag: object.etag };
  }

  async get(key, { onlyIf } = {}) {
    const object = this.objects.get(key);
    if (!object) return null;
    const { bytes, etag } = object;
    const head = { key, size: bytes.length, etag };
    if (onlyIf?.etagMatches !== undefined && onlyIf.etagMatches !== etag) return head;
    let at = 0;
    const { piece } = this;
    const body = new ReadableStream({
      pull(out) {
        if (at < bytes.length) out.enqueue(bytes.slice(at, (at += piece)));
        if (at >= bytes.length) out.close();
      },
    });
    return { ...head, body };
  }
}

/** A cursor as `sql.exec` gives one: rows as objects, or as arrays through `raw()`; `read` is told of each. */
function cursor(rows, read = () => {}) {
  const it = (function* () {
    for (const row of rows) {
      read();
      yield row;
    }
  })();
  return {
    [Symbol.iterator]: () => it,
    raw: () => (function* () {
      for (const row of it) yield Object.values(row);
    })(),
    one() {
      const { value, done } = it.next();
      assert.ok(!done, 'one row');
      return value;
    },
    toArray: () => [...it],
  };
}
