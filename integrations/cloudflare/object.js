// A whole fennecdb database behind HTTP, in a Durable Object:
//
//   export class Tenant extends FennecObject {}
//   export default front({ object: 'TENANT', token: (env) => env.FENNEC_HTTP_TOKEN });
//
// An object opens its database from its own storage at the first request,
// answers what fennec-server answers the same request -- status, bytes and
// headers -- and has what the request wrote in storage before the answer
// goes. What a server does and an object does not is refused in words, never
// passed over.
//
// Between two awaits of one request any other may run. Three rules keep them
// apart. A request runs on the module, and `persist` drains what it wrote, in
// one task, so no flush takes half of one. Whoever uses a database holds it
// (`#with`), and one let go of (`#retire`) is closed once nobody does. The
// next is opened after that, so two never write to one storage.

import { DurableObject } from 'cloudflare:workers';
import { Fennec, FennecError } from '@fennecdb/web';
import wasm from './fennec.wasm';
import { READS, Refused, answer, bodyOf, idOf, later, refusal, said, textsOf, unknown } from './answers.js';
import { CLAIMS } from './front.js';
import { maintain, persist, release, restore, schedule } from './index.js';

export { front } from './front.js';

/**
 * What a database is held to unless its class says otherwise, for one of 10
 * MB: an isolate has 128 MB, and the objects sharing it share that.
 */
const LIMITS = {
  /** The bytes its module's memory may grow to, the isolate's 128 MB where none is said. */
  memory: 64 << 20,
  /** The bytes of its live records, past which a write that adds is refused (507). */
  data: 10_000_000,
  /** The bytes of a read's answer (413). */
  answer: 1_000_000,
  /** The bytes of a request's body (413). */
  body: 1_000_000,
  /** The rows the statements of one request may examine (400). */
  rows: 1_000_000,
};

/** The limits of `object`, its class's `static limits` and its own over the defaults; `undefined` is none. */
function limitsOf(object) {
  const given = { ...object.constructor.limits, ...object.limits };
  for (const [k, v] of Object.entries(given)) {
    if (!Object.hasOwn(LIMITS, k)) throw new FennecError(`limits: there is no \`${k}\`: ${Object.keys(LIMITS).join(', ')}`);
    if (v !== undefined && !(Number.isSafeInteger(v) && v > 0)) throw new FennecError(`limits.${k} is a whole number from 1, or undefined for none, not ${v}`);
  }
  return { ...LIMITS, ...given };
}

/** The paths an object answers, and by which methods. */
const ROUTES = {
  '/query': ['POST'],
  '/batch': ['POST'],
  '/_schema': ['GET', 'HEAD'],
  '/_schema/plan': ['POST'],
  '/_schema/apply': ['POST'],
  '/_health': ['GET', 'HEAD'],
};

/** What a server does for a request sending each, said where the object refuses it. */
const NOT_HERE = {
  'fennec-wait': "holds a write at a fennec-server until it can be made; an object holds none: send it without a wait, and again",
  'fennec-after': 'has a replica wait for a write; an object is the one copy of its database, and reads what it wrote: send it without',
  'fennec-history': 'names the write a replica waits for; an object is the one copy of its database: send it without',
  'fennec-read': "sends a read to a replica, and an object has none: connect without `reads: 'nearest'`",
};

/** The server's words for a condition no statement holds a row to (fennec-http's `run_query` and `handle_for`). */
const IF_MATCH = 'If-Match holds a write to one row: PATCH, PUT or DELETE /<name>/<id>, never /query, /batch or /_call';
const SCHEMA_MATCH = 'If-Match and If-None-Match hold a write to one row: PATCH, PUT or DELETE /<name>/<id>, never /_schema';
const NONE_MATCH_WRITTEN = "If-None-Match on a write holds one row: PATCH, PUT or DELETE /<name>/<id>; at /query, /batch and /_call it is a read's poll";

/** The comment a server's `GET /_schema?as=fennecql` begins with (fennec-http's `with_id_note`). */
const ID_NOTE = '-- every row also has an `id`, an int the database makes: `where id = 1`\n';

/** An engine error's status by the kind its words start with, as fennec-http's `api::status_of` has it. */
const STATUS = { 'not found': 404, 'already exists': 409, duplicate: 409, unmet: 412, 'type error': 400, 'query error': 400, 'read only': 403, denied: 403 };

/**
 * Storage that failed after the writes were committed to it: they may be
 * there or not. Every other failure of `persist` comes before the commit, or
 * takes it back, and leaves nothing of the writes the call brought.
 */
