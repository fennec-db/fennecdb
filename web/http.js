// fennecdb over HTTP: `connect`, `FennecHttp` and its live queries, with the
// query builder of `builder.js`. Nothing here reaches the engine, so a page
// whose queries run on a server loads this and not the module
// (`@fennecdb/web/client`).

import { BUILT, FennecError, Query, bodyOf, call, checked, declared, flag, ident, kindOf, nameOf, namedIn, only, rowsOf, schemaOf, statementOf, whole } from './builder.js';

// ----------------------------------------------------------- HTTP endpoint
//
// The same query builder, against a remote server. The builder produces
// FennecQL text and `POST /query` takes it as is, so query code moves between
// wasm and HTTP unchanged. The REST surface (`GET /<name>?year=gte.2024`)
// is for driverless clients; the builder does not use it.

// What `run`, `batch` and `call` take (`only`): how a statement is sent, in
// the page too (`fennec.js`). A builder's `{ require: 1 }` beside a text was
// passed over, and two rows deleted where one was to be.
export const RUN = ['idempotencyKey', 'signal', 'wait', 'read', 'after'];
const INSIDE = ': the statement itself says it, `... require 1`';
/** Where a builder's own options are written instead (`only`), and what a key is called. */
export const SAID = {
  ifAbsent: INSIDE,
  all: INSIDE,
  require: INSIDE,
  reason: INSIDE,
  returning: INSIDE,
  key: ' -- did you mean `idempotencyKey`?',
};

/**
 * An `Idempotency-Key`: a text, or a number an order has for one. A `false`
 * of `cond && key`, a `0` and a NaN went as no key, in silence.
 */
function keyed(key) {
  if ((typeof key === 'string' && key) || typeof key === 'bigint' || Number.isFinite(key)) return String(key);
  const what = typeof key === 'string' ? '' : `, not ${typeof key === 'number' ? key : kindOf(key)}`;
  throw new FennecError(`an Idempotency-Key is 1 to 255 bytes${what}`);
}

/**
 * A token as requests carry it, null for none: without the white space around
 * it, as a file read whole ends in a line break. One no request carries is
 * refused, never shown, as `fetch`'s `TypeError` showed it.
 */
export function tokenOf(token) {
  if (!token) return null;
  const t = String(token).replace(/^[ \t\n\f\r]+|[ \t\n\f\r]+$/g, '');
  const odd = /[^\t -~]/.exec(t)?.[0];
  if (!odd) return t || null;
  throw new FennecError(
    `the token holds ${odd > '~' && odd !== '\x7f' ? 'a letter outside ASCII, which `fetch` cannot send' : 'a line break or another control character, which no request can send'}`,
  );
}

/** `Fennec-Wait` for `{ wait }`: milliseconds from 0, 30 000 at most at the server. */
function held(ms) {
  if (typeof ms !== 'number' || !Number.isFinite(ms) || ms < 0) {
    throw new FennecError(`wait is milliseconds, a number from 0 (got ${ms})`);
  }
  return Math.floor(ms);
}

export class FennecHttp {
  #url;
  #token;
  #fetch;
  #timeout;
  #retry;

  /**
   * Where a live query's error goes when it was given no `onError` of its
   * own (`live`); with neither, it is a rejection nothing waits for.
   */
  onError = null;

  #key;
  #last;
  #reads;

