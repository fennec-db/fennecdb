// A database over a Durable Object's own module (`make wasm-object`), for
// object.js alone: a request's body answered as fennec-server answers it,
// what the database is held to, a schema followed. Apart from the page's
// client (@fennecdb/web), which every app bundles and which has none of
// these calls: it opens the module's instance, made here, and lends its
// exports, each guarded, and how it hands bytes over (`LENT`).

import { Fennec, FennecError } from '@fennecdb/web';
import { exactly } from './answers.js';

/** The opening `Fennec` has for this file: of a database, its module's exports, its handle, and `write` and `read` of its bytes. */
const LENT = Symbol.for('fennecdb.module');

const enc = new TextEncoder();
const dec = new TextDecoder();

/** The least a module's memory may be bound to, and the most there is. */
const LEAST = 24 << 20;
const MOST = 2 ** 32;

/** Whether a trap stopped `db`'s module (`guarded`, fennec.js): asked of it, not read off an error's words. */
export function stopped(db) {
  try {
    db.changeSeq;
    return false;
  } catch {
    return true;
  }
}

/**
 * The module over a memory made here, which it cannot say itself how far it
 * may grow, as a `Fennec` with the calls below. `memory` is the bytes the
 * database is to open in, by which the module refuses, in words, a write that
 * would leave it no room to; `room`, `memory` where not said, those it can
 * truly grow to (`#restored`, object.js), by which it refuses a read or a
 * compact (`fennec_bound`).
 */
export async function open(wasm, { memory, room = memory, ...opts } = {}) {
  if (!Fennec[LENT]) throw new FennecError('the @fennecdb/web installed is older than this package takes: install the version it was published with');
  if (memory === undefined) throw new FennecError('this fennec.wasm imports its memory: say how far it may grow, `open(wasm, { memory: 64 << 20 })`');
  const module = wasm instanceof WebAssembly.Module ? wasm : await WebAssembly.compile(wasm);
  if (!WebAssembly.Module.imports(module).length) throw new FennecError("`memory` bounds a Durable Object's module: this fennec.wasm makes its own");
  // It holds 4 MiB aside to refuse from once it takes 16 (`RESERVE_FROM`,
  // crates/fennec-wasm/src/lib.rs), and keeps 8 for what it stored to open in
  // again (`TO_OPEN`, object.rs): with less than 24 it may hold none.
  for (const most of [memory, room]) {
    if (!(Number.isInteger(most) && most >= LEAST && most <= MOST)) throw new FennecError(`memory is a whole number of bytes from ${LEAST} to ${MOST}, not ${String(most)}`);
  }
  // The 32 pages it begins at are the Makefile's `--initial-memory`.
  const instance = await WebAssembly.instantiate(module, { env: { memory: new WebAssembly.Memory({ initial: 32, maximum: Math.floor(room / 65536) }) } });
  // And a number of its own to hash by, which it cannot draw: no caller may
  // know which keys fall together (`maps::keyed`).
  instance.exports.fennec_bound(memory, room, ...crypto.getRandomValues(new Uint32Array(4)));
  const db = await Fennec.open(instance, opts);
  const plan = db.checkSchema.bind(db);
  return Object.assign(db, {
    hold: (limits) => hold(db, limits),
    request: (kind, body, sent) => request(db, kind, body, sent),
    checkSchema: (description, mode) => (mode === 'follow' ? follow(db, description) : plan(description, mode)),
  });
}

/** `opts` held to `names`: one misspelt, `claim`, would have run as the server's own. */
function only(call, opts, names) {
  for (const k of Object.keys(opts)) if (!names.includes(k)) throw new FennecError(`${call} takes ${names.join(', ')}, not ${k}`);
}

const LIMITS = ['answer', 'rows', 'data'];

/**
 * What the database is held to, each a whole number from 1, or left out for
 * no limit; said again, all three are. `answer`: the bytes of a read's
 * answer, past which it is a 413. `rows`: those the statements of one
 * `request` may examine, past which it is a 400. `data`: the bytes of the
 * live records, past which a write that adds is a 507 while a delete, a drop
 * and a read go on: a collection counts 1 KiB and 128 bytes a field, a named
 * statement 1 KiB and its text five times. The keys kept (`Idempotency-Key`)
 * are held to a quarter as many, apart.
 */