class Unsure extends Error {}

/** The object's storage as the library takes it, with a failed `sync` told from the rest (`Unsure`). */
function told(storage) {
  return {
    get sql() {
      return storage.sql;
    },
    transactionSync: (fn) => storage.transactionSync(fn),
    sync: () =>
      storage.sync().catch((e) => {
        throw new Unsure(said(e), { cause: e });
      }),
    getAlarm: () => storage.getAlarm(),
    setAlarm: (at) => storage.setAlarm(at),
  };
}

/** The database that could not be opened, `cause` why: whoever asked for it did nothing yet. */
class Unopened extends Error {}

/** Whether a trap stopped `db`'s module (`guarded`, fennec.js): asked of it, not read off an error's words. */
function stopped(db) {
  try {
    db.changeSeq;
    return false;
  } catch {
    return true;
  }
}

export class FennecObject extends DurableObject {
  /** The database, as the promise of it: opened once, by whichever call found none. */
  #opening = null;
  /** The end of the one let go of, which the next is opened after. */
  #leaving = null;
  /** What it is held to, read at the first call: a subclass's own `limits` are set after this constructor. */
  #limits = null;
  #storage;

  constructor(ctx, env) {
    super(ctx, env);
    this.#storage = told(ctx.storage);
  }

  /**
   * One request to the database, answered as fennec-server answers it. Once
   * begun it is seen to its end whether or not its client stays
   * (`waitUntil`): what it wrote is stored, and the database it held is given
   * back, which one let go of waits for.
   */
  async fetch(request) {
    const id = idOf(request);
    const answered = this.#answered(request).catch((e) => {
      if (e instanceof Refused) return e.response;
      this.#log(`${id}: ${e?.stack ?? e}`);
      return unknown(`the object failed as it answered (${said(e)}): the request may have run. Read back what it wrote`);
    });
    this.ctx.waitUntil(answered);
    const res = await answered;
    res.headers.set('x-request-id', id);
    return request.method === 'HEAD' ? new Response(null, res) : res;
  }

  /**
   * `fn(db)`, for a method of the class's own: the database held as a request
   * holds it, and what `fn` wrote stored before this resolves. `fn` may
   * await, but not on this object's `use` or `fetch`: were the database let
   * go of meanwhile, each would wait for the other.
   */
  use(fn) {
    return this.#with(async (kept) => {
      let out;
      let failed = null;
      try {
        out = await fn(kept.db);
      } catch (e) {
        // A statement that failed may follow ones that wrote.
        failed = { e };
      }
      try {
        if (stopped(kept.db)) throw failed?.e ?? new FennecError('the module stopped: nothing since the last write stored is kept');
        await this.#persist(kept);
        await this.#schedule(kept);
      } catch (e) {
        this.#retire(kept);
        throw e;
      }
      if (failed) throw failed.e;
      return out;
    });
  }

  /**
   * The object's alarm, which `schedule` sets once something is due: rows
   * past their time deleted, an image written, the module's dead records let
   * go of. Thrown, Cloudflare tries it again, over the database opened again
   * where it was the storage that failed.
   */
  alarm() {
    return this.#with(async (kept) => {
      if (empty(kept)) return;
      // `maintain` sets the next one itself.
      kept.scheduled = true;
      let done;
      try {
        done = await maintain(kept.db, this.#storage);
      } catch (e) {
        this.#retire(kept);
        throw e;
      }
      if (done.reload) this.#retire(kept);
      // What it did is stored, and no alarm was set for what comes next.
      if (done.error) throw done.error;
    });
  }

  // ------------------------------------------------------- one request

  async #answered(request) {
    const { method, headers } = request;
    const url = new URL(request.url);
    const path = `/${url.pathname.split('/').filter(Boolean).join('/')}`;
    routed(method, path);
    const polled = conditions(headers, method, path);
    const claims = claimsOf(headers);
    if (claims && path.startsWith('/_schema')) {
      throw new Refused(refusal(403, "the schema is the database's token's: a user calls named statements, `call <name> $1` at /query"));
    }
    if (path === '/_health') return this.#request(() => answer(200, '{"ok":true}'));
    const body = method === 'POST' ? await this.#body(request) : null;
    if (path.startsWith('/_schema')) return this.#run(path, (db) => schema(db, path, url.searchParams, body));
    const key = headers.get('idempotency-key') ?? undefined;
    // `request` takes no claims that are undefined.
    const sent = claims ? { key, claims } : { key };
    return this.#run(path, (db) => (polled && notPolled(db, path, body)) || db.request(path.slice(1), body, sent), key);
  }

  /** The request's body, read before a database is held: a client sending one slowly holds none up. */
  async #body(request) {
    let most;
    try {
      most = (this.#limits ??= limitsOf(this)).body ?? Infinity;
    } catch (e) {
      throw new Refused(refusal(500, said(e)));
    }
    return bodyOf(request, most).catch((e) => {
      throw e instanceof Refused ? e : new Refused(refusal(400, `the body did not come whole (${said(e)}), and nothing of the request ran`));
    });
  }

  /** `fn(kept)` as `#with` has it, or the refusal of a request that found no database could be opened: nothing of it ran. */
  #request(fn) {
    return this.#with(fn).catch((e) => {
      if (!(e instanceof Unopened)) throw e;
      this.#log(`${e.message}: ${e.cause?.stack ?? e.cause}`);
      // What the module refuses is as it is however often it is asked; what
      // the storage does may pass.
      return e.cause instanceof FennecError ? refusal(500, e.message) : later(e.message);
    });
  }

  /**
   * `run(db)`, a request's work as `{status, body, seq, wrote, replayed}`,
   * and its answer once what it wrote is stored, and what it read of others'
   * writes still on their way: a replay of a key whose first try is among
   * them waits for that one, and is told what became of it.
   */
  #run(path, run, key) {
    return this.#request(async (kept) => {
      let did = null;
      let failed = null;
      try {
        did = run(kept.db);
      } catch (e) {
        if (stopped(kept.db)) {
          // Nothing of it was drained, so nothing of it is kept. No wait is
          // named: sent again, it would stop the next module too.
          this.#retire(kept);
          this.#log(`a request stopped the module: ${e?.stack ?? e}`);
          return refusal(500, `the request stopped the database's module, and nothing of it was kept (${said(e)}): the database is opened again as it was stored`);
        }
        failed = e;
      }
      let wrote;
      try {
        // In the task the request ran in: what is drained is its own alone.
        wrote = await this.#persist(kept);
      } catch (e) {
        this.#retire(kept);
        this.#log(`not stored: ${e?.stack ?? e}`);
        return unstored(e, failed ? { wrote: true } : did, key);
      }
      // The answer does not wait for the alarm: one not set fails nothing,
      // and the next request sets it.
      if (wrote > 0 || !kept.scheduled) this.ctx.waitUntil(this.#schedule(kept).catch((e) => this.#log(`no alarm set: ${e?.stack ?? e}`)));
      if (!failed) return written(did, path, kept.version);
      if (wrote > 0) return unknown(`the request was made, and its answer could not be (${said(failed)}). Read back what it wrote`);
      return refusal(500, said(failed));
    });
  }

  // ------------------------------------------------- the database held

  /**
   * `fn(kept)` with the database held until it ends. Found open, held and
   * handed to `fn` in one task: given back to a caller to use, another
   * request's trap came in between, and the requests beside it each ran on a
   * module that had stopped.
   */
  async #with(fn) {
    for (;;) {
      if (this.#leaving) {
        await this.#leaving;
        continue;
      }
      const kept = await (this.#opening ??= this.#open());
      // Let go of while this call waited: the one opened after it.
      if (kept.gone) continue;
      kept.holders++;
      try {
        return await fn(kept);
      } finally {
        if (--kept.holders === 0) kept.idle?.();
      }
    }
  }

  /**
   * Lets a database its caller holds go: one whose writes were not stored,
   * whose module stopped, or whose memory holds more dead records than it is
   * worth. The calls holding it finish, a write on its way to storage among
   * them; then it is released, so that nothing of it is stored after, and
   * closed; and the next call opens another from the storage.
   */
  #retire(kept) {
    if (kept.gone) return;
    kept.gone = true;
    this.#opening = null;
    this.#leaving = (async () => {
      await new Promise((idle) => (kept.idle = idle));
      try {
        await release(kept.db);
        kept.db.close();
      } catch (e) {
        this.#log(`closed: ${e?.stack ?? e}`);
      }
      // Its module's memory goes before the next one's comes: both stand in
      // the isolate's 128 MB.
      kept.db = null;
      this.#leaving = null;
    })();
  }

  /**
   * The database opened from storage, every other event held back meanwhile.
   * A failure is carried out of the callback rather than thrown in it:
   * thrown, it resets the object, and the requests in it are told nothing.
   */
  #open() {
    const opening = this.ctx.blockConcurrencyWhile(() => this.#restored().then((kept) => ({ kept }), (cause) => ({ cause }))).then(({ kept, cause }) => {
      if (kept) return kept;
      if (this.#opening === opening) this.#opening = null;
      throw new Unopened(`the database did not open: ${said(cause)}`, { cause });
    });
    return opening;
  }

  async #restored() {
    const { memory = 128 << 20, answer, rows, data } = (this.#limits ??= limitsOf(this));
    const db = await Fennec.open(wasm, { memory });
    try {
      db.hold({ answer, rows, data });
      const stored = await restore(db, this.#storage);
      return { db, version: db.version, fresh: !stored, scheduled: false, holders: 0, gone: false, idle: null };
    } catch (e) {
      db.close();
      throw e;
    }
  }

  /**
   * What was written stored, to the bytes of it: 0 for a call that wrote
   * nothing. A database nobody wrote to stores nothing: `persist` begins
   * with an image, so a read of a name spelt wrong wrote three rows.
   */
  async #persist(kept) {
    if (empty(kept)) return 0;
    kept.fresh = false;
    return persist(kept.db, this.#storage);
  }

  /**
   * The alarm set for what is due: after a write, and at the first request
   * of a database opened again. One only read since has an image owed that
   * no write will see to, or lost the alarm a reset came before. Not as it
   * opens: an alarm that woke the object reads none set, and another was set
   * beside it for the work it was about to do.
   */
  async #schedule(kept) {
    if (kept.gone || kept.fresh) return;
    kept.scheduled = true;
    try {
      await schedule(kept.db, this.#storage);
    } catch (e) {
      kept.scheduled = false;
      throw e;
    }
  }

  #log(what) {
    console.error(`fennecdb: ${this.ctx.id?.name ?? this.ctx.id}: ${what}`);
  }
}