  /**
   * `{ timeout }`: ms to an answer's head (30 000), a `{ wait }` on top,
   * and between the pieces of its body. `{ retry }`: `false`, or `{
   * attempts: 3, maxWait: 10000 }`, by which `#ask` sends a request again.
   */
  constructor(url, opts = {}) {
    this.#url = String(url).replace(/\/+$/, '');
    // A copy's (`withIdempotencyKey`) was looked at when it was given.
    this.#token = opts[LAST] ? opts.token : tokenOf(opts.token);
    this.#fetch = opts.fetch ?? globalThis.fetch;
    this.#key = opts.idempotencyKey ?? null;
    // Shared with every copy `withIdempotencyKey` makes, as Go's and
    // .NET's clients share theirs. `at` is the furthest position an answer
    // from home named -- `Fennec-Seq` and the history it is a change of --
    // which a marked read is sent after: an answer that arrives late is not
    // the last.
    this.#last = opts[LAST] ?? { seq: null, at: null };
    this.#reads = opts.reads ?? 'home';
    if (this.#reads !== 'home' && this.#reads !== 'nearest') {
      throw new FennecError(`reads is 'home' or 'nearest' (got ${this.#reads})`);
    }
    if (typeof this.#fetch !== 'function') {
      throw new FennecError('fetch not found: pass one via opts.fetch');
    }
    // `fetch` bounds nothing: a request the network lost waited for good.
    this.#timeout = opts.timeout ?? 30000;
    if (!(this.#timeout > 0)) throw new FennecError(`bad timeout: ${this.#timeout}`);
    const r = opts.retry ?? true;
    this.#retry = r && { attempts: 3, maxWait: 10000, ...r };
    if (r && !(this.#retry.attempts >= 1 && this.#retry.maxWait >= 0)) throw new FennecError('bad retry');
  }

  /**
   * The change the last write through this client, or a copy of it, left
   * the database at (`Fennec-Seq`); `null` before any.
   */
  get seq() {
    return this.#last.seq;
  }

  /**
   * A copy whose writes carry `key` as their `Idempotency-Key`: sent again
   * after a timeout, a write is answered as it was the first time and not
   * made twice (`replayed` on its answer). One key a write: the same key
   * with another request is refused (422). A builder's write takes the key
   * as its own option too:
   * `db.from('orders').insert(order, { idempotencyKey: k })`.
   */
  withIdempotencyKey(key) {
    if (typeof key !== 'string' || !key) throw new FennecError('an idempotency key is a text, not empty');
    const copy = new this.constructor(this.#url, {
      token: this.#token,
      fetch: this.#fetch,
      idempotencyKey: key,
      reads: this.#reads,
      timeout: this.#timeout,
      retry: this.#retry,
      [LAST]: this.#last,
    });
    // The schema `connect` checked, and its relations, go with it.
    if (declared.has(this)) declared.set(copy, declared.get(this));
    copy.onError = this.onError;
    return copy;
  }

  /**
   * Runs FennecQL. The return shape matches `run` on the wasm path; a write
   * also says the change it left the database at (`seq`), the history that
   * change is of (`history`, `null` where the server names none) and
   * whether the answer is the one kept for its key (`replayed`). `{ idempotencyKey }`
   * sends one with this statement. `{ wait: ms }` holds a `set` or a `del`
   * that writes nothing at the server until it can -- a job enqueued, a
   * delayed one come due, a lease lapsed -- or for that long, at most
   * 30 000: a claim waiting for a job (`Fennec-Wait`). `{ signal }` gives
   * it up, as any `fetch`. `{ read: true }`: the text only reads, and goes
   * near on a client reading near, as the builder's reads do; its answer's
   * `seq` is then where the copy that answered stood as it read -- maybe a
   * replica behind home -- which moves nothing of this client's. Home, it
   * is a claim nothing checks, and a reset never sends the text again.
   * `{ after: { seq, history } }`: a read answered from no earlier than
   * that position -- one another client's write answered, handed here --
   * home or near (`Fennec-After`, `Fennec-History`).
   */
  async run(sql, params = [], opts = {}) {
    // The builder's own reads say theirs, by a mark no caller has.
    if (!opts?.[BUILT]) opts = only(opts, 'run', RUN, SAID);
    const { body, seq, history, replayed } = await this.#send(
      '/query',
      'application/json',
      bodyOf(sql, params),
      opts.idempotencyKey ?? this.#key,
      [],
      opts,
    );
    // The endpoint returns rows as a plain array; the builder expects `{rows}`.
    // A write's (`returning`) says the change it left the database at too.
    if (Array.isArray(body)) return seq === null ? { rows: body } : { rows: body, seq, history, replayed };
    // A list of rows is the answer, whatever a later server says beside it.
    if (typeof body?.affected === 'number' && !Array.isArray(body.rows)) {
      return { kind: 'affected', count: body.affected, seq, history, replayed };
    }
    // The server's note in the place of an answer past the 64 KB it keeps.
    if (replayed && body?.idempotent) {
      throw refused({ status: 200 }, null, `the write landed the first time, and its rows are not kept: ${body.idempotent}`);
    }
    // Rows with facets, a call's after its writes.
    return seq !== null && Array.isArray(body?.rows) ? { ...body, seq, history, replayed } : body;
  }

  /**
   * Calls the named statement `name` with `args`, an object of values by
   * name: `call <name> $1` over `/query`, answered as `run` answers it --
   * the last statement of its body, rows or `{ kind: 'affected' }`, with
   * the change it left the database at (`seq`) and whether the answer is
   * the one kept for its key (`replayed`). A body that writes is one block
   * under the write lock, and a refusal throws a `FennecError` as any
   * statement's does: `status` 404 for no such statement, 403 for a claim
   * the token lacks, 400 for an argument missing, extra or of another type,
   * 412 for a `require` not met, its `reason` the statement's.
   *
   *   await db.call('transfer', { from: 1, to: 2, amount: 300 },
   *                 { idempotencyKey: 'xfer-7' });
   *
   * `{ idempotencyKey, wait, signal, after }` as `run`'s. `{ read: true }`: the
   * statement only reads, and goes near on a client reading near, after
   * this client's writes -- one that writes is refused there (403), never
   * landed; home, nothing checks it, and a reset never sends the call
   * again. `{ claims }` is `as {...}`, the claims the call is made with:
   * the server's token alone may say them, a scoped token's are its own.
   */
  async call(name, args, opts) {
    opts = only(opts, 'call', [...RUN, 'claims']);
    const [sql, params] = call(name, args, opts).toCall();
    const { idempotencyKey, wait, signal, read, after } = opts;
    return this.run(sql, params, { idempotencyKey, wait, signal, read, after });
  }

  /** `statements`, as the server lists them to its own token: a scheduled one's clock, a webhook consumer's hook among the columns. */
  async statements() {
    return this.rows('statements');
  }

  /**
   * `POST /batch`: the statements in order under one write lock, as one
   * block -- their writes all land, or at the first error none of them do.
   * Each is a builder query (a read), a call, a FennecQL text, or `[text, params]`,
   * which a builder's `toInsert`, `toUpdate` and `toDelete` make. Answers
   * each statement's result in order as the server writes it -- `{rows}`
   * (and `facets`), `{affected}` or `{message}` -- with `seq`, `history`
   * and `replayed`: a reader elsewhere handed `{ seq, history }` reads
   * after the batch with `{ after }`. With `{ idempotencyKey }` a retry
   * after a timeout is answered as the first try was and writes nothing
   * twice; past the 64 KB kept of an answer, by a `note` and no `results`.
   *
   * A statement that stops it throws a `FennecError` whose `at` is that
   * statement's place (from 0), `status` the refusal's kind -- 412 a
   * write's `require` not met -- and `completed` how many stayed applied:
   * none, but for a batch holding a `compact`, whose statements run on
   * their own. `{ wait, signal }` as `run`'s: held while its `set`s and
   * `del`s write nothing. A batch of builder queries alone is a read, as is
   * one given `{ read: true }`; `{ after }` as `run`'s.
   */
  async batch(items, opts) {
    opts = only(opts, 'batch', RUN, SAID);
    if (!Array.isArray(items) || items.length === 0) {
      throw new FennecError('batch takes a list of statements: queries, texts or [text, params]');
    }
    const lines = items.map((item, i) => {
      const [sql, params] = statementOf(item, i);
      return bodyOf(sql, params);
    });
    const built = items.every((item) => item instanceof Query);
    const { body, seq, history, replayed } = await this.#send(
      '/batch',
      'application/x-ndjson',
      lines.join('\n'),
      opts.idempotencyKey ?? this.#key,
      [],
      { ...opts, read: opts.read ?? built, [BUILT]: built },
    );
    const got = { results: body?.results ?? [], seq, history, replayed };
    if (replayed && body?.idempotent) got.note = body.idempotent;
    return got;
  }

  /**
   * `fetch`, called on its own: as this object's method -- `this.#fetch(..)`
   * -- a browser's `fetch` throws "Illegal invocation", which Node's does
   * not, and `connect` without a `fetch` of its own failed in a page.
   */
  #request(url, init) {
    const fetch = this.#fetch;
    return fetch(url, init);
  }