function hold(db, limits = {}) {
  only('hold', limits, LIMITS);
  const said = LIMITS.map((name) => {
    const n = limits[name] ?? 0;
    if (limits[name] !== undefined && !(Number.isSafeInteger(n) && n > 0)) throw new FennecError(`hold: ${name} is a whole number from 1, or left out for no limit, not ${String(limits[name])}`);
    return n;
  });
  const [wasm, handle] = Fennec[LENT](db);
  wasm.fennec_hold(handle, ...said);
}

/** Claims as the JSON they came in, read as an object's already: read into numbers, an int past 2^53 was another. */
export class Checked {
  constructor(text) {
    this.text = text;
  }
}

/**
 * A request's key behind its length, all ones for none, and its claims as JSON
 * (`Sent::read`, object.rs). `claimed`: claims were named, undefined or not --
 * a caller whose check of a token gave nothing would have run as the server's
 * own.
 */
function carried({ key, claims }, claimed) {
  if (key != null && typeof key !== 'string') throw new FennecError('request: the key is a text');
  // Asked of what goes in: a `toJSON` may answer anything.
  const said = claimed ? claims instanceof Checked ? claims.text : exactly(claims) : '';
  if (claimed && !said?.startsWith('{')) throw new FennecError("request: the claims are an object, or left out for the server's own token");
  const k = enc.encode(key ?? '');
  const c = enc.encode(said);
  const out = new Uint8Array(4 + k.length + c.length);
  new DataView(out.buffer).setUint32(0, key == null ? 0xffffffff : k.length, true);
  out.set(k, 4);
  out.set(c, 4 + k.length);
  return out;
}

/**
 * What `fennec-server` answers the body of a `POST /query` or `/batch`, as
 * `{status, body, seq, wrote, replayed}`: its status and bytes, no number of
 * either ever JavaScript's, which holds none past 2^53; what it sends as
 * `Fennec-Seq`, or null; whether anything landed that has to be stored before
 * the answer goes; whether it is the answer kept for its key.
 *
 * `key` is the request's `Idempotency-Key`, null as a header not sent: the
 * write and its answer land in one block, and with another body it is a 422.
 * `claims` are those of a token the caller verified: the body is then one
 * `call <name> $1` with no `as` of its own, and runs with these; anything else
 * is a 403. Left out, it runs with the authority of the server's own token.
 *
 * A trap stops the module: this and every later call throws, and the database
 * is opened again from what was stored.
 */
function request(db, kind, body, opts = {}) {
  only('request', opts, ['key', 'claims']);
  const which = ['query', 'batch'].indexOf(kind);
  if (which < 0) throw new FennecError(`request: 'query' or 'batch', not ${String(kind)}`);
  const beside = carried(opts, 'claims' in opts);
  const text = body instanceof ArrayBuffer ? new Uint8Array(body) : body;
  if (typeof text !== 'string' && !(text instanceof Uint8Array)) throw new FennecError('request: the body is a text or its bytes');
  const [wasm, handle, write, read] = Fennec[LENT](db);
  const handed = [];
  let at;
  try {
    for (const b of [text, beside]) handed.push(write(b));
    at = wasm.fennec_request(handle, which, ...handed.flat(), db.now());
  } catch (e) {
    // No room for the body: refused as a write is, nothing run.
    if (handed.length > 1 || !(e instanceof FennecError) || stopped(db)) throw e;
    return { status: 507, body: enc.encode(JSON.stringify({ error: `the module's memory has no room for the request: ${e.message}` })), seq: null, wrote: false, replayed: false };
  } finally {
    for (const [p, n] of handed) wasm.fennec_free(p, n || 1);
  }
  // The answer's body behind its head (`HEAD`, object.rs).
  const b = read(at);
  const head = new DataView(b.buffer);
  const [status, flags, answer] = [head.getUint16(0, true), b[2], b.slice(12)];
  if (!status) throw new FennecError(JSON.parse(dec.decode(answer)).error);
  return { status, body: answer, seq: flags & 4 ? head.getFloat64(4, true) : null, wrote: (flags & 1) > 0, replayed: (flags & 2) > 0 };
}

/** What `POST /_schema/plan?mode=follow` answers: whether what the code declares is what the database has. */
function follow(db, description) {
  const [wasm, handle, write, read] = Fennec[LENT](db);
  const [p, l] = write(typeof description === 'string' ? description : JSON.stringify(description));
  let out;
  try {
    out = JSON.parse(dec.decode(read(wasm.fennec_schema(handle, p, l, 2, db.now()))));
  } finally {
    wasm.fennec_free(p, l || 1);
  }
  if (out.kind === 'error') throw new FennecError(out.message);
  return out;
}
