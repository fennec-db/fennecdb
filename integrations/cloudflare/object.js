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
import { FennecError } from '@fennecdb/web';
import wasm from './fennec.wasm';
import { BEFORE, BODY, READS, Refused, answer, bodyOf, idOf, later, pathOf, refusal, said, textsOf, unknown } from './answers.js';
import { CLAIMS } from './front.js';
import { alarmBy, compacted, imageNow, loose, maintain, persist, rang, release, restore, schedule, setShort, shortOf } from './index.js';
import { Checked, open, stopped } from './module.js';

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
  /** The bytes of a read's answer, or of all a batch's reads together (413). */
  answer: 1_000_000,
  /** The bytes of a request's body (413). */
  body: BODY,
  /** The rows the statements of one request may examine (400). */
  rows: 1_000_000,
};

/**
 * The memory a database is opened in once its own was refused it (`#restored`):
 * the most that leaves an isolate's 128 MB some 10 for the code, the glue and
 * the rows on their way, 2 MB each. Of 60 MB stored, 3 000 vectors of 768
 * dimensions took 94 to be compacted and 18 000 of 128 took 107.
 */
const ROOM = 112 << 20;

/**
 * What linking a vector of 128 dimensions takes on Cloudflare, in ms, and the
 * time one event may spend on it, of the 30 s it has: past that the compact is
 * left to the alarm, an event of its own.
 */
const LINK = 0.7;
const SPEND = 20_000;

/**
 * How often a compact of the same bytes is begun, and how long after the last
 * begun. One cut off -- its processor time, a deploy, a neighbour that filled the
 * isolate -- may end the next time; begun once for good, a database that would
 * have been compacted to 6.6 MB of its 16.9 took no more writes.
 */
const TRIES = 4;
const PAUSE = 3_600_000;

/** When the next compact of the bytes `was` speaks of is due, or null for never. */
const dueOf = (was) => (!was?.tried ? Date.now() : was.tried < TRIES ? was.at + PAUSE : null);

/** Null for what the module refused for its memory, or was stopped by it; anything else -- a file it cannot read, the storage -- thrown on. */
function ifNoRoom(e) {
  if (e instanceof FennecError && /^quota: |has no room|no room for an image|the module stopped/.test(e.message)) return null;
  throw e;
}

const mb = (bytes) => `${(bytes / 1e6).toFixed(1)} MB`;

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

/** The database that could not be opened, `cause` why: whoever asked for it did nothing yet. */
class Unopened extends Error {}