/** Whether nothing was ever written to a database its storage held nothing for. */
const empty = (kept) => kept.fresh && kept.db.changeSeq === 0;

/** Refuses a path an object does not answer, and a method the path does not take. */
function routed(method, path) {
  const methods = ROUTES[path];
  if (methods?.includes(method)) return;
  if (path.startsWith('/_schema')) throw new Refused(refusal(404, 'the schema is GET /_schema, POST /_schema/plan or /_schema/apply'));
  if (methods) throw new Refused(refusal(405, `${path} takes ${methods.join(' and ')}`, {}, { allow: methods.join(', ') }));
  const instead = /^\/[^/]+\/changes$/.test(path) ? ' A live query over an object asks again: live(query, cb, { poll: 1000 }).' : '';
  // Not 404, which a client of the REST paths reads as a row that is not there.
  throw new Refused(refusal(501, `${method} ${path} is a fennec-server's: an object answers ${Object.keys(ROUTES).join(', ')}.${instead}`));
}

/**
 * Refuses a header that asks what an object does not do: passed over, a held
 * write came back at once as if there were nothing to take, and a write sent
 * as conditional was made as one that is not. Whether the request is a poll
 * (`If-None-Match`, which `live`'s `{ poll }` sends every round): an object
 * gives no tag, so none it is sent matches, and the read runs.
 */