  /**
   * A request and its answer's text, its head within the timeout (a held
   * write's wait on top) and each piece of its body within the timeout of
   * the last, sent again by the router's rule
   * (docs/design/js-client.md#retries): what ran nothing -- a 503 or 429
   * naming its wait, after it, unless statements of a batch landed
   * (`completed`); a connection refused -- and, where `twice` (a read the
   * builder made or sent near, a write under a key), after a reset too.
   * Never after the client's own timeout, which a request may still run
   * past, nor at the caller's abort.
   */
  async #ask(url, init, twice) {
    const { signal } = init;
    const r = this.#retry;
    const ms = this.#timeout;
    for (let n = 0, waited = 0; ; n++) {
      const c = bounded(signal, ms + (Number(init.headers?.['fennec-wait']) || 0));
      let res, text, err;
      let wait = 0;
      try {
        res = await this.#request(url, { ...init, signal: c.signal });
        text = await textOf(res, c, ms);
        if (res.status === 503 || res.status === 429) {
          const b = parsed(text);
          if (!(b?.completed > 0)) wait = waitOf(res, b) * 1000 || 0;
        }
        if (!wait) return { res, text };
      } catch (e) {
        if (signal?.aborted || c.late) throw c.late ?? e;
        err = e;
        if (!twice && e?.cause?.code !== 'ECONNREFUSED') throw e;
      } finally {
        c.end();
      }
      // 250 ms doubling, or the server's wait; 30% jitter on top, so a
      // server back up is not met by every client at once.
      const base = Math.max(wait, 250 * 2 ** n);
      if (!r || n + 1 >= r.attempts || waited + base > r.maxWait) {
        if (err) throw err;
        return { res, text };
      }
      const w = Math.min(base * (1 + Math.random() * 0.3), r.maxWait - waited);
      waited += w;
      await pause(w, signal);
    }
  }

  /** A stream's head within the timeout, `c`'s clock stopped there. */
  async #open(url, headers, c, collection) {
    const res = await this.#request(url, { headers, signal: c.signal }).catch((e) => {
      throw c.late ?? e;
    });
    if (!res.ok || !res.body) throw await refusal(res, collection);
    c.end(true);
    return res;
  }

  /** A POST's JSON answer; a status but `ok` is an error, unless among `also` with `refusals`. */
  async #post(path, payload, also = []) {
    return (await this.#send(path, 'application/json', JSON.stringify(payload), null, also)).body;
  }

  /**
   * A POST: its JSON answer, the change a write left the database at and
   * the history it is a change of, and whether the answer is the one kept
   * for `key`.
   */
  async #send(path, type, payload, key, also = [], { wait, signal, read, after: named, [AFTER]: after, [BUILT]: built } = {}) {
    const headers = { 'content-type': type };
    if (this.#token) headers.authorization = `Bearer ${this.#token}`;
    // Empty, as an unset variable or a form's field gives it, it left the
    // write bare, to be made twice by a retry its caller believed safe.
    if (key !== undefined && key !== null) headers['idempotency-key'] = keyed(key);
    if (wait !== undefined && wait !== null) headers['fennec-wait'] = String(held(wait));
    // A read near: marked for the tenant's read replica in the router's
    // region, after the furthest position home named to this client, which
    // the replica waits for -- that change of that history; a live
    // query's run after its streams' position where that is further.
    let near = read === true && this.#reads === 'nearest';
    // A position the caller names (`{ after }`), another client's write's:
    // home or near, the read is answered from no earlier, and near from
    // the furthest of it and this client's own. Its own object, so a 504
    // below sets back nothing of the caller's.
    const given = named == null ? null : { at: named_(named) };
    let of = after?.at && later(after.at, this.#last.at) ? after : this.#last;
    if (given && (!near || later(given.at, of.at))) of = given;
    let at = of.at;
    const mark = () => {
      headers['fennec-after'] = String(at.seq);
      if (at.history) headers['fennec-history'] = at.history;
      else delete headers['fennec-history'];
      // A live run waits a second, not five: a replica later than home's
      // fsync and a link is behind, and home answers in a round trip.
      if (after) headers['fennec-wait'] = '1000';
    };
    if (near) {
      headers['fennec-read'] = 'replica';
      if (at) mark();
    } else if (given) mark();
    const init = { method: 'POST', headers, body: payload };
    if (signal) init.signal = signal;
    // What may run twice: a read the builder made, one sent near, which
    // every server runs read-only (`Fennec-Read`), and a write under a key.
    // The caller's `read` is a claim nothing checks at home: a call it names
    // may have been made to write since.
    const ask = () => this.#ask(`${this.#url}${path}`, init, !!(built || headers['idempotency-key'] || headers['fennec-read']));
    let { res, text } = await ask();
    // 504: no copy holds that write in the wait -- home had none either,
    // lost in a failover. Home says where it stands, which the client
    // takes as its position, lower or not; asked home again with no mark,
    // it reads what home holds. Taken only over the position this request
    // was sent after -- a write answered meanwhile is further, and set back
    // the next read near would miss it -- and never of an earlier term of
    // the same lineage: a router whose copy of the directory lags a
    // failover sends the read to the old primary, fenced, which names the
    // branch it abandoned. Another lineage's is a tenant made again under
    // the name, which starts again at term 1: refused, every read near
    // waited its whole wait for good. Whichever the read was sent after,
    // the client's or a live query's, is the one set back.
    if ((near || given) && res.status === 504 && headers['fennec-after']) {
      const told = parsed(text);
      // Home, only the server's own refusal of the position goes again: it
      // names where home stands and comes before anything ran. A gateway's
      // 504 names none, and what it cut off -- a write handed `{ after }`,
      // or a call -- may have run.
      const named = !!told && Number.isSafeInteger(told.seq);
      let took = false;
      if (named) {
        const p = position(told.seq, typeof told.history === 'string' ? told.history : null);
        if ((took = of.at === at && (p.term >= at.term || another(p, at)))) of.at = p;
      }
      // A live run is asked near again, after where home stands: an
      // unmarked answer names no position for the next run to go after.
      if (after && took) {
        at = of.at;
        mark();
        ({ res, text } = await ask());
      }
      if (res.status === 504 && (near || named)) {
        delete headers['fennec-read'];
        delete headers['fennec-after'];
        delete headers['fennec-history'];
        if (after) delete headers['fennec-wait'];
        ({ res, text } = await ask());
        near = false;
      }
    }
    const body = text ? parsed(text) : null;
    // A proxy's page, or a host's before its server is up: told by its status.
    if (body === undefined) throw Object.assign(new FennecError(`server did not return JSON (${res.status}): ${text.slice(0, 200)}`), { status: res.status });
    // An apply's 409 is its plan where it names a difference. Naming none, as
    // over two rows of one `@unique` value, it is a refusal as any other's.
    if (!res.ok && !(also.includes(res.status) && body?.refusals?.length)) {
      // The status is the refusal's kind: 412 a write's `require` not met,
      // 409 a value taken, 403 outside the token's rules, 422 a key sent
      // with another request, 507 and 429 a tenant's quota. A batch says
      // which statement stopped it (`at`) and how many stayed applied
      // (`completed`).
      throw refused(res, body);
    }
    const got = res.headers?.get?.('fennec-seq');
    const seq = got ? Number(got) : null;
    const history = (seq !== null && res.headers?.get?.('fennec-history')) || null;
    // A position from home moves the client's; a marked answer's, maybe a
    // replica's, a live run's own alone: its next run goes after the rows
    // it showed, which so never go back.
    if (seq !== null) {
      const p = position(seq, history);
      const to = near ? after : this.#last;
      if (!near) this.#last.seq = seq;
      if (to && later(p, to.at)) to.at = p;
    }
    return { body, seq, history, replayed: res.headers?.get?.('idempotent-replayed') === 'true' };
  }

  async rows(sql, params = []) {
    return rowsOf(await this.run(sql, params));
  }

  /**
   * The server's database against a schema declared in code, in the
   * server (`/_schema`): `'follow'` -- what a client that does not own it
   * does -- says what the code declares and the server lacks, `'plan'`
   * what an apply would do, `'apply'` runs it, with the server's token.
   * An apply the rows refuse throws, as a statement's refusal does.
   */
  checkSchema(description, mode = 'follow') {
    const path = { follow: 'plan?mode=follow', plan: 'plan', apply: 'apply' }[mode];
    return this.#post(`/_schema/${path}`, description, [409]);
  }

  /** Query builder -- identical to the one on the wasm path. */
  from(name) {
    return new Query({
      collection: ident(nameOf(name), 'collection'),
      exec: (sql, params, opts) => this.run(sql, params, opts),
      // What `useLiveQuery` finds the query's endpoint by.
      context: this,
      rel: declared.get(this)?.relations,
    });
  }

  /**
   * Live query over the server: `cb` is handed the rows once the server
   * has opened a subscription to every collection the query reads, and
   * again after every write to one of them -- `Fennec.live`'s contract, the
   * query run on the server each time. `query` is a builder `Query`, a
   * FennecQL text or `[text, params]`; a text names what it reads with
   * `{collections}`, since nothing here could know a write it may read.
   * Returns the function that stops it.
   *
   * A subscription (`GET /<collection>/changes`) keeps a shape's rows, and
   * a query's rows are not a shape -- an order, a page, a `near`, a
   * `lookup`. So each stream is of a shape that holds nothing
   * (`where=false`, `select=id`): its seed is empty and a write to the
   * collection is a change naming the ids written, which is what runs the
   * query again -- under a scoped token, a change naming nothing, at a
   * write to a row the token may read and at no other; the writes of one burst run it once, after the run under
   * way. A stream that ends is opened again (250 ms, doubling to 15 s, the
   * count started again once one stayed open 20 s: `PROVED_MS`), and its
   * seed runs the query, since writes may have come between; one whose
   * refusal `stands` is not. A throw out of `onError` is the page's
   * (`heard`), never the stream's.
   *
   * Reading near, the streams stay home and each run is a read near, sent
   * after the furthest position they named, or the client's own: a read
   * replica answers it once it holds the change that ran it, or it goes
   * home.
   *
   * @param {{onError?: Function, params?: Array, collections?: string[]}} opts
   */
  live(query, cb, opts = {}) {
    if (typeof cb !== 'function') throw new FennecError('live(query, cb): cb must be a function');
    const near = this.#reads === 'nearest';
    // The furthest position the streams named, ordered as the client's:
    // a stream opened again after a failover names the later term, and
    // the old primary's moves nothing.
    const seen = { at: null };
    const marked = { read: true, [AFTER]: seen };
    // The collections whose stream's last head named no history.
    const bare = new Set();
    let rows;
    let reads;
    if (query instanceof Query) {
      // The builder's mark kept: its run may go again after a reset.
      const bound = query.plain().bind((sql, params, h) => this.run(sql, params, { ...h, ...marked }));
      rows = () => bound.rows();
      reads = query.reads;
    } else {
      const [sql, params] = typeof query === 'string' ? [query, opts.params ?? []] : Array.isArray(query) ? query : [];
      if (typeof sql !== 'string') throw new FennecError('live: a Query, a FennecQL text, or [text, params]');
      rows = async () => rowsOf(await this.run(sql, params ?? [], marked));
      reads = null;
    }
    if (opts.poll !== undefined) return this.#poll(query, cb, opts);
    if (opts.collections) reads = opts.collections.map((c) => ident(c, 'collection'));
    if (!reads) {
      throw new FennecError('live over HTTP: name the collections a text reads, { collections: [...] }');
    }
    const onError = opts.onError ?? this.onError;
    const stop = new AbortController();
    const report = (err) => {
      if (stop.signal.aborted) return;
      if (onError) heard(onError, err);
      else Promise.reject(err);
    };
    let running = false;
    let again = false;
    const run = async () => {
      if (running) {
        again = true;
        return;
      }
      running = true;
      try {
        do {
          again = false;
          const got = await rows();
          if (!stop.signal.aborted) cb(got);
        } while (again && !stop.signal.aborted);
      } catch (err) {
        report(err);
      } finally {
        running = false;
      }
    };
    // The first rows wait for every stream's first seed: a write made
    // before a stream opened is then in them.
    const collections = [...new Set(reads)];
    let unseeded = collections.length;
    const headers = { accept: 'text/event-stream' };
    if (this.#token) headers.authorization = `Bearer ${this.#token}`;
    const follow = async (collection) => {
      const url = `${this.#url}/${encodeURIComponent(collection)}/changes?select=id&where=false`;
      let seeded = false;
      for (let attempt = 0; !stop.signal.aborted; attempt++) {
        const c = bounded(stop.signal, this.#timeout);
        let wait = 0;
        let opened = 0;
        try {
          const res = await this.#open(url, headers, c, collection);
          opened = performance.now();
          // The history each event's `seq` is of, as the head names it,
          // then a seed's last part, read under a later lock. The seed's
          // `seq` is at or past the head's `Fennec-Seq`.
          let history = res.headers.get('fennec-history');
          // None (a server from before, or no replica): term-0 positions
          // never pass the client's, so the runs go home -- until every
          // stream's head names one again, as after an upgrade.
          const named = (h) => {
            if (h) bare.delete(collection);
            else bare.add(collection);
            marked.read = !bare.size;
          };
          named(history);
          for await (const ev of sseEvents(res)) {
            if (stop.signal.aborted) return;
            if (ev.name === 'error') throw streamError(ev.data);
            // A name it does not know, a later server's, is passed by.
            if (ev.name !== 'seed' && ev.name !== 'change') continue;
            const msg = JSON.parse(ev.data);
            if (ev.name === 'seed' && !msg.more && typeof msg.history === 'string' && msg.history) {
              history = msg.history;
              named(history);
            }
            const p = near && position(msg.seq, history);
            if (p?.seq > 0 && later(p, seen.at)) seen.at = p;
            // Seeded once the last part of a seed in parts came.
            if (ev.name === 'seed' && !seeded && !msg.more) {
              seeded = true;
              unseeded--;
            }
            if (unseeded === 0) run();
          }
        } catch (err) {
          wait = err?.retryAfter * 1000 || 0;
          report(err);
          // Opened again, each refusal would wait longer: the live query
          // stops there, for the app to open it again with a fresh token.
          if (stands(err)) return stop.abort();
        } finally {
          c.end();
        }
        if (stop.signal.aborted) return;
        if (proved(opened)) attempt = 0;
        // Never sooner than the server said (`Retry-After`): nothing ran.
        await idle(Math.max(wait, Math.min(15000, 250 * 2 ** attempt)), stop.signal);
      }
    };
    for (const c of collections) follow(c);
    return () => stop.abort();
  }

  /**
   * A shape's rows, and every change to them (`GET /<collection>/changes`):
   * `onEvent` is handed `{ type: 'seed', seq, rows, part, more }` -- the
   * whole shape, which replaces what the caller held -- then `{ type:
   * 'change', seq, puts, dels, schema }` as each write lands. A seed past a
   * mebibyte of rows comes in parts, each a `seed` of the same `seq`: part
   * 0 replaces what the caller held, each after it adds its rows, and the
   * last says `more: false` -- a part 0 coming again is the seed begun
   * again. `shape` is the REST
   * surface's: a field's filter (`{ team: 'eq.design' }`), `where` (a
   * FennecQL condition) and `select` (a list or a text); a scoped token's
   * rules are ANDed in by the server. A stream that ends -- a tenant moved,
   * the network -- is opened again (250 ms, doubling to 15 s, the count
   * started again once one stayed open 20 s; a throw out of a callback the
   * page's, never the stream's) and seeds
   * again; one refused or ended for its token (401, as the server ends one
   * at its token's `exp`, the error's `errorCode` then `token_expired`) is
   * not, for the app to subscribe again with a fresh one, nor one a server
   * without streams refuses (501: `stands`). `onError` hears
   * why a stream ended, `onState` `'open'` at each seed's first part and
   * `'retry'` as it waits to open again. Returns the function that stops it.
   *
   * @param {string} collection
   * @param {Record<string, string | string[]>} [shape]
   * @param {(ev: object) => void} onEvent
   * @param {{onError?: Function, onState?: Function}} [opts]
   */
  subscribe(collection, shape, onEvent, opts = {}) {
    if (typeof onEvent !== 'function') throw new FennecError('subscribe(collection, shape, onEvent): onEvent must be a function');
    const c = ident(collection, 'collection');
    const q = new URLSearchParams();
    for (const [k, v] of namedIn(shape ?? {}, 'the shape of a subscription')) {
      if (k === 'since') throw new FennecError('subscribe: each stream seeds; `since` is not taken');
      // Joined by commas, two conditions were one text no row holds.
      if (Array.isArray(v) && k !== 'select') throw new FennecError(`subscribe: ${k} takes one condition; a list is select's`);
      // Written as text whatever it was, the builder's `{ eq: 'ada' }` was
      // the row whose field is '[object Object]', an `undefined` that of
      // 'undefined'.
      if (!Array.isArray(v) && !['string', 'number', 'boolean'].includes(typeof v)) {
        throw new FennecError(`subscribe: ${k} is a text, { ${k}: 'eq.ada' }, not ${kindOf(v)}`);
      }
      q.append(k, Array.isArray(v) ? v.join(',') : String(v));
    }
    const qs = q.toString();
    const url = `${this.#url}/${encodeURIComponent(c)}/changes${qs ? `?${qs}` : ''}`;
    const headers = { accept: 'text/event-stream' };
    if (this.#token) headers.authorization = `Bearer ${this.#token}`;
    const onError = opts.onError ?? this.onError;
    const stop = new AbortController();
    (async () => {
      for (let attempt = 0; !stop.signal.aborted; attempt++) {
        const b = bounded(stop.signal, this.#timeout);
        let wait = 0;
        let opened = 0;
        try {
          const res = await this.#open(url, headers, b, c);
          opened = performance.now();
          for await (const ev of sseEvents(res)) {
            if (stop.signal.aborted) return;
            if (ev.name === 'error') throw streamError(ev.data);
            // A callback's throw is the page's, never the stream's.
            if (ev.name === 'seed') {
              const msg = JSON.parse(ev.data);
              const part = msg.part ?? 0;
              if (part === 0) heard(opts.onState, 'open');
              heard(onEvent, { type: 'seed', seq: msg.seq, rows: msg.rows ?? [], part, more: msg.more === true });
            } else if (ev.name === 'change') {
              const msg = JSON.parse(ev.data);
              heard(onEvent, { type: 'change', seq: msg.seq, puts: msg.puts ?? [], dels: msg.dels ?? [], schema: !!msg.schema });
            }
          }
        } catch (err) {
          if (stop.signal.aborted) return;
          wait = err?.retryAfter * 1000 || 0;
          if (onError) heard(onError, err);
          else Promise.reject(err);
          if (stands(err)) return stop.abort();
        } finally {
          b.end();
        }
        if (stop.signal.aborted) return;
        if (proved(opened)) attempt = 0;
        heard(opts.onState, 'retry');
        await idle(Math.max(wait, Math.min(15000, 250 * 2 ** attempt)), stop.signal);
      }
    })();
    return () => stop.abort();
  }

  /**
   * `live` with `{ poll: ms }`: no stream. The query is asked every `ms`
   * with the tag of the last answer (`If-None-Match`), and the server
   * answers 304 without running it while nothing it reads was written --
   * so a page that thousands view holds no stream each: a stream is a
   * server thread and a wake-up at every write (60 streams took a write's
   * p50 from 0.26 to 0.94 ms, 500 to 3.1). A read of rows that expire,
   * or calling `now()`, is run every time.
   *
   * Home on a client reading near too: nothing names a change home took
   * since the tag, as a stream's events do, so a replica behind would
   * answer 304 while home holds a write the query reads.
   */
  #poll(query, cb, opts) {
    const [sql, params] =
      query instanceof Query ? query.plain().toFennecQL() : typeof query === 'string' ? [query, opts.params ?? []] : query;
    const every = whole(opts.poll, 'poll');
    if (every < 100) throw new FennecError('live: poll is every 100 ms at the most often');
    const onError = opts.onError ?? this.onError;
    const stop = new AbortController();
    const headers = { 'content-type': 'application/json' };
    if (this.#token) headers.authorization = `Bearer ${this.#token}`;
    const body = bodyOf(sql, params ?? []);
    let tag = '"0"';
    const round = async () => {
      try {
        // A builder's read goes again after a reset, before the next
        // round, as any it made does; a text, the caller's, does not.
        const { res, text } = await this.#ask(
          `${this.#url}/query`,
          { method: 'POST', headers: { ...headers, 'if-none-match': tag }, body, signal: stop.signal },
          query instanceof Query,
        );
        if (res.status === 304) return;
        const got = JSON.parse(text);
        if (!res.ok) throw refused(res, got);
        tag = res.headers.get('etag') ?? '"0"';
        if (!stop.signal.aborted) cb(rowsOf(Array.isArray(got) ? { rows: got } : got));
      } catch (err) {
        if (stop.signal.aborted) return;
        if (onError) onError(err);
        else Promise.reject(err);
        if (stands(err)) stop.abort();
      }
    };
    (async () => {
      while (!stop.signal.aborted) {
        await round();
        await idle(every, stop.signal);
      }
    })();
    return () => stop.abort();
  }

  /** Collection schemas. */
  async schemas() {
    return this.run('collections');
  }
}

/** Why a subscription could not open: the server's words, and its status. */
async function refusal(res, collection) {
  const text = await res.text().catch(() => '');
  // Not JSON: the text as it came, and no quota to read.
  const body = parsed(text);
  return refused(res, body, `could not open the subscription to \`${collection}\`: ${body?.error ?? (text || `HTTP ${res.status}`)}`);
}

/**
 * A refused request as the error it is: its status, where a batch stopped
 * and what stayed applied, where a tenant's quota refused it the quota
 * (`bytes` and `rows` answer 507; `streams`, `requests`, `writes` and
 * `write_bytes` 429), and how many seconds to wait before coming back
 * (`Retry-After`: a quota's 429, a tenant being moved or failed over, a
 * server at its ceiling of connections), so a client backs off by what the
 * server says rather than by a guess.
 */
function refused(res, body, message) {
  const e = new FennecError(message ?? body?.error ?? `HTTP ${res.status}`);
  e.status = res.status;
  // What a program tells the refusal by, where the words are a person's:
  // the body's `code`, `token_expired` on a 401 for a token past its `exp`.
  // `errorCode`, the name every SDK gives it: Go's and .NET's `Code` is the
  // status's name, Swift's, Kotlin's and Dart's the library's error kind.
  if (typeof body?.code === 'string' && body.code) e.errorCode = body.code;
  if (typeof body?.at === 'number') e.at = body.at;
  // What a `require n else '<reason>'` said: the statement's own words.
  if (typeof body?.reason === 'string') e.reason = body.reason;
  // The statement bound to the write that refused it, by name: told the
  // server's token alone, never a scoped one.
  if (typeof body?.binding === 'string') e.binding = body.binding;
  if (typeof body?.completed === 'number') e.completed = body.completed;
  const quota = body?.quota ?? res.headers?.get?.('fennec-quota');
  if (quota) e.quota = quota;
  const wait = waitOf(res, body);
  if (wait) e.retryAfter = wait;
  // 'unknown' of a write answered after its lease lapsed, or a later server's
  // word: its position, never the client's.
  if (typeof body?.outcome === 'string' && body.outcome) Object.assign(e, { outcome: body.outcome, seq: body.seq, history: body.history });
  return e;
}

/**
 * The seconds an answer asks a client to wait, where it names any: to the
 * millisecond where the body says it -- `Retry-After` is whole seconds, and
 * a bucket of 600 rows a second refills a row in 1.7 ms -- then the header,
 * then the body's, for a page whose CORS exposes no header.
 */
function waitOf(res, body) {
  const ms = Number(body?.retry_after_ms);
  const wait = ms > 0 ? ms / 1000 : Number(res.headers?.get?.('retry-after') ?? body?.retry_after);
  return wait > 0 && wait < Infinity ? wait : undefined;
}

/** `text` as JSON, or undefined where it is none. */
function parsed(text) {
  try {
    return JSON.parse(text);
  } catch {
    // none
  }
}

/**
 * One request's signal: aborted at `signal`'s abort and once `ms` pass
 * with its clock running (`late`, a `TimeoutError` as
 * `AbortSignal.timeout`'s, which cannot be stopped at a stream's head nor
 * started again at a piece of a body; `AbortSignal.any` is Safari 17.4's).
 * `tick(ms)` starts the clock again, a stopped one too; `end(true)` stops
 * it alone, `end()` lets `signal` go too: a live query opens one at each
 * stream, which would each stay listening on it.
 */
export function bounded(signal, ms) {
  const c = new AbortController();
  const pass = () => c.abort(signal.reason);
  if (signal?.aborted) pass();
  else signal?.addEventListener('abort', pass);
  // The clock runs to `end`, which a tick moves on; its timer, due no
  // later, sets itself again for what is left as it fires. A timer set
  // again at each piece cost a request 0.4 us, 7% of a `run` over a
  // `fetch` answering in-process.
  let t, end, due;
  const fire = (w = end - performance.now()) => {
    if (!(w > 0)) return c.signal.aborted || c.abort((c.late = new DOMException(`no answer within ${ms} ms`, 'TimeoutError')));
    clearTimeout(t);
    due = performance.now() + w;
    if (w < 2 ** 31) t = setTimeout(fire, w);
  };
  c.tick = (w) => {
    end = performance.now() + (ms = w);
    if (!(due <= end)) fire(w);
  };
  c.tick(ms);
  c.end = (clock) => {
    clearTimeout(t);
    due = undefined;
    if (!clock) signal?.removeEventListener('abort', pass);
  };
  return c;
}

/**
 * What a replica reads of one answer or event, the native core's figure:
 * the server's largest is under it; unbounded, a broken server or a proxy's
 * page grew one until the page ran out of memory
 * (docs/design/native-and-sync.md#answers-held-to-a-figure).
 */
export const ANSWER_MOST = 128 * 2 ** 20;
export const ANSWER_PAST = 'an answer past 128 MiB';
const EVENT_PAST = 'an event past 128 MiB';

/**
 * `res`'s body as text, each piece within `ms` of the last (`c`'s clock):
 * a long answer is read for as long as it comes, one that stops is given
 * up. Bounded whole, a long read failed at the timeout however steadily it
 * came. Past `most` bytes it is given up, the body cancelled.
 */
export async function textOf(res, c, ms, most = Infinity) {
  const r = res.body?.getReader();
  if (!r) return c.tick(ms), res.text();
  const d = new TextDecoder();
  let s = '';
  let n = 0;
  for (;;) {
    c.tick(ms);
    const { done, value } = await r.read();
    if (done) return s + d.decode();
    if ((n += value.byteLength) > most) {
      r.cancel().catch(() => {});
      throw new FennecError(ANSWER_PAST);
    }
    s += d.decode(value, { stream: true });
  }
}

/** `ms` waited, or rejected at `signal`'s abort. */
function pause(ms, signal) {
  return new Promise((ok, no) => {
    const stop = () => {
      clearTimeout(t);
      no(signal.reason);
    };
    const t = setTimeout(() => {
      signal?.removeEventListener('abort', stop);
      ok();
    }, ms);
    if (signal?.aborted) stop();
    else signal?.addEventListener('abort', stop);
  });
}

/**
 * The wait of a loop between two tries, `ms` or until `signal` stops it: left
 * to run, it kept a Node program that had stopped its live query alive, up to
 * 15 s, or as long as the server or a `poll` said.
 */
const idle = (ms, signal) => pause(ms, signal).catch(() => {});

/**
 * A stream's count of attempts starts again once it stayed open this long,
 * one keep-alive: started again at its seed, one the server ends past its
 * head was opened every 250 ms, its query run each time. `FennecSync`'s
 * and the native core's too.
 */
export const PROVED_MS = 20000;

/**
 * Whether a refusal is the same however often it is asked: a token's (401),
 * one lapsed under an open stream too, and that of what a server has not
 * (501), as a Durable Object's database has no streams.
 */
const stands = (err) => err?.status === 401 || err?.status === 501;

/** Whether a stream opened at `opened` (0 for one that never did) stayed open `PROVED_MS`. */
function proved(opened) {
  return opened > 0 && performance.now() - opened >= PROVED_MS;
}

/**
 * Calls an app's callback where there is one: a throw is the page's
 * (`reportError`, else a microtask's throw), never the loop's -- a throwing
 * `onError` stopped a live query's stream for good.
 */
export function heard(fn, ...args) {
  if (!fn) return;
  try {
    fn(...args);
  } catch (e) {
    if (typeof reportError === 'function') reportError(e);
    else
      queueMicrotask(() => {
        throw e;
      });
  }
}

/**
 * A stream's `error` event as the error it is: `status` 401 and `errorCode`
 * `token_expired` where the server ended it at its token's `exp`, as it
 * refuses a request, and the wait it names (`retry_after`, past a bucket
 * home's lease) as a refused open's.
 */
function streamError(data) {
  let msg = {};
  try {
    msg = JSON.parse(data) ?? {};
  } catch {
    // an event that is not JSON
  }
  const e = new FennecError(msg.error ?? 'subscription error');
  if (typeof msg.status === 'number') e.status = msg.status;
  if (typeof msg.code === 'string' && msg.code) e.errorCode = msg.code;
  const wait = waitOf({}, msg);
  if (wait) e.retryAfter = wait;
  return e;
}

/** The option a copy of a client is handed its original's `seq` under. */
const LAST = Symbol('last');

/**
 * The option a live query's run is handed its streams' position under:
 * kept apart from the client's, which its other reads near wait for.
 */
const AFTER = Symbol('after');

/**
 * A position an answer named: its change, the history it is a change of
 * (`<term>-<id>`, `Fennec-History`; none for a database that never had a
 * replica), that history's term, one more at each promotion, and its
 * lineage: the id's top half, which every fork of the tenant keeps and a
 * tenant made again under its name does not.
 */
function position(seq, history) {
  const [t, id] = history ? history.split('-') : [];
  return { seq, history, term: Number(t) || 0, lineage: id ? id.slice(0, 8) : null };
}

/**
 * The position `{ after: { seq, history } }` names: a change from 0 and the
 * history it is of, as a write's answer handed them (`history` `null` or
 * absent where it named none). Anything else is refused before a request.
 */
function named_(p) {
  const { seq, history = null } = p ?? {};
  if (!Number.isSafeInteger(seq) || seq < 0 || (history !== null && (typeof history !== 'string' || !history))) {
    throw new FennecError('after is { seq, history }: a write\'s seq, a whole number from 0, and its history or null');
  }
  return position(seq, history);
}

/** Whether `p` is of another lineage than `q`: a tenant made again. */
function another(p, q) {
  return !!(p.lineage && q.lineage && p.lineage !== q.lineage);
}

/**
 * Whether position `p` is past `q`: of another lineage -- home's word on a
 * tenant made again, whose terms start again -- or a later term of the
 * same, or further in one.
 */
function later(p, q) {
  return !q || another(p, q) || p.term > q.term || (p.term === q.term && p.seq > q.seq);
}

/**
 * Connects to a remote fennecdb HTTP endpoint (`fennec-server --http`). With
 * `schema`, a promise: the server's schema is checked against the code's,
 * and with `migrate` -- and the server's token -- brought to it.
 */
export function connect(url, opts = {}) {
  // A schema is changed only by a `true` in the code: `migrate:
  // process.env.MIGRATE` is the text 'false', which applied it.
  const how = flag(opts.migrate, 'migrate') ? 'apply' : 'follow';
  const s = schemaOf(opts);
  const http = new FennecHttp(url, opts);
  return s ? checked(http, opts, how) : http;
}

/**
 * Turns the SSE stream into events, as WHATWG's "Parsing an event stream"
 * reads them: `\r\n`, `\n` or a lone `\r` ends a line, a value loses one
 * leading space, `data:` lines are joined by `\n`, a nameless event is a
 * `message` and one with no `data:` line none. Exported, it takes other
 * services' streams, whose nameless events it dropped. An event held past
 * `ANSWER_MOST` units, never more than its bytes, ends the stream, thrown.
 *
 * `fetch` rather than `EventSource` because of one header: `EventSource`
 * cannot carry `Authorization`, so the token would have to travel in the
 * query string -- which means into the logs and into `Referer`.
 */
export async function* sseEvents(res) {
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  // A seed is one `data:` line of megabytes, so each network piece is searched
  // and normalized once, and the pieces stay apart in an array until an event
  // ends. `buf = (buf + piece).replace(...)` with `indexOf` from the start
  // rescanned and recopied the whole seed per piece, quadratic in its size
  // (16 KB pieces: 20 MB 2 226 ms, 50 MB 14 003 ms, 100 MB 55 776 ms; now 7,
  // 20 and 40 ms); `+=` then `indexOf` flattens V8's rope every time and is
  // no better (2.6 s for 50 MB).
  let held = [];
  let size = 0; // what `held` holds
  let tail = ''; // the last character held, for a blank line straddling two pieces
  // A piece ended in `\r`, which ended its line there: a `\n` starting the
  // next is that line's end too. Held for the next piece, an event a lone
  // `\r` ended came only with the stream's next write.
  let cr = false;
  try {
    for (;;) {
      const { value, done } = await reader.read();
      let t = done ? decoder.decode() : decoder.decode(value, { stream: true });
      if (cr && t) {
        cr = false;
        if (t[0] === '\n') t = t.slice(1);
      }
      if (t.includes('\r')) {
        cr = t.endsWith('\r');
        t = t.replace(/\r\n?/g, '\n');
      }
      let from = 0;
      if (tail === '\n' && t[0] === '\n') {
        const ev = eventOf(held.join(''));
        held = [];
        size = 0;
        from = 1;
        if (ev) yield ev;
      }
      let i;
      while ((i = t.indexOf('\n\n', from)) >= 0) {
        if (size + i - from > ANSWER_MOST) throw new FennecError(EVENT_PAST);
        held.push(t.slice(from, i));
        const ev = eventOf(held.join(''));
        held = [];
        size = 0;
        from = i + 2;
        if (ev) yield ev;
      }
      // An event the stream ended in the middle of is none.
      if (done) return;
      const rest = t.slice(from);
      if (rest) {
        if ((size += rest.length) > ANSWER_MOST) throw new FennecError(EVENT_PAST);
        held.push(rest);
        tail = rest[rest.length - 1];
      } else if (from) tail = '';
    }
  } finally {
    try {
      await reader.cancel();
    } catch {
      /* already closed */
    }
  }
}

/** The event a block of lines makes, null for none: no `data:` line. */
function eventOf(block) {
  let name = '';
  let data = null;
  for (const line of block.split('\n')) {
    // fennec's own lines read with one slice; then any line: one of no
    // colon is a field of no value, one starting with it a comment. A
    // seed's one line of megabytes is sliced, never copied.
    let field, value;
    if (line.startsWith('data: ')) (field = 'data'), (value = line.slice(6));
    else if (line.startsWith('event: ')) (field = 'event'), (value = line.slice(7));
    else {
      const at = line.indexOf(':');
      if (at === 0) continue;
      field = at < 0 ? line : line.slice(0, at);
      value = at < 0 ? '' : line.slice(at + 1);
      if (value[0] === ' ') value = value.slice(1);
    }
    if (field === 'data') data = data === null ? value : `${data}\n${value}`;
    else if (field === 'event') name = value;
  }
  return data === null ? null : { name: name || 'message', data };
}