export class FennecObject extends DurableObject {
  /** The database, as the promise of it: opened once, by whichever call found none. */
  #opening = null;
  /** The end of the one let go of, which the next is opened after. */
  #leaving = null;
  /** What it is held to, read at the first call: a subclass's own `limits` are set after this constructor. */
  #limits = null;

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
   * holds it, and what `fn` wrote stored before this resolves. Where it
   * rejects with an `outcome` of `'unknown'` the storage failed past its
   * commit, and what `fn` wrote may be kept or not. `fn` may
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
      } catch (e) {
        this.#retire(kept);
        throw e;
      }
      // What it wrote is stored, whatever becomes of the alarm: the next
      // request sets one that was not.
      await this.#schedule(kept).catch((e) => this.#log(`no alarm set: ${e?.stack ?? e}`));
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
  async alarm() {
    // Opened again in this event, which has no one waiting, rather than in the
    // next request's; and what is due of it asked, whose alarm the net's was set over.
    if (await this.#maintained(!this.#opening)) await this.#with((kept) => this.#schedule(kept));
  }

  /** The alarm's work, `woke` where the database is opened for it; whether it is to be opened again. */
  #maintained(woke) {
    return this.#with(async (kept) => {
      if (empty(kept)) return false;
      if (kept.loose !== null && kept.loose <= Date.now()) {
        // Left to it by the opening (`#restored`), whose own event it is not to
        // be: where this one opened it, the alarm set there rings after it.
        if (woke) return false;
        kept.loose = null;
        rang(this.ctx.storage);
        const bytes = await this.#compacted(kept, true);
        this.#log(bytes ? `compacted to ${mb(bytes)}, to be opened in its own memory again` : 'not compacted: it goes on in the larger memory');
        if (bytes || stopped(kept.db)) {
          this.#retire(kept);
          return true;
        }
      }
      // `maintain` sets the next one itself.
      kept.scheduled = true;
      let done;
      try {
        done = await maintain(kept.db, this.ctx.storage);
      } catch (e) {
        this.#retire(kept);
        throw e;
      }
      // No room for the image that would leave out what is dead: opened in a
      // larger memory, as one that no longer opens in its own is.
      const short = done.refused && !kept.larger && this.#limits.memory < ROOM;
      if (short) await setShort(this.ctx.storage, 0);
      if (done.reload || short) this.#retire(kept);
      else if (kept.loose !== null) await alarmBy(this.ctx.storage, kept.loose);
      // What it did is stored, and no alarm was set for what comes next.
      if (done.error) throw done.error;
      return short;
    });
  }

  // ------------------------------------------------------- one request

  async #answered(request) {
    const { method, headers } = request;
    const url = new URL(request.url);
    const path = pathOf(url.pathname);
    routed(method, path);
    const polled = conditions(headers, method, path);
    const claims = claimsOf(headers);
    if (claims && path.startsWith('/_schema')) {
      throw new Refused(refusal(403, "the schema is the database's token's: a user calls named statements, `call <name> $1` at /query"));
    }
    if (path === '/_health') return this.#request(() => answer(200, '{"ok":true}'));
    asked(path, url.searchParams);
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
   * Lets a database go: one whose writes were not stored,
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
      if (kept.holders) await new Promise((idle) => (kept.idle = idle));
      await this.#closed(kept);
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

  /**
   * The database in the memory it is held to; or, where it was refused that, in
   * a larger one (`ROOM`), compacted, stored so and opened again as ever. Where
   * it still does not open it goes on in the larger: what reads, deletes and
   * drops is answered, and what adds is refused, the module having been told
   * how much the database is held to beside how much there is (`open`).
   *
   * The event may be ended for its processor time at any step, and the next
   * goes on from there: what was refused is in storage (`shortOf`), and an
   * image with its vectors linked before the compact links them again.
   */
  async #restored() {
    const { storage } = this.ctx;
    const { memory = 128 << 20 } = (this.#limits ??= limitsOf(this));
    if (memory >= ROOM) return this.#opened(memory);
    const was = shortOf(storage);
    if (!was) {
      const kept = await this.#opened(memory).catch(ifNoRoom);
      if (kept) return kept;
      await setShort(storage, 0);
    }
    let kept = await this.#opened(memory, ROOM);
    let said = 'it goes on there';
    try {
      const due = dueOf(was);
      const more = due === null || kept.fresh ? null : loose(kept.db);
      const later = due > Date.now();
      kept.tried = was?.tried ?? 0;
      // Its vectors linked are stored first, for the event after this one.
      if (more?.links && more.linked && !later) await imageNow(kept.db);
      if (more && (later || (more.links && (more.linked * (was ? 1 : 2) + more.links) * LINK > SPEND))) {
        kept.loose = due;
        await alarmBy(storage, due);
        said = later ? 'a compact of it did not end, and its alarm begins another' : 'its alarm compacts it';
      } else if (more) {
        const bytes = await this.#compacted(kept, more.links > 0);
        said = bytes ? `compacted to ${mb(bytes)}, it goes on there` : 'not compacted, it goes on there';
        if (bytes || stopped(kept.db)) {
          await this.#closed(kept);
          const own = bytes ? await this.#opened(memory).catch(ifNoRoom) : null;
          if (own) said = `compacted to ${mb(bytes)}, it opens in its own again`;
          else if (bytes) await setShort(storage, TRIES);
          kept = own ?? (await this.#opened(memory, ROOM));
        }
      }
    } catch (e) {
      if (kept.db) await this.#closed(kept);
      throw e;
    }
    this.#log(`the database had no room to open in the ${memory >> 20} MiB it is held to, and was opened in ${ROOM >> 20}: ${said}`);
    return kept;
  }

  /** The database in a memory of `room` bytes, told of `memory`. */
  async #opened(memory, room) {
    const { answer, rows, data } = this.#limits;
    const db = await open(wasm, { memory, room });
    try {
      db.hold({ answer, rows, data });
      const stored = await restore(db, this.ctx.storage);
      return { db, version: db.version, fresh: !stored, scheduled: false, holders: 0, gone: false, idle: null, larger: room > memory, loose: null, tried: 0 };
    } catch (e) {
      db.close();
      throw e;
    }
  }

  /**
   * The database stored with nothing in it but what is alive, its graphs
   * linked again where they are `worn`: resolves to its bytes, 0 where the
   * module refused it or stopped. Said first to have been tried: ended half
   * way, it is not begun again on the same bytes before `PAUSE`.
   */
  async #compacted(kept, worn) {
    const { db } = kept;
    await setShort(this.ctx.storage, ++kept.tried);
    const bytes = (await (worn ? compacted(db) : imageNow(db)).catch(ifNoRoom)) ?? 0;
    // As many bytes may be other ones.
    if (bytes) await setShort(this.ctx.storage, null);
    return bytes;
  }

  /** `kept` closed, nothing of it stored after, and its module's memory let go before the next one's comes: both stand in the isolate's 128 MB. */
  async #closed(kept) {
    try {
      await release(kept.db);
      kept.db.close();
    } catch (e) {
      this.#log(`closed: ${e?.stack ?? e}`);
    }
    kept.db = null;
  }

  /**
   * What was written stored, to the bytes of it: 0 for a call that wrote
   * nothing. A database nobody wrote to stores nothing: `persist` begins
   * with an image, so a read of a name spelt wrong wrote three rows.
   */
  async #persist(kept) {
    if (empty(kept)) return 0;
    kept.fresh = false;
    return persist(kept.db, this.ctx.storage);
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
      await schedule(kept.db, this.ctx.storage);
    } catch (e) {
      kept.scheduled = false;
      // Found here, or the next request would be told it was what stopped it.
      if (stopped(kept.db)) this.#retire(kept);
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
  // Half a minute, not a second: whoever copies the number pays for each
  // asking, and a page left open made 86 400 a day of it at a second's.
  const instead = /^\/[^/]+\/changes$/.test(path)
    ? ' A live query over an object asks again, and each asking is a request: live(query, cb, { poll: 30000 }).'
    : '';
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

/** What each path reads of its query string: one name and its one word, or nothing. */
const ASKED = { '/_schema': ['as', 'fennecql'], '/_schema/plan': ['mode', 'follow'] };

/**
 * Refuses a query string the path does not read, in the server's words
 * (fennec-http's `one_word` and `no_parameters`): passed over, a `?dry_run=true`
 * beside a write was the write made.
 */
function asked(path, given) {
  const refused = (why) => new Refused(refusal(400, why));
  const [name, word] = ASKED[path] ?? [];
  let seen = false;
  for (const [k, v] of given) {
    if (!name) throw refused(`\`${path}\` takes no query string: what it ${path === '/_schema/apply' ? 'applies' : 'runs'} is its body`);
    if (k !== name) throw refused(`\`${path}\` takes \`${name}\` alone, not \`${k}\``);
    if (seen) throw refused(`\`${name}\` is given twice`);
    seen = true;
    if (v !== word && given.size === 1) throw refused(`\`${name}\` is \`${word}\`, not \`${v}\``);
  }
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
  return new Checked(text.trim());
}

/**
 * `/_schema`, `/_schema/plan` and `/_schema/apply`, as fennec-http's
 * `handle_schema` and `apply_schema` answer the server's own token.
 */
function schema(db, path, query, body) {
  const done = (status, o, more) => ({ status, body: JSON.stringify(o), seq: null, wrote: false, ...more });
  const mode = path === '/_schema/apply' ? 'apply' : query.has('mode') ? 'follow' : 'plan';
  try {
    if (path === '/_schema') {
      const text = query.has('as');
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

/** The statement a text calls, by name. */
const CALLED = new RegExp(`${BEFORE}call\\s+([\\p{Alphabetic}_][\\p{Alphabetic}\\p{N}_]*)`, 'iu');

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
    const name = CALLED.exec(text)?.[1];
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
 * The library says which (`outcome: 'unknown'`) of the writes of the flush
 * that failed, and throws its own error, that one its `cause`, to the calls
 * behind it: a write there was never written. A replay behind it is of a
 * write that was in it.
 */
function unstored(e, did, key) {
  const why = said(e.cause ?? e);
  const unsure = did.replayed ? (e.outcome ?? e.cause?.outcome) === 'unknown' : did.wrote && e.outcome === 'unknown';
  if (!unsure) {
    return later(`the database could not store what it holds (${why}), and nothing of this request was kept: it is opened again as it was stored`);
  }
  const next = key ? 'Send it again with the same Idempotency-Key: it is made once' : 'Read it back before sending it again';
  return unknown(`the write was handed to the object's storage, which failed before it said the write is kept (${why}). ${next}`, did.seq == null ? {} : { seq: did.seq });
}