function conditions(headers, method, path) {
  let polled = false;
  for (const [name] of headers) {
    if (!/^(?:fennec|if)-/.test(name) || name === CLAIMS) continue;
    const statement = path === '/query' || path === '/batch';
    if (name === 'if-none-match' && statement) polled = true;
    else if (name === 'if-none-match' && method !== 'POST') continue;
    else if (name === 'if-match' && statement) throw new Refused(refusal(400, IF_MATCH));
    else if ((name === 'if-match' || name === 'if-none-match') && method === 'POST') throw new Refused(refusal(400, SCHEMA_MATCH));
    else {
      const shown = name.replace(/(?:^|-)./g, (c) => c.toUpperCase());
      throw new Refused(refusal(501, `${shown} ${NOT_HERE[name] ?? 'asks what an object does not do'}`));
    }
  }
  return polled;
}

/** The claims of the user the Worker checked, or undefined for the holder of the database's token. */
function claimsOf(headers) {
  const text = headers.get(CLAIMS);
  if (text === null) return undefined;
  let claims = null;
  try {
    claims = JSON.parse(text);
  } catch {
    // refused below
  }
  if (claims === null || typeof claims !== 'object' || Array.isArray(claims)) throw new Refused(refusal(400, 'Fennec-Claims is a JSON object'));
  return claims;
}

/**
 * `/_schema`, `/_schema/plan` and `/_schema/apply`, as fennec-http's
 * `handle_schema` and `apply_schema` answer the server's own token.
 */
function schema(db, path, query, body) {
  const done = (status, o, more) => ({ status, body: JSON.stringify(o), seq: null, wrote: false, ...more });
  const mode = path === '/_schema/apply' ? 'apply' : query.getAll('mode').includes('follow') ? 'follow' : 'plan';
  try {
    if (path === '/_schema') {
      const text = query.get('as') === 'fennecql';
      const described = db.describe(text ? 'fennecql' : 'json');
      if (text && described.fennecql) described.fennecql = ID_NOTE + described.fennecql;
      return done(200, described);
    }
    // Bytes that are no UTF-8 are no description, as a server has it.
    let asked = '';
    try {
      asked = new TextDecoder('utf-8', { fatal: true, ignoreBOM: true }).decode(body);
    } catch {
      // refused by the engine, in its words
    }
    const plan = db.checkSchema(asked, mode);
    if (mode !== 'apply') return done(200, plan);
    if (plan.refusals.length) return done(409, plan);
    return done(200, plan, { seq: db.changeSeq, wrote: plan.applied });
  } catch (e) {
    if (!(e instanceof FennecError) || stopped(db)) throw e;
    // A comparison refuses a description it cannot read and nothing else,
    // in words that name no kind.
    if (mode === 'follow') return done(400, { error: e.message });
    const [, kind, why] = /^([a-z ]+): ([\s\S]*)$/.exec(e.message) ?? [];
    if (kind === 'quota') {
      const [, quota, words] = /^([a-z_]+): ([\s\S]*)$/.exec(why) ?? [];
      return done(507, quota ? { error: words, quota } : { error: why });
    }
    return done(STATUS[kind] ?? 500, { error: why ?? e.message });
  }
}

/**
 * The refusal of a poll that is none, or null for one that is: a text that
 * reads, or the call of a statement the database lists as writing nothing.
 * The write is refused before it is made, as a server refuses it.
 */
function notPolled(db, path, body) {
  const refused = (why) => ({ status: 400, body: JSON.stringify({ error: why }), seq: null, wrote: false, replayed: false });
  const texts = textsOf(path, body);
  if (!texts) return refused("If-None-Match is a read's poll, and the body holds no statement that could be read");
  let writes = null;
  for (const text of texts) {
    if (READS.test(text)) continue;
    const name = /^\s*call\s+([\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*)/iu.exec(text)?.[1];
    writes ??= new Map(name && db.rows('statements').map((s) => [s.name, s.writes]));
    // One there is none of goes on, to be told so.
    if (!name || writes.get(name)) return refused(NONE_MATCH_WRITTEN);
  }
  return null;
}

/** The answer of a request that ran, its writes stored, under the headers a server sends with it. */
function written({ status, body, seq, replayed }, path, version) {
  const headers = {};
  if (seq !== null && seq !== undefined) headers['fennec-seq'] = String(seq);
  if (replayed) headers['idempotent-replayed'] = 'true';
  const told = status < 300 ? null : JSON.parse(typeof body === 'string' ? body : new TextDecoder().decode(body));
  if (told?.quota) headers['fennec-quota'] = told.quota;
  // A statement's answer, and where a batch stopped: a server names itself
  // on no other.
  if (!path.startsWith('/_schema') && !replayed && (!told || (path === '/batch' && 'completed' in told))) headers['x-fennecdb-version'] = version;
  return answer(status, body, headers);
}

/**
 * What a request is told whose database could not store what it holds. A
 * write is unknown only where the storage failed past its commit, and there
 * a client is not told to come back: it would make it twice. In every other
 * case nothing of the request was kept, whatever it was, and any client may
 * send it again.
 *
 * The library throws what the storage did to the writes of the flush that
 * failed, and its own error, the storage's its `cause`, to the calls behind
 * it: a write there was never written. A replay behind it is of a write that
 * was in it.
 */
function unstored(e, did, key) {
  const why = said(e.cause ?? e);
  const unsure = did.replayed ? e instanceof Unsure || e.cause instanceof Unsure : did.wrote && e instanceof Unsure;
  if (!unsure) {
    return later(`the database could not store what it holds (${why}), and nothing of this request was kept: it is opened again as it was stored`);
  }
  const next = key ? 'Send it again with the same Idempotency-Key: it is made once' : 'Read it back before sending it again';
  return unknown(`the write was handed to the object's storage, which failed before it said the write is kept (${why}). ${next}`, did.seq == null ? {} : { seq: did.seq });
}
