// fennecdb browser client.
//
// No dependencies, no build step, no npm. All it needs is `fennec.wasm`.
//
// Two layers, both taking the same path:
//
//   raw FennecQL -- synchronous, a single call
//     import { Fennec } from './fennec.js';
//     const db = await Fennec.open('./fennec.wasm');
//     db.run('create collection docs (title text, embed vector<3> @hnsw(cosine))');
//     const r = db.run('get docs near embed $1 limit 5', [vec]);
//
//   query builder -- dynamic filters, every value bound to a parameter
//     const rows = await db.from('docs')
//       .where('year', '>=', 2024)
//       .near('embed', vec, { ef: 128 })
//       .limit(10)
//       .rows();
//
// The builder hides nothing: `toFennecQL()` hands back the generated text
// and the parameters verbatim. Types: `fennec types data.fennec > fennec-schema.d.ts`.
//
// The builder (`builder.js`) and the HTTP client (`http.js`) are modules of
// their own, which this one re-exports: `@fennecdb/web/client` is the two
// without the engine, for a page whose queries run on a server.

import {
  BUILT,
  FennecError,
  Query,
  alike,
  checked,
  call,
  declared,
  fieldsOf,
  flag,
  from,
  holdsWide,
  ident,
  isSpec,
  itself,
  jsonOf,
  kindOf,
  nameOf,
  namedIn,
  normalize,
  notText,
  only,
  plain,
  rowsOf,
  schemaOf,
  sent,
  servers,
  statementOf,
  symbolOf,
  whole,
} from './builder.js';
import { ANSWER_MOST, ANSWER_PAST, FennecHttp, PROVED_MS, RUN, SAID, bounded, connect, heard, sseEvents, textOf, tokenOf } from './http.js';

export {
  FennecError, Query, Call, Param, from, call, or, and, not, raw, inc, expr, bucket, countDistinct, distance, first, last, param,
} from './builder.js';
export { FennecHttp, connect, sseEvents } from './http.js';

const enc = new TextEncoder();
const dec = new TextDecoder();

/**
 * Where a database opened with a schema stood once it was made: `openFile`
 * refuses to load into a database that holds collections, but for one
 * holding what its schema made and nothing since, which it empties first,
 * and checks the one loaded instead.
 */
const untouched = new WeakMap();
const replaceable = (f) => untouched.get(f) === f.changeSeq;

/** The databases `close` let go of, which `persist`, `restore` and `openFile` refuse (`alive`). */
const closed = new WeakSet();

/** A `compact`, which `batch` cannot put back: a batch holding one runs each statement on its own. */
const COMPACT = /^(?:\s|--[^\n]*|#[^\n]*)*compact\b/i;

/** The module's refusal of a value to spare. */
const SPARE = / given and the text does not name /;

/** Each statement of a `batch` in turn, a refusal told its place and how many before it stay. */
const inOrder = (list, alone, f) =>
  list.map(([sql, params], at) => {
    try {
      return f(sql, params, at);
    } catch (e) {
      throw Object.assign(e, { at, completed: alone ? at : 0 });
    }
  });

/**
 * A `batch`'s lists held to the places its texts name, in a server's words
 * (docs/design/fennecql.md#parameters-counted): a value a line's text does not
 * name is one another line names of an equal list, or an empty list.
 */
function held(list, names) {
  if (list.every(([, params], at) => names[at].length === params.length)) return;
  const lists = {};
  // One list for every line is told by itself; else as `run` writes it, which
  // takes an object of a class.
  const one = list.every(([, params]) => params === list[0][1]);
  const named = inOrder(list, false, (sql, params, at) => {
    const set = (lists[one || jsonOf(params.map((v) => (ArrayBuffer.isView(v) ? Array.from(v) : v)), false)] ??= new Set());
    for (const i of names[at]) set.add(i);
    return set;
  });
  inOrder(list, false, (sql, params, at) => {
    const n = 1 + params.findIndex((v, i) => !named[at].has(i) && !(Array.isArray(v) && !v.length));
    if (!n) return;
    const given = `${params.length} parameter${params.length > 1 ? 's were' : ' was'} given`;
    const hint = /^\s*(put|insert)\s+\S+\s+\$/i.test(sql) ? 'a list of documents is one parameter, `[docs]`' : `in quotes, \`'$${n}'\` is a text`;
    throw new FennecError(`query error: batch line ${at + 1}: ${given} and the text does not name \`$${n}\`, nor does another line handed an equal list: ${hint}`);
  });
}

/** The module's word that bytes are no image of a database (`#take`). */
const NOT_AN_IMAGE = 'could not load image (corrupt or incompatible version)';

/** A second database over a database's module (`Fennec`'s static block). */
let sibling;
/** A database made empty again, its handle a new one (`Fennec`'s static block). */
let emptied;
/** The ints past 2^53 a database's module read (`Fennec`'s static block). */
let met;
/**
 * A block of a database's statements begun (0; 5, each held to its own list),
 * landed (1) or put back (2); a batch's read and not run (3), or run with
 * values to spare (4), ended by 2 (`fennec_block`): `batch`'s, and what lands
 * a sync's seed in parts as one.
 */
let block;
/** Whether a database's module stopped (`Fennec`'s static block). */
let stoppedOf;
/** Whether a database's module can grow by some bytes, its reserve aside (`Fennec`'s static block). */
let roomIn;
/** A refusal for the module's memory, its own (engine/room.rs) or a seed's: waiting makes no room. */
const pastMemory = (e) => e instanceof FennecError && e.message.includes("the module's memory");

// The module is built with WebAssembly SIMD (Chrome 91, Firefox 89, Safari
// 16.4). An engine without it fails to compile it with an opaque message; this
// probe -- one function returning a v128 -- turns that into one that says why.
const SIMD_PROBE = new Uint8Array([
  0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 123, 3, 2, 1, 0, 10, 10, 1, 8, 0,
  65, 0, 253, 15, 253, 98, 11,
]);

function whyNoModule(err) {
  return WebAssembly.validate(SIMD_PROBE)
    ? err
    : new FennecError('fennec.wasm needs WebAssembly SIMD (Chrome 91+, Firefox 89+, Safari 16.4+)');
}

/**
 * The most bytes the module is handed at once. It reads a length as an
 * `i32`, which JavaScript makes of any number by ToInt32: 2^32 + 8 went
 * over as 8 and `NaN` or `undefined` as 0, an allocation smaller than what
 * was then written into it, over the module's heap. Past 2^31 - 1, its
 * `isize::MAX`, the module has no room for any.
 */
const MAX_LEN = 0x7fffffff;

/** `len`, refused unless it is a length the module can be handed. */
function lengthOf(len, what) {
  if (Number.isInteger(len) && len >= 0 && len <= MAX_LEN) return len;
  throw new FennecError(`${what} must be a whole number of bytes from 0 to ${MAX_LEN}, not ${String(len)}`);
}

/**
 * The module's exports, each call made through a guard. A trap -- an
 * abort where the module has no memory left to answer in, a bound it
 * checks -- leaves the instance as it stopped: its stack pointer where the
 * call left it, a statement landed and neither answered nor flushed to its
 * file. Run on, it answered from that state or trapped again; so every
 * later call, on every database of the module, throws the one error
 * saying to open the database again. A `TypeError` is a value no export
 * takes (a `BigInt`), refused before the module runs.
 *
 * Each export's guard takes the arguments it does, by name, and so has its
 * `length`, which `run` tells a module from before vectors went over apart
 * by: a guard of `(...args)` made an array of them on every call, and a
 * `run` makes five to eight. No export takes more than `GUARDS` has room
 * for, and one that did is refused here rather than handed part of what
 * it was given (`web/fennec.test.js` holds the module's to it).
 */
function guarded(exports) {
  let trap = null;
  const stopped = () =>
    new FennecError(`the module stopped (${trap?.message ?? trap}): nothing more runs on its databases; open the database again`, { cause: trap });
  // What a call that threw throws: a trap is kept, and stops every call after.
  const failed = (e) => {
    if (e instanceof TypeError) return e;
    trap = e;
    halted.add(out);
    return stopped();
  };
  const ok = () => {
    if (trap) throw stopped();
  };
  const out = {};
  for (const [name, f] of Object.entries(exports)) {
    if (typeof f !== 'function') {
      out[name] = f;
      continue;
    }
    if (f.length >= GUARDS.length) throw new FennecError(`${name} takes ${f.length} arguments, past the ${GUARDS.length - 1} its guard passes on`);
    out[name] = GUARDS[f.length](f, ok, failed);
  }
  return out;
}

/** The guarded exports whose module stopped (`guarded`): no close enters it. */
const halted = new WeakSet();

/** A guard (`guarded`) by its export's arity: `GUARDS[n](f, ok, failed)` passes `n` arguments on. */
const GUARDS = [
  (f, ok, failed) => () => {
    ok();
    try {
      return f();
    } catch (e) {
      throw failed(e);
    }
  },
  (f, ok, failed) => (a) => {
    ok();
    try {
      return f(a);
    } catch (e) {
      throw failed(e);
    }
  },
  (f, ok, failed) => (a, b) => {
    ok();
    try {
      return f(a, b);
    } catch (e) {
      throw failed(e);
    }
  },
  (f, ok, failed) => (a, b, c) => {
    ok();
    try {
      return f(a, b, c);
    } catch (e) {
      throw failed(e);
    }
  },
  (f, ok, failed) => (a, b, c, d) => {
    ok();
    try {
      return f(a, b, c, d);
    } catch (e) {
      throw failed(e);
    }
  },
  (f, ok, failed) => (a, b, c, d, e) => {
    ok();
    try {
      return f(a, b, c, d, e);
    } catch (x) {
      throw failed(x);
    }
  },
  (f, ok, failed) => (a, b, c, d, e, g) => {
    ok();
    try {
      return f(a, b, c, d, e, g);
    } catch (x) {
      throw failed(x);
    }
  },
  (f, ok, failed) => (a, b, c, d, e, g, h) => {
    ok();
    try {
      return f(a, b, c, d, e, g, h);
    } catch (x) {
      throw failed(x);
    }
  },
  (f, ok, failed) => (a, b, c, d, e, g, h, i) => {
    ok();
    try {
      return f(a, b, c, d, e, g, h, i);
    } catch (x) {
      throw failed(x);
    }
  },
];

export class Fennec {
  #wasm; #handle; #collation;
  /** The live queries (`live`), made with the first; and whether a run of them is due. */
  #lives = null;
  #due = false;
  /**
   * By text, the parameters the module asked to have as JSON (`exact`): an
   * `in $1`'s list of ids, a json field's numbers. Made at the first ask.
   */
  #asked = null;
  /** By text, the places it names, each once, as `#shared` read them. */
  #named = new Map();

  /**
   * The time, in milliseconds since the epoch, a statement is answered at:
   * a read of a collection whose rows expire (`@ttl`) leaves out those past
   * their time by it. The module has no clock; a test pins it.
   */
  now = Date.now;

  /**
   * Where a live query's error goes when it was given no `onError` of its
   * own (`live`); with neither, it is thrown, as `FennecSync` throws it.
   */
  onError = null;

  constructor(wasm, handle, collation = null) {
    this.#wasm = wasm;
    this.#handle = handle;
    this.#collation = collation;
  }

  /** What a Durable Object asks its own module through (integrations/cloudflare/module.js). */
  static [Symbol.for('fennecdb.module')] = (f) => [f.#wasm, f.#handle, (b) => f.#write(b), (at) => f.#readBytes(at)];

  static {
    // For `openFile` to try bytes in without touching the database it keeps.
    sibling = (f) => new Fennec(f.#wasm, f.#wasm.fennec_open(), f.#collation);
    emptied = (f) => {
      f.#wasm.fennec_close(f.#handle);
      f.#handle = f.#wasm.fennec_open();
    };
    met = (f) => f.#wasm.fennec_wide?.();
    stoppedOf = (f) => halted.has(f.#wasm);
    roomIn = (f, bytes) => {
      // A GiB a piece, freed: `fennec_alloc` never hands out the reserve,
      // and the pages grown stay for what asked.
      const held = [];
      try {
        for (let left = bytes; left > 0; left -= 2 ** 30) {
          const len = Math.min(left, 2 ** 30);
          const ptr = f.#wasm.fennec_alloc(len) >>> 0;
          if (!ptr) return false;
          held.push([ptr, len]);
        }
        return true;
      } finally {
        for (const [ptr, len] of held) f.#wasm.fennec_free(ptr, len);
      }
    };
    block = (f, op) => {
      const out = JSON.parse(f.#readString(f.#wasm.fennec_block(f.#handle, op)));
      if (out.kind === 'error') throw new FennecError(out.message);
      return out;
    };
  }

  /**
   * Loads the WASM module and opens an empty database.
   * @param {string|BufferSource|WebAssembly.Module} src  A URL, the module
   *   bytes themselves, or the module compiled. The bytes are for Node:
   *   `fetch` cannot resolve a relative path there, so the file is read with
   *   `readFile` and handed over directly. The compiled module is for
   *   Cloudflare Workers, which import a `.wasm` file as one and refuse to
   *   compile bytes at run time.
   * @param {{collation?: string|URL|Function}} opts  Where the collation
   *   data the module does not carry comes from (`collation()`): the URL of
   *   the directory holding `<name>.bin`, or a function handed the name and
   *   returning its bytes or a `Response`. By default `collate/` beside the
   *   module, when `src` is a URL.
   */
  static async open(src = './fennec.wasm', opts = {}) {
    let mod;
    try {
      if (src instanceof WebAssembly.Instance) {
        // Made over a memory of its maker's (integrations/cloudflare/module.js).
        mod = src;
      } else if (typeof src !== 'string') {
        mod = await WebAssembly.instantiate(src, {});
      } else {
        try {
          mod = await WebAssembly.instantiateStreaming(fetch(src), {});
        } catch {
          // Fallback for servers that return the wrong MIME type.
          mod = await WebAssembly.instantiate(await (await fetch(src)).arrayBuffer(), {});
        }
      }
    } catch (e) {
      throw whyNoModule(e);
    }
    // Instantiated from a compiled module, `instantiate` gives the instance
    // alone, and from bytes the module and the instance: read as the
    // latter, a Worker's module had no exports and `open` threw.
    const wasm = guarded((mod instanceof WebAssembly.Instance ? mod : mod.instance).exports);
    // With `schema`, what the code declares is checked and made: a load
    // (`restore`, `openFile`) checks the database it brings in again.
    const db = new Fennec(wasm, wasm.fennec_open(), opts.collation ?? beside(src));
    return checked(db, opts, 'apply').then(
      () => {
        if (opts.schema) untouched.set(db, db.changeSeq);
        return db;
      },
      (e) => {
        db.close();
        throw e;
      },
    );
  }

  /** Connects to a remote HTTP endpoint: `Fennec.connect('http://host:8080')`. */
  static connect(url, opts = {}) {
    return connect(url, opts);
  }

  get version() {
    return this.#readString(this.#wasm.fennec_version());
  }

  /** The length prefix of a returned buffer: none, 0, where the module's memory had no room for it (`boxed`). */
  #len(ptr) {
    if (!ptr) throw new FennecError("quota: the module's memory has no room for the answer: ask for fewer rows or fields; what the statement wrote stands");
    return new DataView(this.#wasm.memory.buffer).getUint32(ptr, true);
  }

  /**
   * Reads the returned buffer and frees it. An address comes back as the
   * `i32` its bits make, negative from 2 GiB on, where the module's memory,
   * which has no maximum, may reach: read as the unsigned one it is
   * (`>>> 0`), here, in `#readString` and where `fennec_alloc` answers.
   */
  #readBytes(at) {
    const ptr = at >>> 0;
    const len = this.#len(ptr);
    // Copies, and has to: the array outlives the buffer freed on the next
    // line, and a view into wasm memory would read whatever lands there next.
    const out = new Uint8Array(this.#wasm.memory.buffer, ptr + 4, len).slice();
    this.#wasm.fennec_free(ptr, 4 + len);
    return out;
  }

  // Decodes straight out of wasm memory. A string does not need the copy
  // `#readBytes` makes -- the decode is itself the copy -- and going through
  // it first meant every result was copied twice, which on a large result set
  // is megabytes of pure waste. The decode must finish before the free.
  #readString(at) {
    const ptr = at >>> 0;
    const len = this.#len(ptr);
    const out = dec.decode(new Uint8Array(this.#wasm.memory.buffer, ptr + 4, len));
    this.#wasm.fennec_free(ptr, 4 + len);
    return out;
  }

  /**
   * Copies a string, or bytes, into WASM memory. Never at 0, the null the
   * module answers when it has no room: written there, the bytes went over
   * the bottom of its stack.
   */
  #write(data) {
    const bytes = typeof data === 'string' ? enc.encode(data) : data;
    const len = lengthOf(bytes.length, 'a text, its parameters or collation data');
    const ptr = this.#wasm.fennec_alloc(len || 1) >>> 0;
    if (!ptr) throw new FennecError(`no room in the module for ${len} bytes`);
    this.#into(ptr, len, bytes);
    return [ptr, len];
  }

  /**
   * Writes `bytes` at `at` into the allocation of `len` at `ptr`, through a
   * view of that allocation alone: bytes past it are a `RangeError`, never
   * the module's memory beyond. A view each time: a call into the module
   * may have grown its memory, which detaches the buffer before.
   */
  #into(ptr, len, bytes, at = 0) {
    new Uint8Array(this.#wasm.memory.buffer, ptr, len).set(bytes, at);
  }

  /**
   * Runs FennecQL.
   * @param {string} sql
   * @param {Array} params  values for `$1`, `$2`...
   * @returns {{kind:string, ...}} `{columns, rows}` for row results
   */
  run(sql, params = [], opts) {
    here(opts, 'run');
    return this.#run(sql, params, null, false, opts);
  }

  /**
   * `run`, the parameters at `asJson` sent as JSON rather than apart; a
   * live query's own run `quiet`, which has nothing to tell them; `how`,
   * the sync's: its parameters looked at no more (`PARSED`, `EXACT`), or
   * its rows answered with their text (`TEXT`).
   */
  #run(sql, params, asJson, quiet = false, how) {
    // A typed array sent as JSON goes as the numbers it holds.
    if (asJson) params = params.map((p, i) => (asJson.includes(i) && ArrayBuffer.isView(p) ? Array.from(p) : p));
    // A module from before vectors went over as f32s takes five arguments,
    // and would read the JSON's `null` where each vector goes.
    const [json, vectors] = this.#wasm.fennec_query.length > 5 ? vectorsApart(params, asJson) : [params, null];
    // A text whose lists the module asked for as JSON before sends them so
    // at once: sent apart, they were refused and sent again, the text and
    // its parameters read twice each run. Looked up only where a list of
    // numbers is among the parameters, so a run with none pays nothing.
    const known = vectors && !asJson ? this.#asked?.get(sql) : null;
    if (known) return this.#run(sql, params, known, quiet, how);
    // First: it refuses a cycle in words, which `written` would follow.
    // Not `jsonOf`: the module reads an int no double holds as the double
    // it rounds to (`as_double`), and a look here cost every `run`. Beside
    // a BigInt each goes as every digit, which a space ahead tells it.
    let text;
    try {
      text = JSON.stringify(json);
    } catch {
      text = ` ${jsonOf(json, true)}`;
    }
    if (how === EXACT) text = ` ${text.replace(AS_DIGITS, '$1')}`;
    else if (how !== PARSED) written(json, 'value');
    const [sp, sl] = this.#write(sql);
    let pp = 0;
    let pl = 0;
    let vp = 0;
    let vl = 0;
    let out;
    try {
      [pp, pl] = this.#write(text);
      if (vectors) [vp, vl] = this.#write(vectors);
      // The time a read of a collection whose rows expire (`@ttl`) is
      // answered at: the module has no clock of its own.
      out = this.#readString(this.#wasm.fennec_query(this.#handle, sp, sl, pp, pl, vp, vl, this.now()));
    } finally {
      // Those written before one that could not be -- a parameter
      // `JSON.stringify` refuses, no room -- too.
      this.#wasm.fennec_free(sp, sl || 1);
      if (pp) this.#wasm.fennec_free(pp, pl || 1);
      if (vp) this.#wasm.fennec_free(vp, vl || 1);
    }
    // After an error too: the change ring says what landed, after the task.
    if (this.#lives?.size && !quiet) this.#touch();
    // Before the answer, and before an error too: a statement that failed
    // may follow ones in the same text that wrote.
    kept.get(this)?.flush();
    const res = JSON.parse(out);
    // A json field takes a list of numbers as written, not as the f32s it
    // went over apart as: the module names those, before running anything,
    // and they go again as JSON.
    // Never a place sent as JSON already: those it names are new, so this
    // ends.
    if (res.kind === 'error' && res.exact) {
      const places = (asJson ?? []).concat(res.exact);
      this.#asked ??= new Map();
      if (this.#asked.size >= 256) this.#asked.clear();
      this.#asked.set(sql, places);
      return this.#run(sql, params, places, quiet, how);
    }
    if (res.kind === 'error') {
      // On a sync's replica a named statement is the sync's refusal,
      // in the native core's words (`NAMED`).
      const e = new FennecError(replicas.has(this) && res.message.endsWith(UNBUILT) ? NAMED : res.message);
      // A text of several says which statement stopped it, from 0, as a
      // `/batch` does.
      if (typeof res.at === 'number') e.at = res.at;
      // What a `require n else '<reason>'` said, as a server's 412 says it.
      if (typeof res.reason === 'string') e.reason = res.reason;
      // Refused for collation data the module has not been handed: which,
      // and how many statements before this one ran (`query` runs it again
      // only when none did).
      if (res.chunks) Object.assign(e, { collation: res.chunks, ran: res.ran ?? 0 });
      throw e;
    }
    // Between `"rows":`, which no column's name holds, and the two braces after.
    if (how === TEXT) res.result.text = out.slice(out.indexOf('"rows":') + 7, -2);
    return res.kind === 'rows' ? res.result : res;
  }

  /**
   * `run`, fetching the collation data a statement is refused for and
   * running it again: the module carries `latin`, and a statement that
   * compares text of another script in a collation needs that script's
   * data first. Only a statement nothing ran before is run again -- the
   * refusal comes before it changes anything, but a statement ahead of it
   * in the same text may have.
   */
  async query(sql, params = [], opts) {
    here(opts, 'query');
    return this.#fetching(sql, params, false, opts);
  }

  async #fetching(sql, params, quiet, how) {
    for (;;) {
      try {
        return this.#run(sql, params, null, quiet, how);
      } catch (e) {
        if (!e.collation || e.ran || !(await this.#fetched(e.collation))) throw e;
      }
    }
  }

  /**
   * Hands the module the collation data `names` names -- `'all'` for every
   * script's. It carries `latin`; `collate und` and `collate tr` over other
   * scripts need theirs: greek, cyrillic, middle-east, indic,
   * southeast-asia, east-asia, han, han-ext, symbols, other, smp. `query`
   * and the builder fetch what a statement needs by themselves; this is
   * for having it before the first one does. True when it fetched any.
   */
  async collation(...names) {
    return this.#fetched(names.includes('all') ? this.#collationState().chunks : names);
  }

  /** `{chunks, loaded}`: every chunk's name, and a bit each for those here. */
  #collationState() {
    return JSON.parse(this.#readString(this.#wasm.fennec_collation()));
  }

  /**
   * Fetches and hands over those of `names` the module has not got. False
   * when it had them all: what refused a statement was not their absence.
   */
  async #fetched(names) {
    const { chunks, loaded } = this.#collationState();
    const want = names.filter((name) => {
      const i = chunks.indexOf(name);
      if (i < 0) throw new FennecError(`no collation data named ${JSON.stringify(name)}; there are ${chunks.join(', ')}`);
      return !(loaded & (1 << i));
    });
    const got = await Promise.all(want.map((name) => this.#chunk(name)));
    got.forEach((bytes, k) => {
      const [ptr, len] = this.#write(bytes);
      let at;
      try {
        at = this.#wasm.fennec_add_chunk(ptr, len);
      } finally {
        this.#wasm.fennec_free(ptr, len || 1);
      }
      if (chunks[at] !== want[k]) {
        throw new FennecError(`${want[k]}.bin is not this module's collation data (another version's?)`);
      }
    });
    return want.length > 0;
  }

  async #chunk(name) {
    const from = this.#collation;
    if (!from) {
      throw new FennecError(
        `the collation data ${name} is needed: open the module with { collation } -- ` +
          `the URL of the directory holding ${name}.bin, or a function returning its bytes`,
      );
    }
    let got = typeof from === 'function' ? await from(name) : await fetch(new URL(`${name}.bin`, from));
    if (typeof got?.arrayBuffer === 'function') {
      if (got.ok === false) throw new FennecError(`${name}.bin: HTTP ${got.status}`);
      got = await got.arrayBuffer();
    }
    return got instanceof Uint8Array ? got : new Uint8Array(got.buffer ?? got);
  }

  /**
   * The database against a schema declared in code -- its description,
   * `{format, collections, migrations}` (`@fennecdb/web/schema`'s
   * `describe`) -- in the engine: `'plan'` says what an apply would do,
   * `'apply'` runs the migrations not yet recorded and makes what only
   * adds, one block, or nothing while anything is refused. Answers
   * `{applied, ran, migrations, statements, refusals}`; `Fennec.open`'s
   * `schema` is this, and throws on a refusal.
   */
  checkSchema(description, mode = 'plan') {
    const call = this.#wasm.fennec_schema;
    if (!call || mode === 'follow') {
      throw new FennecError(call ? 'a database in the page is its own: it plans or applies' : 'this fennec.wasm was built without the schema check');
    }
    const [p, l] = this.#write(typeof description === 'string' ? description : JSON.stringify(description));
    let out;
    try {
      out = JSON.parse(this.#readString(call(this.#handle, p, l, mode === 'apply' ? 1 : 0, this.now())));
    } finally {
      this.#wasm.fennec_free(p, l || 1);
    }
    if (out.kind === 'error') throw Object.assign(new FennecError(out.message), out.chunks ? { collation: out.chunks, ran: 0 } : {});
    if (out.applied) {
      if (this.#lives?.size) this.#touch();
      kept.get(this)?.flush();
    }
    return out;
  }

  /**
   * The database's schema as the engine describes a server's (`GET
   * /_schema`): a description, or with `'fennecql'` `{format, fennecql}`,
   * the statements that make it.
   */
  describe(as = 'json') {
    const out = JSON.parse(this.#readString(this.#wasm.fennec_schema(this.#handle, 0, 0, as === 'fennecql' ? 4 : 3, this.now())));
    if (out.kind === 'error') throw new FennecError(out.message);
    return out;
  }

  /**
   * `FennecHttp.batch` in the page: the same items and answers, one block,
   * each statement with its own parameters. A refusal names its statement
   * (`at`) and how many stayed applied (`completed`): none, but for a
   * batch holding a `compact`, whose statements run on their own -- each
   * read, and its parameters counted, before the first.
   */
  async batch(items, opts) {
    here(opts, 'batch');
    if (!Array.isArray(items) || items.length === 0) throw new FennecError('batch takes a list of statements');
    const list = items.map(statementOf);
    const whole = !list.some(([sql]) => COMPACT.test(sql));
    // Looked at first beside a `compact`, which keeps what ran, and where a
    // text looked at before is handed more than it names.
    let shared = (!whole || list.some(([sql, params]) => this.#named.get(sql)?.length < params.length)) && this.#shared(list, whole);
    for (;;) {
      try {
        return this.#batch(list, whole, shared);
      } catch (e) {
        // Else where a line holds a value to spare, and run again.
        if (!shared && SPARE.test(e.message)) shared = this.#shared(list, whole);
        else if (!e.collation || e.completed || !(await this.#fetched(e.collation))) throw e;
      }
    }
  }

  /** A batch's lists `held` to what its texts name, none of it run: true, or a refusal. */
  #shared(list, whole) {
    let asks;
    try {
      const names = inOrder(list, false, (sql, params) => {
        // The module refuses one missing before any to spare, and beside a
        // `compact` a value it cannot be handed before the first runs.
        const kept = whole && this.#named.get(sql);
        if (kept && kept.every((i) => i < params.length)) return kept;
        asks ??= !!block(this, 3).asks;
        // A module from before this would run what it is handed.
        if (!asks) return null;
        const names = [...new Set(this.#run(sql, params, null, true).names)];
        if (this.#named.size >= 256) this.#named.clear();
        if (sql.length <= 1024) this.#named.set(sql, names);
        return names;
      });
      if (names[0]) held(list, names);
      return true;
    } finally {
      if (asks !== undefined) block(this, 2);
    }
  }

  /** The statements in this task -- nothing comes between them -- in a block unless `whole` is false, `shared` where their lists were looked at. */
  #batch(list, whole, shared) {
    let results;
    // A module from before this puts back under 5, and says nothing.
    if (whole && !block(this, 5).asks) block(this, 0);
    try {
      if (shared) block(this, 4);
      results = inOrder(list, !whole, (sql, params) => {
        const { kind, rows, facets, count, collections, message } = this.#run(sql, params, null, true);
        return rows ? (facets ? { rows, facets } : { rows }) : kind === 'affected' ? { affected: count } : collections ? { collections } : { message };
      });
      block(this, whole ? 1 : 2);
    } catch (e) {
      block(this, 2);
      throw e;
    } finally {
      if (this.#lives?.size) this.#touch();
      kept.get(this)?.flush();
    }
    return { results, seq: this.changeSeq, history: null, replayed: false };
  }

  /**
   * Returns the query result as a plain array of objects, the counts a
   * `facet` asked for as its `facets`.
   */
  rows(sql, params = [], opts) {
    return rowsOf(this.run(sql, params, opts));
  }

  /**
   * Query builder. Validates the collection name and binds the query to
   * this connection.
   * @param {string} name
   * @returns {Query}
   */
  from(name) {
    return new Query({
      collection: ident(nameOf(name), 'collection'),
      exec: (sql, params, held) => this.query(sql, params, held),
      // What `useLiveQuery` finds the query's database by.
      context: this,
      rel: declared.get(this)?.relations,
    });
  }

  /**
   * `call <name> $1`, as `FennecHttp.call` sends it. A named statement is a
   * server's: the module refuses it in words of its own ("named statements
   * are a server's; this module is built without them"), and a sync
   * replica's local database in the sync's (`NAMED`) -- so a call from a
   * page goes through the HTTP client, `connect(url).call(...)` or
   * `sync.remote.call(...)`. `{ wait }` and a key are a server's too (`servers`).
   */
  async call(name, args, opts) {
    here(opts, 'call', [...RUN, 'claims']);
    return this.query(...call(name, args, opts).toCall());
  }

  /**
   * Live query: `cb` is handed the rows now, and again after every write
   * to a collection the query reads -- a `run` of this page's, the
   * builder's writes, a `restore` or `openFile` loading the database.
   * `query` is a builder `Query`, a FennecQL text, or `[text, params]` (what
   * `toFennecQL` gives). The collections a builder query reads are known;
   * a text's are named with `{collections}`, and without them every write
   * runs it again. Returns the function that stops it.
   *
   * The writes of one task run each live query once, in a microtask after
   * it, from scratch: well under a millisecond in the page (`FennecSync.live`
   * says why nothing finer).
   *
   * @param {{onError?: Function, params?: Array, collections?: string[]}} opts
   */
  live(query, cb, opts = {}) {
    this.#lives ??= new Lives(this);
    return this.#lives.add(query, cb, opts, (sql, params) => this.#fetching(sql, params, true), opts.onError ?? this.onError);
  }

  /** The live queries looked at after the task that wrote: once, however many writes it made. */
  #touch() {
    if (this.#due) return;
    this.#due = true;
    queueMicrotask(() => {
      this.#due = false;
      this.#lives.tick();
    });
  }

  /**
   * What changed since `since`: `{seq, horizon, collections}`.
   *
   * When `collections === null` the cursor has fallen behind the change
   * ring and there is no telling which collection changed -- the caller
   * must treat everything as stale. Live queries are built on this.
   */
  changes(since = 0) {
    return JSON.parse(
      this.#readString(this.#wasm.fennec_changes(this.#handle, since)),
    );
  }

  /** Current value of the change counter. */
  get changeSeq() {
    // `since` is ahead of the counter: the Rust side never scans the ring.
    return this.changes(Number.MAX_SAFE_INTEGER).seq;
  }

  /**
   * Entry count of the change ring. Locally its only effect is how far
   * behind a live query may fall and still catch up; on overflow the
   * answer is simply "everything is stale" -- no data is lost.
   */
  setChangeCapacity(n) {
    // The module takes a `u32`: 2^32 went over as 0, a ring of one.
    if (whole(n, 'capacity') > 0xffffffff) throw new FennecError(`capacity must be at most ${0xffffffff}: ${n}`);
    this.#wasm.fennec_set_change_capacity(this.#handle, n);
  }

  /** Collection schemas (the `collections` output). */
  schemas() {
    return this.run('collections').collections ?? [];
  }

  /** Collection statistics. */
  stats() {
    return JSON.parse(this.#readString(this.#wasm.fennec_stats(this.#handle)));
  }

  /** Byte image of the whole database (to write into IndexedDB/OPFS). */
  snapshot() {
    const parts = [...this.snapshotChunks()];
    if (parts.length === 1) return parts[0];
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    let at = 0;
    for (const p of parts) {
      out.set(p, at);
      at += p.length;
    }
    return out;
  }

  /**
   * The image a mebibyte at a time, each let go of in the module as it is
   * taken: the image is never in the module twice, nor whole here -- which
   * a Durable Object's 128 MB needs, its storage taking pieces anyway.
   */
  *snapshotChunks() {
    const w = this.#wasm;
    const noRoom = "quota: the module's memory has no room for the image: the database stands";
    // A module from before chunks gives the image whole.
    const n = w.fennec_snapshot_chunks?.(this.#handle) ?? 1;
    // Refused: -1 (`u32::MAX`) a graph's record the module's memory has no
    // room for, -2 anything else. Taken for a count, a page stored the
    // image cut at that record as if whole.
    if (n < 0) throw new FennecError(n === -1 ? noRoom : 'the module could not make the image: the database stands');
    for (let i = 0, got = 0, end; i < n; i++) {
      const p = (w.fennec_snapshot_chunks ? w.fennec_snapshot_chunk : w.fennec_snapshot)(this.#handle);
      // Null: no room for the chunk, the image let go of.
      if (!p) throw new FennecError(noRoom);
      const chunk = this.#readBytes(p);
      end ??= imageEnd(chunk);
      got += chunk.length;
      // Not as long as its head says -- cut at a refused record, its body
      // said empty -- thrown in the place of its last chunk, never stored.
      if (i === n - 1 && end >= 0 && end !== got) throw new FennecError(`the module's image is cut short: ${got} bytes, its head says ${end}`);
      yield chunk;
    }
  }

  /**
   * Starts keeping the writes for `drain()`, or with `false` stops;
   * `persist` and `openFile` start it themselves.
   */
  journal(on = true) {
    this.#wasm.fennec_journal(this.#handle, on ? 0 : 1);
  }

  /**
   * The writes since the last drain, `{replace, bytes}`: frames to append
   * to a stored image, or with `replace` an image to store instead.
   */
  drain() {
    const b = this.#readBytes(this.#wasm.fennec_drain(this.#handle));
    return { replace: b[0] === 1, bytes: b.subarray(1) };
  }

  /**
   * Restores from a byte image in place of what the database held, and
   * returns how many of its bytes that took: all of them, or those before a
   * last record a crash cut short. An image whose collated text needs
   * collation data the module has not been handed is refused, as `run`
   * refuses a statement (`e.collation`): `restore` fetches it and loads the
   * image again. A load the module refuses leaves the database empty.
   */
  load(bytes) {
    return this.#load(bytes, false);
  }

  /** `load`, `again` where a refusal for collation data is fetched for and loaded again (`#loading`). */
  #load(bytes, again) {
    if (!(bytes instanceof Uint8Array)) throw new FennecError('load takes the image as a Uint8Array');
    const len = bytes.length;
    const ptr = this.#room(len);
    this.#into(ptr, len, bytes);
    return this.#take(ptr, len, again);
  }

  /**
   * Room in the module for an image of `len`: never 0, which is the module's
   * own data, and never for a length that is not one (`lengthOf`).
   */
  #room(len) {
    if (kept.has(this)) throw new FennecError('the database is kept in a file (openFile): a load would leave the file behind');
    lengthOf(len, "an image's length");
    const ptr = this.#wasm.fennec_alloc(len) >>> 0;
    if (!ptr) throw new FennecError(`no room for an image of ${len} bytes`);
    return ptr;
  }

  /** Loads the image at `ptr`, an allocation of `len` the module takes, in place of the database. */
  #take(ptr, len, again) {
    // Another database whatever the module answers: kept, `persist` appended
    // its writes to the record of the one before. The next stores an image.
    stored.delete(this);
    // The module keeps the bytes it is handed and reads the documents out
    // of them, rather than copy each into memory of its own: 10 000 rows of
    // 768 dimensions restored held 97 MB, and hold 66. One from before
    // copies them, and the bytes are freed here.
    const owned = this.#wasm.fennec_load_owned;
    let r;
    try {
      r = (owned ?? this.#wasm.fennec_load)(this.#handle, ptr, len);
    } finally {
      if (!owned) this.#wasm.fennec_free(ptr, len);
    }
    // Another database now, or an empty one, whose counter may stand where
    // a live query's cursor did: every live query runs again, whatever the
    // ring says -- before a refusal too, or they showed rows gone. But for
    // one for collation data the caller fetches to load again: run while
    // it was fetched, they read the database emptied, told their
    // collection was not there, and run once the load lands or gives up.
    const fetching = again && r !== -1 && (r & 2) !== 0;
    if (this.#lives?.size) {
      this.#lives.stale();
      if (!fetching) this.#touch();
    }
    // No room for what the load builds, the database emptied: never taken for bytes that are no database (`loads`).
    if (r === -1) throw new FennecError("the module's memory has no room to load the image: the database is emptied");
    if (r & 2) {
      const { chunks } = this.#collationState();
      const e = new FennecError('the image needs collation data the module has not been handed');
      throw Object.assign(e, { collation: chunks.filter((_, i) => (r >>> 2) & (1 << i)), ran: 0 });
    }
    if (r !== 0) throw new FennecError(NOT_AN_IMAGE);
    return this.#wasm.fennec_loaded(this.#handle) >>> 0;
  }

  /** `load`, fetching the collation data the image needs and loading it again. */
  async loadAsync(bytes) {
    return this.#loading(() => this.#load(bytes, true));
  }

  /**
   * `load()` again until it lands, the collation data each refusal names
   * fetched first. The live queries a refusal for it left stale run where
   * this gives up, against the database the refusal emptied.
   */
  async #loading(load) {
    let emptied = false;
    try {
      for (;;) {
        try {
          return await load();
        } catch (e) {
          if (!e.collation) throw e;
          emptied = true;
          if (!(await this.#fetched(e.collation))) throw e;
        }
      }
    } catch (e) {
      if (emptied && this.#lives?.size) this.#touch();
      throw e;
    }
  }

  /**
   * `loadAsync` over an image in parts, `length` bytes in all: `parts()`
   * gives them in order (`Uint8Array`s or `ArrayBuffer`s, iterable or async
   * iterable), each copied where it goes in the module's memory. Joined
   * first, a Durable Object's image stood in its 128 MB two and three
   * times over. Called again for collation data: a refused load lets the
   * bytes go.
   */
  async loadParts(length, parts) {
    return this.#loading(() => this.#loadParts(length, parts()));
  }

  async #loadParts(length, parts) {
    const ptr = this.#room(length);
    let at = 0;
    const put = (p) => {
      const bytes = p instanceof ArrayBuffer ? new Uint8Array(p) : p;
      // Anything else's `length` is not its bytes': a `DataView` has none,
      // and the next part went at `ptr + NaN`, the module's address 0.
      if (!(bytes instanceof Uint8Array)) throw new FennecError('each part is a Uint8Array or an ArrayBuffer');
      if (at + bytes.length > length) throw new FennecError(`the parts hold more than the ${length} bytes said`);
      // A view each part: an await may let in a write that grows the memory.
      this.#into(ptr, length, bytes, at);
      at += bytes.length;
    };
    try {
      // A plain iterable with no await: nothing runs between its parts.
      if (parts[Symbol.asyncIterator]) for await (const p of parts) put(p);
      else for (const p of parts) put(p);
      if (at !== length) throw new FennecError(`the parts hold ${at} bytes, not the ${length} said`);
    } catch (e) {
      this.#wasm.fennec_free(ptr, length);
      throw e;
    }
    return this.#take(ptr, length, true);
  }

  /**
   * Lets the database go, and its file (`openFile`) as the file's `close`
   * does. After a trap it enters the module no more and throws nothing:
   * thrown, it kept the file's name from the open the error asks for.
   */
  close() {
    closed.add(this);
    this.#lives?.clear();
    try {
      kept.get(this)?.close();
    } finally {
      if (!halted.has(this.#wasm)) this.#wasm.fennec_close(this.#handle);
    }
  }
}

// ------------------------------------------------------------ live queries

/**
 * The live queries over one database: `Fennec.live`'s and `FennecSync.live`'s.
 * The change ring says which collections were written since a cursor
 * (`changes`), a block's once it lands whole, so the notice costs a write
 * nothing: it is asked for once after a burst of writes, and only by a
 * database holding a live query. Each holder says when (`tick`): a page's
 * own database after the task that wrote, a replica at the next frame. A
 * seed in parts lands in one block once its last part came, so no tick sees
 * it half way.
 */
class Lives {
  #db;
  #subs = [];
  #cursor;
  #all = false;

  constructor(db) {
    this.#db = db;
    this.#cursor = db.changeSeq;
  }

  get size() {
    return this.#subs.length;
  }

  /** A live query: `cb` handed its rows now, and again after a write it may read. */
  add(query, cb, opts, exec, onError) {
    if (typeof cb !== 'function') throw new FennecError('live(query, cb): cb must be a function');
    let rows;
    let reads;
    if (query instanceof Query) {
      const bound = query.plain().bind(exec);
      rows = () => bound.rows();
      reads = query.reads;
    } else {
      const [sql, params] = typeof query === 'string' ? [query, opts.params ?? []] : Array.isArray(query) ? query : [];
      if (typeof sql !== 'string') throw new FennecError('live: a Query, a FennecQL text, or [text, params]');
      rows = async () => rowsOf(await exec(sql, params ?? []));
      reads = null;
    }
    if (opts.collections) reads = opts.collections.map((c) => ident(c, 'collection'));
    // With none before it no tick has kept the cursor up: it starts here,
    // where the first run reads.
    if (this.#subs.length === 0) this.#cursor = this.#db.changeSeq;
    const entry = { rows, reads, cb, onError, on: true };
    this.#subs.push(entry);
    // The first rows right away: a subscriber should not start on a blank
    // screen. An error with no `onError` to go to is a rejection nothing
    // waits for, as it is at a tick.
    this.#run(entry);
    return () => {
      entry.on = false;
      const i = this.#subs.indexOf(entry);
      if (i >= 0) this.#subs.splice(i, 1);
    };
  }

  /** Every live query runs at the next tick: the database was replaced. */
  stale() {
    this.#all = true;
  }

  clear() {
    for (const e of this.#subs) e.on = false;
    this.#subs.length = 0;
  }

  /**
   * Runs again the live queries that read what was written since the last
   * tick -- collection granularity: anything finer (intersecting id sets)
   * would cost more than the local query itself.
   */
  async tick() {
    const info = this.#db.changes(this.#cursor);
    this.#cursor = info.seq;
    const dirty = this.#all || info.collections === null ? null : new Set(info.collections);
    this.#all = false;
    // Only reads since: nothing to run again, not even a query whose
    // collections are not known.
    if (dirty?.size === 0) return;
    let failed = null;
    for (const e of [...this.#subs]) {
      if (dirty && e.reads && !e.reads.some((c) => dirty.has(c))) continue;
      // One that throws does not keep the rest from their rows.
      await this.#run(e).catch((err) => {
        failed ??= { err };
      });
    }
    if (failed) throw failed.err;
  }

  async #run(e) {
    try {
      const rows = await e.rows();
      // Stopped while it ran: its rows go nowhere.
      if (e.on) e.cb(rows);
    } catch (err) {
      if (!e.on) return;
      if (e.onError) e.onError(err);
      else throw err;
    }
  }
}

/** `collate/` beside the module, where `make wasm` puts the collation data. */
function beside(src) {
  if (typeof src !== 'string' && !(src instanceof URL)) return null;
  try {
    return new URL('collate/', new URL(src, globalThis.location?.href));
  } catch {
    return null;
  }
}

/**
 * Refuses, in parameters about to be JSON, what `JSON.stringify` writes as
 * a `null` nobody wrote, or leaves out: `sent`'s, as `normalize` refuses
 * them on the way to a server, and a date that is none -- and a typed array
 * inside a value, `{"0":1}` where a server is sent `[1]`. Every `run` meets
 * it, so it copies nothing, and calls `odd` for no text, number or boolean
 * (docs/design/js-client.md#options weighs it).
 */
function written(v, what, within) {
  if (Array.isArray(v)) {
    for (let i = 0; i < v.length; i++) {
      const x = v[i];
      if (typeof x === 'number' ? x - x !== 0 : typeof x !== 'string' && typeof x !== 'boolean') odd(x, what, within && i);
    }
    return;
  }
  for (const k in v) {
    const x = v[k];
    if (typeof x === 'number' ? x - x !== 0 : typeof x !== 'string' && typeof x !== 'boolean' && x !== undefined && Object.hasOwn(v, k)) odd(x, k);
  }
}

/** One value `written` stops at; `at` its place in a list within a value (`sent`). */
function odd(x, what, at) {
  if (x === null || typeof x !== 'object') sent(x, what, at);
  else if (Array.isArray(x)) written(x, what, true);
  else if (x instanceof Date) {
    if (Number.isNaN(x.getTime())) throw new FennecError(`${what} is an invalid Date -- did you mean 'null'?`);
  } else if (ArrayBuffer.isView(x)) {
    throw new FennecError(`${what} is ${kindOf(x)}, which JSON writes as an object -- did you mean Array.from(..)?`);
  } else if (typeof x.toJSON !== 'function') {
    notText(x);
    if (!plain(x)) fieldsOf(x, 'a value');
    written(x, what);
  } else {
    // What it wrote itself as in the JSON.
    const y = itself(x, what);
    if (typeof y === 'object') odd(y, what);
  }
}

/** The options of a run whose parameters `JSON.parse` made: a stream's rows, which hold nothing `written` looks for. */
const PARSED = Object.freeze({});
/** Of one whose parameters `exactly` made: each int a number would round goes as its digits. */
const EXACT = Object.freeze({});
/** Of a read whose rows are answered with their JSON as the module wrote it, `text`: every digit of an int that `rows` rounds. */
const TEXT = Object.freeze({});

/**
 * A page's `call`, held to the options a server's client takes and refused
 * those a server alone keeps (`servers`): one component runs over both, and
 * `{ require: 5 }`, refused over HTTP, was passed over here. A builder's
 * read is not asked.
 */
function here(opts, call, takes = RUN) {
  if (opts === undefined || opts === PARSED || opts === EXACT || opts === TEXT || opts?.[BUILT]) return;
  servers(only(opts, call, takes, SAID));
}

// Whether this machine's typed arrays are little-endian, as the module
// reads the vectors `vectorsApart` hands it. Every browser's are.
const LITTLE = new Uint8Array(new Uint32Array([1]).buffer)[0] === 1;

/**
 * The parameters that are vectors, apart from the rest, as `f32`s: a
 * typed array, whatever numbers it holds, or an array of finite numbers,
 * which the module reads as a vector either way. Each goes over as its
 * place among the parameters and its length, then its values, and the JSON
 * holds `null` where it goes. Written out as text and read back, a page of
 * 200 768-dim vectors spent most of its time on the digits, both sides of
 * the call. A `-0` goes over as `0`, as JSON writes it, so either way
 * stores the same vector. Those at `asJson` stay in the JSON: a json field
 * keeps a list's numbers as written, which the module asks for by their
 * places. One each of whose numbers is a finite one an `f32` holds exactly
 * -- a `Float32Array`'s, an int short of 2^24, `0.5`, not `0.1` -- goes
 * marked exact, its place's top bit set, and an `[int]` or a `[float]`
 * takes it as it came (`fennec_abi::EXACT`).
 */
function vectorsApart(params, asJson = null) {
  const found = [];
  let size = 0;
  params.forEach((p, i) => {
    if (asJson?.includes(i)) return;
    const typed = !Array.isArray(p);
    const list = !typed || (ArrayBuffer.isView(p) && !(p instanceof DataView)) ? p : null;
    if (!LITTLE || !list || list.length === 0) return;
    // A typed array of BigInts is no vector: its ints, as the builder sends them.
    if (typed && typeof list[0] === 'bigint') {
      params = params.slice();
      params[i] = normalize(p);
      return;
    }
    // A typed array's numbers pass as they are, a NaN or an infinity among
    // them, as a native binding hands its `f32`s: the module refuses a
    // vector holding one where a vector field or `near` takes it, naming the
    // element -- in the JSON a NaN was `null` and the array an object, which
    // no vector field takes. An array's NaN or infinity keeps it in the
    // JSON, `null` there as a server is sent it. A number past an `f32`'s
    // range, `1e39`, goes over as the `f32`'s infinity, which the module
    // refuses so too, as a server reading its digits does; none of these
    // is exact, so a list of numbers asks for it as JSON, as written.
    let exact = true;
    for (let k = 0; k < list.length; k++) {
      const x = list[k];
      if (typeof x !== 'number' || (!typed && !Number.isFinite(x))) return;
      if (exact && !(Math.fround(x) === x && Number.isFinite(x))) exact = false;
    }
    found.push(exact ? -1 - i : i);
    size += 8 + 4 * list.length;
  });
  if (found.length === 0) return [params, null];
  const bytes = new Uint8Array(size);
  const words = new Uint32Array(bytes.buffer);
  const floats = new Float32Array(bytes.buffer);
  const json = params.slice();
  let at = 0;
  for (const f of found) {
    const i = f < 0 ? -1 - f : f;
    const n = params[i].length;
    words[at] = f < 0 ? (i | 0x80000000) >>> 0 : i;
    words[at + 1] = n;
    floats.set(params[i], at + 2);
    for (let k = at + 2; k < at + 2 + n; k++) if (floats[k] === 0) floats[k] = 0;
    json[i] = null;
    at += 2 + n;
  }
  return [json, bytes];
}

// ------------------------------------------------------------- persistence
// What is stored is what a file would hold: an image under the key, and the
// writes since, as chunks under `key#000000001`, `key#000000002`, ... A
// persist after the first stores only what was written since the last, so
// its cost follows the write rather than the database: before, every one
// wrote the whole image.

const DB_NAME = 'fennecdb';
const STORE = 'images';
/** Once the chunks outgrow this share of the image, a new image replaces them. */
const FOLD = 0.5;

/**
 * The image a fold of the stored chunks writes, or null where the module
 * refuses it (`snapshotChunks`, no room for a graph's record): the frames
 * just drained are then appended as they would have been. Drained, they
 * are nowhere else -- thrown, the next save appended the writes after
 * them, and the page's copy lacked them.
 */
function folded(fennec) {
  try {
    return fennec.snapshot();
  } catch {
    return null;
  }
}

/** Per database, where its chunks stand: `{key, next, image, chunks}`, and the tag the next one is sealed after (`tag`). */
const stored = new WeakMap();

const chunkKey = (key, n) => `${key}#${String(n).padStart(9, '0')}`;

// Sealed with a `CryptoKey` (AES-GCM), each record is `{v, gen, iv, data}`
// -- the image -- or `{iv, data}`, a chunk, its tag over the key it is
// stored under, the image's generation, its place and the tag of the record
// before it: a chunk moved, dropped from the middle, kept from an image
// before or put after another than the one it was sealed after is refused,
// as is one byte changed. A store cut short, which the page goes on from,
// opens as it stood or as the page went on, never with a chunk it cut
// (docs/design/js-client.md#sealed-chunks-in-a-chain). The generation is
// random and new with each image, since the chunks' numbers start again
// under it. Version 1 (no `v`, 0.2.0's) covers no tag before: it restores as
// it was sealed, and the next `persist` stores an image over it.
const te = new TextEncoder();
const CHAINED = 2;
/** The tag WebCrypto's AES-GCM appends to what it seals: 128 bits, its default. */
const TAG = 16;
const NONE = new Uint8Array(0);

/** What a record's tag covers beside its bytes: version 1's, or version 2's with the tag `before` it. */
function aad(v, key, gen, n, before) {
  if (v === 1) return te.encode(`fennecdb\0${key}\0${gen}\0${n}`);
  // Never a version 1 AAD: its prefix is another from its ninth byte on.
  const head = te.encode(`fennecdb/${v}\0${key}\0${gen}\0${n}\0`);
  const out = new Uint8Array(head.length + before.length);
  out.set(head);
  out.set(before, head.length);
  return out;
}

/** A sealed record's tag, as it is stored: the last bytes of its `data`. */
function tagOf(rec) {
  const d = ArrayBuffer.isView(rec.data) ? new Uint8Array(rec.data.buffer, rec.data.byteOffset, rec.data.byteLength) : new Uint8Array(rec.data);
  return d.slice(Math.max(0, d.length - TAG));
}

/** `bytes` sealed as version 2 at place `n` -- 0 the image -- after the record whose tag is `before`. */
async function seal(ck, key, gen, n, bytes, before) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const data = new Uint8Array(await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: aad(CHAINED, key, gen, n, before) }, ck, bytes));
  return n === 0 ? { v: CHAINED, gen, iv, data } : { iv, data };
}

async function unseal(ck, key, v, gen, n, rec, before) {
  try {
    return new Uint8Array(await crypto.subtle.decrypt({ name: 'AES-GCM', iv: rec.iv, additionalData: aad(v, key, gen, n, before) }, ck, rec.data));
  } catch {
    throw new FennecError(`${key}: record ${n} does not open: another key, the stored bytes changed or a record before it replaced`);
  }
}

const isSealed = (rec) => rec != null && rec.data != null && rec.iv != null;
/**
 * The range `key`'s chunks are in. Other keys can be too -- `notes#1` is
 * between `notes#000000000` and `notes#999999999` -- so what it holds is
 * read as `isChunk` says: the range alone, `key#` to `key#\uffff`, took
 * another key's records, `notes#archive` and its chunks among them. A key
 * named `key#` and nine digits is read as one of its chunks all the same:
 * the docs say to avoid such names, `persist` taking any.
 */
const chunkRange = (key) => IDBKeyRange.bound(chunkKey(key, 0), `${key}#999999999`);
const isChunk = (key, k) => /^\d{9}$/.test(k.slice(key.length + 1));

/** Deletes `key`'s chunks in `os`'s transaction, and no other key's. */
function dropChunks(os, key) {
  const range = chunkRange(key);
  const keys = os.getAllKeys(range);
  keys.onsuccess = () => {
    const mine = keys.result.filter((k) => isChunk(key, k));
    // One delete where the range holds this key's chunks alone, as it nearly always does.
    if (mine.length === keys.result.length) os.delete(range);
    else for (const k of mine) os.delete(k);
  };
}

/** Where a replica's token for `key` is kept: an array, never a string key `persist` or `putState` writes. */
const ownerKey = (key) => ['fennecdb/owner', key];

const randomHex = () => [...crypto.getRandomValues(new Uint8Array(8))].map((b) => b.toString(16).padStart(2, '0')).join('');

/**
 * The connection every call shares, opened by the first and kept: a call
 * opening its own and closing it took 8 to 10 ms once the page had sat
 * idle 3 s, in Chrome and Firefox alike, and Firefox 0.6 to 2.4 ms more
 * back to back (web/browser/). It lets go when a delete or an upgrade of
 * the database asks -- left open, connections held both up -- or the
 * browser closes it, and the next call opens another.
 */
let shared = null;
function idb() {
  const factory = indexedDB;
  if (shared?.factory !== factory) {
    const entry = { factory, db: null };
    const drop = () => {
      if (shared === entry) shared = null;
    };
    entry.opening = new Promise((res, rej) => {
      const req = factory.open(DB_NAME, 1);
      req.onupgradeneeded = () => req.result.createObjectStore(STORE);
      req.onsuccess = () => {
        const db = (entry.db = req.result);
        db.onversionchange = () => {
          db.close();
          drop();
        };
        db.onclose = drop;
        res(db);
      };
      req.onerror = () => {
        drop();
        rej(req.error);
      };
    });
    shared = entry;
  }
  return shared.opening;
}

/** Thrown by `inStore` asked to write over a connection that has ended. */
const ENDED = new FennecError('the connection the image was stored over has ended');

/**
 * `ask`'s requests of the store in a transaction of `mode`, done: then what
 * the function `ask` returned gives, or the transaction's error. `ask` is
 * handed the store and the connection. Past the quota Chrome aborts at the
 * commit (`abort` alone), and Firefox fails the request before the
 * transaction holds its error -- and then refused the connection's next
 * transactions and requests (InvalidStateError), no `close` said: the
 * connection a transaction failed on is let go, and a call a closed one
 * refuses is asked again of another (web/browser/). With `on`, over that
 * connection alone: once it has ended, nothing is asked and `ENDED` thrown.
 */
async function inStore(mode, ask, on = null) {
  for (let again = false; ; again = true) {
    const db = await idb();
    if (on && db !== on) throw ENDED;
    const forget = () => {
      if (shared?.db === db) shared = null;
      db.close();
    };
    let tx = null;
    let value;
    try {
      tx = db.transaction(STORE, mode);
      value = ask(tx.objectStore(STORE), db);
    } catch (e) {
      // Nothing of it lands: some of its requests may have been made.
      try {
        tx?.abort();
      } catch {}
      forget();
      if (again || e?.name !== 'InvalidStateError') throw e;
      continue;
    }
    return new Promise((res, rej) => {
      const fail = (e) => {
        forget();
        rej(e ?? new FennecError('IndexedDB aborted the transaction'));
      };
      tx.oncomplete = () => res(value?.());
      tx.onerror = (e) => fail(e?.target?.error ?? tx.error);
      tx.onabort = () => fail(tx.error);
    });
  }
}

/** The lock a replica storing under `key` holds, whatever its url, shapes or `leader` (`#lockStore`). */
const storeLock = (key) => `fennecdb/persist:${key}`;

/** How long a closed replica waits for its persist before it lets go of its key's lock (`#letGo`). */
const LET_GO_MS = 5000;

/** Per key, the replicas of this page letting go of it: settled once each has (`#letGo`). */
const letting = new Map();

/** Waits for `letting`, again where one closed on `key` as it waited. */
const letGone = async (key) => {
  for (let w; w !== (w = letting.get(key)); ) await w;
};

/** IndexedDB's own failures reading a store or claiming it, not a store that does not open: tried again, it may (`#takeStore`). */
const unread = new WeakSet();

/** A replica's write refused: another replica claimed the store since, or it was deleted (`persistNow`'s `owner`). */
const taken = new WeakSet();

/**
 * A replica's claim on `key`'s store, made before it reads the store: a
 * token every later write of the key's finds in its own transaction, or
 * stores nothing. IndexedDB runs a store's read/write transactions one at a
 * time, each seeing the ones before: a write of the replica before lands
 * before this claim, and the read after it sees that write, or after, and
 * finds another's token. No lock manager is needed for it.
 */
async function claim(key) {
  const token = randomHex();
  try {
    await inStore('readwrite', (os) => {
      os.put(token, ownerKey(key));
    });
  } catch (e) {
    if (Object(e) === e) unread.add(e);
    throw e;
  }
  return token;
}

/**
 * Deletes what `persist` stored under `key`, its image, its chunks and a
 * replica's claim on it, and nothing else; refused while a replica keeps
 * the key in this browser (with `locks`, the one replicas were given). The
 * connection is let go of: every database's next `persist` in this page
 * stores an image.
 */
export async function unpersist(key, opts = {}) {
  const drop = () =>
    inStore('readwrite', (os, db) => {
      os.delete(key);
      dropChunks(os, key);
      os.delete(ownerKey(key));
      return () => {
        if (shared?.db === db) shared = null;
        db.close();
      };
    });
  const locks = opts.locks ?? globalThis.navigator?.locks;
  // A closed replica's persist first, with a lock manager or none.
  await letGone(key);
  if (!locks) return drop();
  return locks.request(storeLock(key), { ifAvailable: true }, (lock) => {
    if (lock === null) throw new FennecError(`${key} is kept by a replica that runs in this browser (sync's persist): close it first`);
    return drop();
  });
}

/**
 * Per database, the last of its `persist`, `restore` and `openFile` calls.
 * Each reads where the one before left the database -- the next chunk's
 * number, the image's connection, the file it is kept in -- and moves it on
 * only once its own write has landed: two at once read the same number, and
 * the second chunk was stored over the first, its writes lost.
 */
const turns = new WeakMap();

/** Per database, the last `restore` called while it is out: `{prev, loaded, failed}`, `prev` the one out at its call. */
const restoring = new WeakMap();

/**
 * `run()` once every call before it on `fennec` has settled, refused or
 * not: at once when none is out. A `persist` or `openFile` (`call`) made
 * while a `restore` was out is refused when that restore was: the database
 * is not the one it waited for -- emptied, maybe, for an image that never
 * loaded -- and stored, it replaced the record the restore could not read.
 * A later restore that loaded its record answers for those before it; one
 * that found none leaves the database as they left it.
 */
function inTurn(fennec, run, call) {
  const behind = call && restoring.get(fennec);
  const go = () => {
    for (let r = behind; r && !r.loaded; r = r.prev) {
      if (r.failed) throw new FennecError(`${call} refused: the restore it waited for failed (${r.failed.message})`, { cause: r.failed });
    }
    return run();
  };
  const out = turns.get(fennec)?.then(go) ?? go();
  const done = out.then(free, free);
  function free() {
    if (turns.get(fennec) === done) turns.delete(fennec);
  }
  turns.set(fennec, done);
  return out;
}

/**
 * What a store or a file is named by, `call`'s second argument. Options
 * given in its place, the name forgotten, stored under `[object Object]`.
 */
function named(name, call) {
  if (Object(name) === name) throw new FennecError(`${call}: the name is a text, not ${kindOf(name)}`);
  return name;
}

/**
 * The key `persist` and `restore` seal with, null for none. An option
 * misspelt, or the key itself where the options go, stored the image in the
 * clear, and `restore` given the same read it back without a word.
 */
function sealing(call, key, opts) {
  named(key, `${call}(db, key, { cryptoKey })`);
  return sealed(only(opts, call, ['cryptoKey']).cryptoKey);
}

/** `cryptoKey` as it is given, null for none: the `''` of an unset variable and a `false` sealed nothing, and said nothing. */
function sealed(ck) {
  if (ck === undefined || ck === null) return null;
  if (typeof ck === 'object' && typeof ck.then !== 'function') return ck;
  throw new FennecError(`cryptoKey is a CryptoKey, not ${kindOf(ck)}${typeof ck === 'object' ? ': await it first' : ''}`);
}

/**
 * Writes the database into IndexedDB under `key`: the image the first time,
 * then only the writes since the last call, as a chunk. Returns the bytes
 * written. With `{cryptoKey}` (AES-GCM) each is sealed before it is stored.
 * Called while another is out, it stores what was written by its turn.
 */
export async function persist(fennec, key = 'default', opts) {
  const ck = sealing('persist', key, opts);
  return inTurn(fennec, () => persistNow(fennec, key, ck), 'persist');
}

/**
 * Refuses a database `close` let go of, whose image is empty: stored, it
 * replaced the record and its chunks. A call that had not run by the
 * close meets it, a retry, and one that awaited before it touches the database.
 */
function alive(fennec, call) {
  if (closed.has(fennec)) throw new FennecError(`${call} refused: the database was closed`);
}

/** `image`, never an empty one -- a closed database's -- which stored would replace a record with nothing. */
function filled(image) {
  if (image?.length === 0) throw new FennecError('an empty image is never stored');
  return image;
}

/**
 * `persist`'s work, in its turn. With `owner`, a replica's token (`claim`),
 * the record is written only where the store still holds it, asked in the
 * write's own transaction; refused, the write stores nothing (`taken`).
 */
async function persistNow(fennec, key, ck, owner = null) {
  alive(fennec, 'persist');
  if (kept.has(fennec)) throw new FennecError('the database is kept in a file (openFile): persist would take the writes it appends');
  let s = stored.get(fennec);
  let image = null;
  let chunk = null;
  // A chunk follows its image only over the connection that stored the
  // image (`s.db`), open since: one that ended may have ended with the
  // store -- a delete of the database asks it to let go first
  // (`versionchange`), the browser clearing the site's data closes it
  // (`close`, or its requests refused) -- and chunks stored after would
  // restore nothing. Then an image, even with nothing written since, and
  // over a store restored as version 1 (no `tag`).
  if (s?.key !== key || s.ck !== ck || s.db !== shared?.db || (ck && !s.tag)) {
    // The journal begun again drops the writes since the last persist:
    // kept past a refused image, the next chunk under its key lacked them.
    stored.delete(fennec);
    fennec.journal();
    image = fennec.snapshot();
    s = { key, ck, db: null, gen: null, next: 1, image: 0, chunks: 0, tag: null };
    stored.set(fennec, s);
  } else {
    const { replace, bytes } = fennec.drain();
    if (replace) image = bytes;
    else if (bytes.length === 0) return 0;
    else if (s.chunks + bytes.length > s.image * FOLD) image = folded(fennec);
    if (!image) chunk = bytes;
  }
  const gen = image && ck ? randomHex() : s.gen;
  let on = null;
  let rec;
  let refused = false;
  try {
    filled(image);
    rec = !ck ? (image ?? chunk) : image ? await seal(ck, key, gen, 0, image, NONE) : await seal(ck, key, gen, s.next, chunk, s.tag);
    // The connection may end while the record is sealed or the call waits
    // its turn: a chunk is stored over the image's alone.
    const ask = (os, db) => {
      on = db;
      const write = () => {
        if (image) {
          os.put(rec, key);
          dropChunks(os, key);
        } else {
          os.put(rec, chunkKey(key, s.next));
        }
      };
      if (!owner) return write();
      const held = os.get(ownerKey(key));
      held.onsuccess = () => (held.result === owner ? write() : (refused = true));
    };
    await inStore('readwrite', ask, image ? null : s.db);
    if (refused) {
      const e = new FennecError(`${key}: what was written since the last persist is not stored: another replica claimed the store since, or it was deleted`);
      taken.add(e);
      throw e;
    }
  } catch (e) {
    // The drained writes are nowhere now; the next call stores an image --
    // this one, where the image's connection had ended.
    stored.delete(fennec);
    // In this call's turn still: `persist` would wait for this very call.
    // It stores an image, which a database closed meanwhile has not.
    if (e === ENDED) return persistNow(fennec, key, ck, owner);
    throw e;
  }
  // The tag the next chunk is sealed after: this record's, as stored.
  const tag = ck ? tagOf(rec) : null;
  if (image) Object.assign(s, { db: on, gen, next: 1, image: image.length, chunks: 0, tag });
  else Object.assign(s, { next: s.next + 1, chunks: s.chunks + chunk.length, tag });
  return (image ?? chunk).length;
}

/** Free-form state (cursors): next to the image, under a separate key, and never sealed. */
export async function putState(key, value, opts) {
  only(opts, 'putState', [], { cryptoKey: ': it seals nothing, persist does' });
  await inStore('readwrite', (os) => {
    os.put(value, key);
  });
}

/** Reads back what `putState` wrote; `undefined` when absent. */
export async function getState(key) {
  return inStore('readonly', (os) => {
    const req = os.get(key);
    return () => req.result;
  });
}

/**
 * Restores from IndexedDB, the image and its chunks read as one file; later
 * `persist` calls go on adding chunks. Returns false when there is no record.
 * A sealed record needs the `{cryptoKey}` it was sealed with, and a key
 * refuses a record stored in the clear.
 */
export async function restore(fennec, key = 'default', opts) {
  const ck = sealing('restore', key, opts);
  const r = { prev: restoring.get(fennec) };
  restoring.set(fennec, r);
  // Noted inside the turn: before the next call's begins.
  const out = inTurn(fennec, async () => {
    try {
      return (r.loaded = await restoreNow(fennec, key, ck));
    } catch (e) {
      throw (r.failed = e);
    }
  });
  // Out until the promise its caller holds settles: let go of beside the
  // turn, before the caller's own handlers, whose calls run. Let go of as
  // its work ended, jobs earlier, a call made between ran as one made once
  // the failure was seen.
  const answered = () => restoring.get(fennec) === r && restoring.delete(fennec);
  out.then(answered, answered);
  return out;
}

async function restoreNow(fennec, key, ck) {
  alive(fennec, 'restore');
  let on = null;
  let image, chunks;
  try {
    [image, chunks] = await inStore('readonly', (os, db) => {
      on = db;
      const img = os.get(key);
      // The values and their keys, in one order: a key's chunks alone kept.
      const ch = os.getAll(chunkRange(key));
      const ks = os.getAllKeys(chunkRange(key));
      return () => [img.result, ch.result.filter((_, i) => isChunk(key, ks.result[i]))];
    });
  } catch (e) {
    // IndexedDB's own failure, not the store's: read again, it may restore.
    if (Object(e) === e) unread.add(e);
    throw e;
  }
  if (!image) return false;
  if (isSealed(image) !== !!ck) {
    throw new FennecError(ck ? `${key} is stored in the clear, not sealed with a key` : `${key} is sealed: restore needs its cryptoKey`);
  }
  const gen = ck ? image.gen : null;
  let tag = null;
  if (ck) {
    const v = image.v ?? 1;
    if (v !== 1 && v !== CHAINED) {
      throw new FennecError(`${key} is sealed as version ${String(v)}, which a later client wrote and this one does not read`);
    }
    // Each record's tag is in the next one's AAD: read as stored, so they
    // open side by side.
    const tags = v === CHAINED ? [image, ...chunks].map(tagOf) : [];
    image = await unseal(ck, key, v, gen, 0, image, NONE);
    // Opened side by side, refused in order: the first record that does not
    // open is the one named, whichever settled first.
    const opened = await Promise.allSettled(chunks.map((c, i) => unseal(ck, key, v, gen, i + 1, c, tags[i])));
    const bad = opened.find((r) => r.status === 'rejected');
    if (bad) throw bad.reason;
    chunks = opened.map((r) => r.value);
    tag = tags.at(-1) ?? null;
  }
  let bytes = image;
  if (chunks.length) {
    bytes = new Uint8Array(chunks.reduce((n, c) => n + c.length, image.length));
    bytes.set(image, 0);
    let at = image.length;
    for (const c of chunks) {
      bytes.set(c, at);
      at += c.length;
    }
  }
  // Closed while the record was read: the load would find no database.
  alive(fennec, 'restore');
  // The load replaces the database, or refused empties it: `#take` lets go
  // of `stored`, and the next persist stores an image.
  try {
    await fennec.loadAsync(bytes);
    fennec.journal();
    // Its chunks follow over the connection it was read over, as `persist`'s.
    stored.set(fennec, { key, ck, db: on, gen, next: chunks.length + 1, image: image.length, chunks: bytes.length - image.length, tag });
    // The database the code declared its schema for is this one now: checked
    // again, what it adds journaled with the rest.
    await checked(fennec, declared.get(fennec), 'apply');
  } finally {
    // Closed while collation data was fetched or the schema checked: the
    // load called the record corrupt, the check the handle not found.
    alive(fennec, 'restore');
  }
  return true;
}

// ------------------------------------------------------------- file (OPFS)
// A database kept in a file of the origin private file system holds what
// fennec-server holds on disk, byte for byte: an image, then every write since,
// appended as it is made. So a page's file opens with `fennec`, and a
// server's file loads in a page. `run` hands each statement's writes to the
// file and flushes it before it answers, where `persist` stores what was
// written when it is called.
//
// A new image -- a `compact`, or appended writes outgrowing half the image,
// folded as `persist` folds its chunks -- is written into a copy beside the
// file (`<name>~`) and flushed before the file is touched, then over the
// file, and the copy emptied. A crash at any point leaves one of the two
// whole: `openFile` takes the copy when its image is whole -- it holds every
// write the file does and more -- and the file otherwise.

/** Per database, the file it is kept in. */
const kept = new WeakMap();
/**
 * Nor before the writes appended since the image reach this: without it
 * every write to a small database folded, and a new image costs the file
 * three flushes where an append costs one -- 0.92 ms against 0.31 in
 * Chrome 153 (`make file-bench`).
 */
const FOLD_FLOOR = 64 * 1024;
const MAGIC = enc.encode('FENECDB\x01');
/** An image's head: the signature, then `[6][u64 counter][u64 body length]`. */
const HEAD = MAGIC.length + 17;

/** Where the image beginning with `head` ends, or -1 when it is not an image's head. */
function imageEnd(head) {
  if (head.length < HEAD || head[MAGIC.length] !== 6 || MAGIC.some((b, i) => head[i] !== b)) return -1;
  return HEAD + Number(new DataView(head.buffer, head.byteOffset).getBigUint64(MAGIC.length + 9, true));
}

function writeAt(h, bytes, at) {
  for (let done = 0; done < bytes.length; ) {
    const n = h.write(bytes.subarray(done), { at: at + done });
    // Firefox's answer past the quota, where Chrome throws (web/browser/).
    if (!(n > 0)) throw new FennecError('the file took none of a write: the origin is out of room, or its file system failed');
    done += n;
  }
}

function readAt(h, size) {
  const out = new Uint8Array(size);
  for (let done = 0; done < size; ) {
    const n = h.read(out.subarray(done), { at: done });
    if (!(n > 0)) throw new FennecError('the file ended before its size');
    done += n;
  }
  return out;
}

/** `h` holding `bytes` and nothing else, flushed. */
function overwrite(h, bytes) {
  h.truncate(0);
  writeAt(h, bytes, 0);
  h.flush();
}

function refused(name, e) {
  return new FennecError(`${name} refused a write (${e?.message ?? e}); it holds what was written before, and the database has to be opened from it again`, { cause: e });
}

/**
 * How long `openFile` waits for a file held elsewhere: a page loaded again
 * finds its file held until the page before's worker has ended, which
 * Chrome puts off 2 s for a busy one (web/browser/).
 */
const HELD_MS = 3000;
/** The files this worker keeps, by directory (`null`: the origin's) and name: the `FennecFile` keeping each. */
const holding = new Map();

/** A database kept in a file of the origin private file system (`openFile`). */
class FennecFile {
  #fennec; #main; #aside; #name; #size; #image; #where;
  #failed = null;
  #closed = false;

  constructor(fennec, name, main, aside, size, image, where) {
    this.#fennec = fennec;
    this.#name = name;
    this.#main = main;
    this.#aside = aside;
    this.#size = size;
    this.#image = image;
    this.#where = where;
    if (!holding.has(where)) holding.set(where, new Map());
    holding.get(where).set(name, this);
  }

  /**
   * `openFile`'s look at a name this worker keeps: refused while its
   * database runs; let go of once its module stopped, of which nothing runs
   * again: whether it was. A static method, never a static block assigning
   * it: a block runs as the module loads, a side effect a bundler keeps,
   * and with it this class and all it reaches in an app that opens no file
   * (esbuild, minified: 2.0 KB of the 51 KB an app of `connect` bundled to
   * through this module, 0.65 KB brotli).
   */
  static here(where, name) {
    const holder = holding.get(where)?.get(name);
    if (!holder) return false;
    if (!stoppedOf(holder.#fennec)) {
      throw new FennecError(`${name} is kept by another database of this worker: one database at a time writes a file; close that one, or its file, first`);
    }
    holder.close();
    return true;
  }

  /** The file's name in its directory. */
  get name() {
    return this.#name;
  }

  /** Bytes in the file. */
  get size() {
    return this.#size;
  }

  /**
   * Writes what the database wrote since the last call into the file and
   * flushes it; `run` calls it after every statement. Returns the bytes
   * written. Once the file has refused a write every later one is refused:
   * it holds what was written before, and the drained writes are nowhere.
   */
  flush() {
    const { replace, bytes } = this.#fennec.drain();
    if (!replace && bytes.length === 0) return 0;
    if (this.#failed) throw refused(this.#name, this.#failed);
    try {
      if (replace) return this.#rewrite(bytes);
      // Updates to the same rows would grow the file, and the replay of
      // the next open, without end.
      const appended = this.#size - this.#image + bytes.length;
      const image = appended > Math.max(this.#image * FOLD, FOLD_FLOOR) && folded(this.#fennec);
      if (image) return this.#rewrite(image);
      writeAt(this.#main, bytes, this.#size);
      this.#main.flush();
      this.#size += bytes.length;
      return bytes.length;
    } catch (e) {
      this.#failed = e;
      throw refused(this.#name, e);
    }
  }

  /** The file's bytes, which `fennec` and a server open: to download them. */
  bytes() {
    this.flush();
    return readAt(this.#main, this.#size);
  }

  /**
   * Flushes and lets the file go, whatever throws: the database is kept in
   * it no longer; a second call does nothing. After a trap nothing enters
   * the module and nothing is thrown, the handles closed with nothing
   * written: left open, they refused the open the error asks for, as
   * "open elsewhere".
   */
  close() {
    if (this.#closed) return;
    this.#closed = true;
    try {
      if (!stoppedOf(this.#fennec)) this.flush();
    } finally {
      kept.delete(this.#fennec);
      const names = holding.get(this.#where);
      if (names?.get(this.#name) === this) names.delete(this.#name);
      if (names?.size === 0) holding.delete(this.#where);
      try {
        if (!stoppedOf(this.#fennec)) this.#fennec.journal(false);
      } finally {
        try {
          this.#main.close();
        } finally {
          this.#aside.close();
        }
      }
    }
  }

  /** The file holding `image` (and the writes after it) instead, beside it first. */
  #rewrite(image) {
    overwrite(this.#aside, image);
    overwrite(this.#main, image);
    this.#aside.truncate(0);
    this.#aside.flush();
    this.#size = image.length;
    this.#image = Math.max(imageEnd(image), 0);
    return image.length;
  }
}

/**
 * Synchronous access to `name` in `dir`, created if absent; held
 * elsewhere, asked for again for `HELD_MS`, and kept by a database of this
 * worker (`mine`), refused at once or taken.
 */
async function syncAccess(dir, name, mine) {
  const fh = await dir.getFileHandle(name, { create: true });
  if (typeof fh.createSyncAccessHandle !== 'function') {
    throw new FennecError('openFile needs a dedicated worker: the file system hands out synchronous access nowhere else');
  }
  const until = Date.now() + HELD_MS;
  for (;;) {
    try {
      return await fh.createSyncAccessHandle();
    } catch (e) {
      // Safari names a held file InvalidStateError, where the standard
      // (and Chrome and Firefox) say NoModificationAllowedError.
      if (e?.name !== 'NoModificationAllowedError' && e?.name !== 'InvalidStateError') throw e;
      // Kept by a database of this worker whose module stopped, its
      // handles were let go of just now: asked again at once.
      if (mine()) continue;
      if (Date.now() >= until) {
        throw new FennecError(`${name} is open elsewhere (another worker or tab): one database at a time writes a file`, { cause: e });
      }
      // Nothing tells when a handle is let go: asked again.
      await new Promise((r) => setTimeout(r, 50));
    }
  }
}

/** `f()` on the way out of an error, which what it throws never takes the place of. */
function quietly(f) {
  try {
    f();
  } catch {
    // The error on its way out says why.
  }
}

/**
 * Whether `bytes` load, tried in a database of their own. Only the module's
 * word that they are no database says no: anything else -- memory running
 * out, say -- is thrown, since the copy may be the one whole database left.
 */
function loads(fennec, bytes) {
  const trial = sibling(fennec);
  let took;
  try {
    trial.load(bytes);
    took = true;
  } catch (e) {
    // Refused for collation data: they loaded, and the text needs it.
    if (e.collation) took = true;
    // No room, a module that stopped: the copy is no less a database, and
    // a false here empties it.
    else if (e instanceof FennecError && e.message === NOT_AN_IMAGE) took = false;
    else {
      quietly(() => trial.close());
      throw e;
    }
  }
  trial.close();
  return took;
}

/**
 * `loads` of the copy a rewrite left beside `name`, which may be the one
 * whole database left: a copy that cannot be tried -- no room in the
 * module, a module that stopped -- is kept, and the error names it, every
 * `openFile` of `name` refused so until it is dealt with (the docs'
 * "Keeping a database" says how). Thrown as it came, it named neither.
 */
function copyLoads(fennec, copy, name) {
  try {
    return loads(fennec, copy);
  } catch (e) {
    throw new FennecError(
      `${name}~, the copy a rewrite of ${name} left beside it, could not be tried (${e?.message ?? e}): ` +
        `it is kept, since it may hold the database's last writes; save its bytes and open them where there is room, then remove it`,
      { cause: e },
    );
  }
}

/**
 * Keeps the database in a file of the origin private file system, the bytes
 * fennec-server keeps on disk. A file holding some is loaded into the database,
 * which must hold nothing yet; an empty one takes the database's image. From
 * then on `run` appends every statement's writes to it and flushes it before
 * it answers.
 *
 * Only in a dedicated worker, the one place the file system hands out the
 * synchronous access this needs; and one worker at a time, since a second
 * opener is refused -- as a second process over a server's file would
 * corrupt it. A file held elsewhere is waited for 3 s first; one another
 * database of this worker keeps is refused at once, or taken from it,
 * nothing written, once its module stopped (a trap).
 *
 * @param {Fennec} fennec
 * @param {string} name  the file's name in `opts.dir`
 * @param {{dir?: FileSystemDirectoryHandle}} opts  the directory, the root
 *   of the origin private file system unless given
 * @returns {Promise<FennecFile>}
 */
export async function openFile(fennec, name = 'default.fennec', opts) {
  named(name, 'openFile(db, name, { dir })');
  // A `cryptoKey` passed over left a file any page of the origin reads.
  const plainly = ": it seals nothing, the file is fennec-server's own";
  const o = only(opts, 'openFile', ['dir', 'schema', 'migrations', 'relations'], { cryptoKey: plainly, cryptokey: plainly, key: plainly });
  schemaOf(o);
  return inTurn(fennec, () => openFileNow(fennec, name, o), 'openFile');
}

async function openFileNow(fennec, name, opts) {
  alive(fennec, 'openFile');
  if (kept.has(fennec)) throw new FennecError('the database is already kept in a file');
  if (stored.has(fennec)) throw new FennecError('persist keeps this database in IndexedDB: a file would take the writes it stores');
  const dir = opts.dir ?? (await globalThis.navigator?.storage?.getDirectory?.());
  if (!dir) throw new FennecError('openFile needs the origin private file system (navigator.storage.getDirectory)');
  const where = opts.dir ?? null;
  // Asked only once a handle is refused: a database of this worker that
  // keeps the file holds both handles until its file's close, and a handle
  // granted is no file anyone holds.
  const mine = () => FennecFile.here(where, name);
  const main = await syncAccess(dir, name, mine);
  let aside = null;
  // Closed while the file was asked for, its handles are let go of below,
  // and closed while collation data was fetched or the schema checked: the
  // load called the file corrupt, the check the handle not found.
  const live = () => alive(fennec, 'openFile');
  try {
    aside = await syncAccess(dir, `${name}~`, mine);
    live();
    const beside = aside.getSize();
    if (beside > 0) {
      // A rewrite stopped: its copy was flushed before the file was
      // touched when its image is whole, and the file was never touched
      // when it is not.
      const end = imageEnd(readAt(aside, Math.min(beside, HEAD)));
      const copy = end > 0 && end <= beside ? readAt(aside, beside) : null;
      if (copy && copyLoads(fennec, copy, name)) overwrite(main, copy);
      aside.truncate(0);
      aside.flush();
    }
    let size = main.getSize();
    let image;
    if (size === 0) {
      // The journal once the image is in the file: begun before a refused
      // image, it held every write after with no file to drain it.
      const snap = filled(fennec.snapshot());
      overwrite(main, snap);
      fennec.journal();
      size = snap.length;
      image = imageEnd(snap);
    } else {
      // What its own schema made, and nothing since, is nothing to lose.
      if (replaceable(fennec)) emptied(fennec);
      if (fennec.schemas().length) throw new FennecError(`${name} holds a database: open it into one that holds nothing`);
      const bytes = readAt(main, size);
      const took = await fennec.loadAsync(bytes).finally(live);
      // A last record a crash cut short: appended after, the next write
      // would be read back as the rest of it.
      if (took < size) {
        main.truncate(took);
        main.flush();
        size = took;
      }
      image = imageEnd(bytes);
      fennec.journal();
    }
    const file = new FennecFile(fennec, name, main, aside, size, Math.max(image, 0), where);
    kept.set(fennec, file);
    // Refused, or the database closed meanwhile, the file is let go of.
    try {
      await checked(fennec, opts.schema ? opts : declared.get(fennec), 'apply').finally(live);
    } catch (e) {
      quietly(() => file.close());
      throw e;
    }
    return file;
  } catch (e) {
    main.close();
    aside?.close();
    throw e;
  }
}

// -------------------------------------------------------------------- sync
//
// Local replica + server: reads come from the local side (no network),
// writes go to the server, the feedback arrives over the subscription.
// TanStack DB's model, with two differences:
//
// 1. **No incremental dataflow.** There a collection is a `Map`, and
//    re-running a filter over 50k rows on every keystroke is unacceptable,
//    which is why differential dataflow is needed. Here the local side is
//    an indexed database -- running the query from scratch is already
//    sub-millisecond. And incremental maintenance would not even be
//    *correct* for `near`: a single insert can reorder the whole top-k.
//
// 2. **Shapes are mandatory.** The whole database lives in memory and the
//    WASM32 address space is 4 GB; a client cannot pull an entire
//    collection. A subscription is a *subset*, filtered server side.
//
// One collection per shape: a seed has to be able to say "this is the whole
// collection", otherwise the cleanup step becomes ambiguous.

/// Identity base for optimistic rows. Server ids run consecutively from 1;
/// 2^52 is both far away from them and below `Number.MAX_SAFE_INTEGER`, so
/// it survives JSON intact. Ids in this range land in a sparse map in the
/// store -- the right trade for a handful of pending rows.
const TEMP_BASE = 2 ** 52;
/**
 * Past the last of them: 2^32 are more than a page makes. Ids a server's rows
 * were given by a clock lie on from here -- `Date.now() * 4096 + n` -- and read
 * as a page's own up to 2^53, they reached no second tab.
 */
const TEMP_END = TEMP_BASE + 2 ** 32;

/**
 * Whether a filter, its text and parameters, asks for rows by a temporary
 * id: it names `id`, and a number from `TEMP_BASE` on. Read from the text,
 * as a `raw` fragment says either too; more than it means costs a line.
 */
const byTemporary = (text, params) => /\bid\b/i.test(text) && (params.flat().some((v) => v >= TEMP_BASE) || /\d{16}/.test(text));

// A read's `require n` as the builder writes it: after its clauses, before
// a `lookup`'s.
const GUARDED_READ = /^get .* require \d+( |$)/;
const GUARDED = "a `get ... require` counts the replica's rows and is not sent: a write guarded by a read goes to the server itself";
// The native core refuses the same in the same words.
const UPSERT_KEY = "an upsert into a synced collection names each document's key or id: the replica finds the row by it, and the server's copy is matched by it";
// A job queue's claim: the replica would pick its own rows and answer
// them, and the server its own -- two workers each told they hold a job.
const PICKED = "a synced write that picks its rows with `order` or `limit`, or answers them with `returning`, would pick and answer the replica's: it goes to the server itself";
// A named statement's call, definition or drop: a replica holds its shapes'
// rows, not its server's statements, so a call would run against its part
// of the rows and a definition be one the server never had. The module,
// built without them, refuses each as it reads the text, before any of it
// runs; a replica's database tells it in the native core's words
// (`Fennec#run`), the scenario file holding both runners to them.
const NAMED = "a synced database runs no named statement: `call`, `create statement` and `drop statement` go to the server through its HTTP client, and what a call writes comes back through the shapes' streams";
/** The module's words for them (fennec-ql's `UNBUILT`). */
const UNBUILT = "named statements are a server's; this module is built without them";
/** The databases a `FennecSync` keeps as its replica, while it does. */
const replicas = new WeakSet();

/** Operator spellings in a REST filter. */
const REST_OPS = {
  '=': 'eq', eq: 'eq',
  '!=': 'neq', ne: 'neq', neq: 'neq',
  '<': 'lt', lt: 'lt',
  '<=': 'lte', lte: 'lte', le: 'lte',
  '>': 'gt', gt: 'gt',
  '>=': 'gte', gte: 'gte', ge: 'gte',
  '~': 'contains', like: 'like', contains: 'contains',
  has: 'has',
  in: 'in',
};

/**
 * Turns a shape condition into REST query-string pairs.
 *
 * Why not the builder's condition tree: the builder emits `$1` parameters,
 * and a query string has no parameters. A free-form `?where=` would fall
 * back to string concatenation -- exactly what the builder avoids.
 * The `?field=op.value` form leaves escaping to the transport
 * (`URLSearchParams`) and type resolution to the server: no injection surface.
 *
 * The price: a shape has no `or` groups and no function calls. A shape is a
 * subset definition; once it gets complicated, a separate collection (or a
 * view) on the server is the right answer.
 */
function shapeParams(where) {
  const out = [];
  if (where == null) return out;
  if (!isSpec(where)) throw new FennecError('a shape condition must be an object');
  for (const [field, spec] of namedIn(where, "a shape's condition")) {
    ident(field);
    if (spec === null) {
      out.push([field, 'is.null']);
      continue;
    }
    if (!isSpec(spec)) {
      out.push([field, `eq.${restValue(spec, field)}`]);
      continue;
    }
    const n = out.length;
    for (const [k, v] of Object.entries(spec)) {
      if (k === 'not') {
        out.push([field, v === null ? 'not.is.null' : `not.${restOp(k2(v), field)}`]);
        continue;
      }
      out.push([field, restOp([k, v], field)]);
    }
    // As the builder refuses them: no condition was every row of the
    // collection, and so was one named by a symbol.
    const by = symbolOf(spec);
    if (by) throw new FennecError(`unknown operator \`${String(by)}\` in shape (field: ${field})`);
    if (out.length === n) throw new FennecError(`empty condition object (field: ${field})`);
  }
  return out;

  // `{not: {gte: 3}}` -> `['gte', 3]`
  function k2(v) {
    if (!isSpec(v)) return ['eq', v];
    const e = Object.entries(v);
    if (e.length !== 1) throw new FennecError('`not` takes a single condition');
    return e[0];
  }
  function restOp([k, v], field) {
    const op = REST_OPS[k];
    if (!op) throw new FennecError(`unknown operator \`${k}\` in shape (field: ${field})`);
    if (op === 'in') {
      // A server's stream can follow an inner `get`; a replica's shape
      // is a list in shape.rs, so a query is refused here.
      if (v instanceof Query) {
        throw new FennecError(`a shape's \`in\` takes a list, not a query (field: ${field})`);
      }
      if (!Array.isArray(v) || v.length === 0) {
        throw new FennecError(`\`in\` expects a non-empty array (field: ${field})`);
      }
      return `in.(${listed(v.map((x) => restValue(x, field)))})`;
    }
    // FennecQL's pattern, which has no escape: shape.rs says why.
    const text = restValue(v, field);
    return `${op}.${op === 'like' ? text.replace(/[\\*]/g, '\\$&') : text}`;
  }
}

function restValue(v, field) {
  if (v === null || v === undefined) {
    throw new FennecError(`a shape value cannot be empty (field: ${field})`);
  }
  if (typeof v !== 'object') {
    const x = sent(v, field);
    // Every digit of its int: by its shortest, a shape of 2 ** 60 followed another's rows.
    return typeof x === 'number' ? jsonOf(x) : String(x);
  }
  if (v instanceof Date) return v.toISOString();
  throw new FennecError(`a shape value must be a scalar (field: ${field})`);
}

/** The texts of a shape's `in`, each quoted where a server would read another: fennec-abi's sync/shape.rs says which. */
function listed(texts) {
  const last = texts.length - 1;
  const quoted = (v, i) => /,|^["\p{space}]|\p{space}$/u.test(v) || (!i && v[0] === '(')
    || (i === last && v.endsWith(')')) || (!last && !v);
  // Each without the pairs of brackets in it, a quoted one a quote.
  const left = texts.map((v, i) => {
    if (quoted(v, i)) return '"';
    for (let was; was !== v; v = v.replace(/\([^()]*\)/g, '')) was = v;
    return v;
  });
  const two = /\([^()]*\)|\)[\p{space},]*\(/u.test(left.join());
  return texts.map((v, i) => (left[i] === '"' || (two && /[()]/.test(left[i]))
    ? `"${v.replace(/["\\]/g, '\\$&')}"` : v)).join();
}

/**
 * The pieces of one collection's schema a listing has tried, and those left
 * out that are named, at most (the native core's `TRIES` and `TOLD`).
 */
const TRIES = 1000;
const TOLD = 20;

/** Whether a write here is asked for the server's field `f`: a `required` one, but not one listed with a `default`, which the server fills. */
const required = (f) => f.required === true && (f.default ?? null) === null;

/**
 * `create collection` text from a schema: field name, type, collation,
 * `nocase` and index as is, and the `@text` beside it (`also`). The collation too: without it the replica's
 * field compared its text by the bytes, and paged and ordered differently
 * from the server -- and without `nocase` its `=` missed what the server's
 * found.
 * `@unique` is a plain hash here, as on a replica: a batch lands rows'
 * last states one at a time, and a value moved between two collided -- and
 * a unique index over several fields an ordered one.
 *
 * Of a later server's, each piece is kept where `takes` says its line reads
 * with it, the rest told in `left`: what stands in for it is the native
 * core's (`sync/shape.rs`,
 * docs/design/native-and-sync.md#beside-a-later-server), and so are the
 * pieces asked at most, those of fields declared alike once.
 */
function schemaDDL(schema, takes, left = []) {
  const asked = new Map();
  const reads = (lines) => {
    if (!takes) return true;
    if (!asked.has(lines) && asked.size < TRIES) asked.set(lines, takes(lines));
    return asked.get(lines) ?? false;
  };
  // An older server's `@text` may list what no text may write now, written as it acts: a `b`
  // past 1 is 1, and a `prefix` under its `prefix_min` indexes none.
  const settled = (ix) =>
    ix
      .replace(/^unique/, 'hash')
      .replace(/\bb=(?:[2-9]|1[\d.])[\d.]*/, 'b=1')
      .replace(/, prefix=(\d+)(?:, prefix_min=(\d+))?/, (all, most, least = 3) => (+most < +least ? '' : all));
  // What a server lists: a text, or a form a later one gives it; none where it says there is none.
  const indexText = (ix) => (typeof ix === 'string' ? ix : JSON.stringify(ix));
  const word = (w) => ([null, undefined, false, '', 'none'].includes(w) ? null : indexText(w));
  const list = (l) => (Array.isArray(l) ? l : []);
  // Two expiries in one collection: each an ordered index, as one that does not read whole.
  const two = list(schema.fields).filter((f) => /^ttl/.test(f?.index)).length > 1 && !reads('a timestamp @ttl(1h), b timestamp @ttl(1h)');
  const lines = list(schema.fields).map((f) => {
    const n = ident(f?.name);
    const [type, collate] = [word(f.type) ?? 'null', word(f.collate)];
    let line = type;
    const alone = (more) => reads(`a ${line}${more}`);
    const add = (more) => {
      const read = !(two && more.startsWith('@ttl')) && alone(` ${more}`);
      if (read) line += ` ${more}`;
      return read;
    };
    if (!alone('')) {
      left.push(`the type \`${type}\` of \`${n}\`, held as json`);
      line = 'json';
    }
    if (collate && !add(`collate ${collate}`)) {
      left.push(`the collation \`${collate}\` of \`${n}\``);
      add('collate und');
    }
    if (f.nocase === true && !add('nocase')) left.push(`the \`nocase\` of \`${n}\``);
    if (required(f)) add('required');
    for (const ix of [f.index, f.also].map(word).filter(Boolean)) {
      if (add(`@${settled(ix)}`)) continue;
      const [, kind, given] = /^([^(]*)\((.*)\)$/.exec(settled(ix)) ?? [, settled(ix), ''];
      const words = given.split(', ').filter(Boolean);
      const kept = [];
      const lost = [];
      for (const w of words) (alone(` @${kind}(${[...kept, w].join(', ')})`) ? kept : lost).push(w);
      const by = words.find((w) => !w.includes('='));
      const made = kind === 'ttl' ? 'sorted' : kept.length ? `${kind}(${kept.join(', ')})` : kind;
      if ((kind === 'hnsw' && lost.includes(by)) || !add(`@${made}`) || kind === 'ttl') left.push(`the index \`${ix}\` of \`${n}\``);
      else left.push(...lost.map((w) => `the setting \`${w}\` of \`${n}\`'s index`));
    }
    return `${n} ${line}`;
  });
  // An index over several fields is asked with the indexes before it, and the fields they name.
  const named = new Map(lines.map((l) => [l.split(' ')[0], l]));
  const over = [];
  for (const ix of list(schema.indexes).map(indexText)) {
    const line = `@${ix.replace(/^unique\(/, 'sorted(')}`;
    const beside = () => [...new Set(`${over}${line}`.match(/[\p{L}\p{N}_]+/gu))].flatMap((n) => named.get(n) ?? []);
    if (!takes || (asked.size < TRIES && reads([...beside(), ...over, line].join(', ')))) over.push(line);
    else left.push(`the index \`${ix}\``);
  }
  return `create collection if not exists ${ident(schema.name, 'collection')} (${[...lines, ...over].join(', ')})`;
}

/** What of its server's schema (`left`) the collection `c` was made without, in the native core's words; null for nothing. */
const lacking = (c, left) =>
  left.length
    ? `\`${c}\` is kept without what this client does not read of its server's schema: ` +
      `${left.slice(0, TOLD).join(', ')}${left.length > TOLD ? `, and ${left.length - TOLD} more` : ''}` +
      '; a release of the app with a later client reads it'
    : null;

function newKey() {
  if (globalThis.crypto?.randomUUID) return globalThis.crypto.randomUUID();
  return `k${Date.now().toString(36)}${Math.random().toString(36).slice(2, 10)}`;
}

/**
 * Fallback that runs the tick after at most this long when no frame
 * arrives. In a visible tab the frame lands in ~16 ms and cancels it; in a
 * hidden tab this bound is the ceiling on the delay.
 */
const TICK_FALLBACK_MS = 50;

/**
 * The sync's own collections, beside the replica's and as the native core
 * (`fennec_abi::sync`) keeps them: each shape's cursor, the writes the server
 * has not answered with what puts each back, and the rows an insert made
 * under a temporary id. In the replica, they go wherever it goes --
 * `persist`, an `openFile` -- so a page opened again sends what it had not.
 */
const SYNC_STATE = [
  'create collection if not exists _sync_shapes (collection text, shape text, cursor int, seeded bool)',
  'create collection if not exists _sync_queue (path text, body text, key text, undo text, label text)',
  'create collection if not exists _sync_temps (collection text, key text, op int, until int)',
  'create collection if not exists _sync_history (collection text, history text)',
  'create collection if not exists _sync_account (account text)',
  'create collection if not exists _sync_schema (collection text, made text, sure bool)',
];
const PUT_SHAPE = 'put _sync_shapes {id: $1, collection: $2, shape: $3, cursor: $4, seeded: $5}';
const PUT_OP = 'put _sync_queue {id: $1, path: $2, body: $3, key: $4, undo: $5, label: $6}';
const PUT_TEMP = 'put _sync_temps {id: $1, collection: $2, key: $3, op: $4, until: $5}';
/** What a shape's collection was made of, and whether the server's listing was looked at since its last seed (`#unsure`). */
const PUT_SCHEMA = 'put _sync_schema {id: $1, collection: $2, made: $3, sure: $4}';
/** Whose the replica is: the account of the first token it held (`accountOf`). */
const PUT_ACCOUNT = 'put _sync_account {id: 1, account: $1}';
/** The account of every token that is no JWT: the server's own (`fennec_abi::sync::account::SERVER`). */
const SERVER_ACCOUNT = 'server';
/** The refusal of another account's token, in the native core's words (`account::FOREIGN`). */
const FOREIGN =
  "a token of another account than the replica's is refused: a replica is one account's, and sends its " +
  "writes and opens its streams under no other's; close it and open that account's own replica (another " +
  'file or persist key)';

/**
 * The account `token` names, null for none, as `fennec_abi::sync::account::of`
 * reads it: a JWT's `iss` and `sub`, unverified, as a digest -- a token
 * refreshed is its account's -- and any other token the server's own, one
 * account whatever its text (js-client.md#one-account).
 */
function accountOf(token) {
  if (!token) return null;
  const parts = String(token).split('.');
  let claims = null;
  if (parts.length === 3 && /^[A-Za-z0-9_-]*=*$/.test(parts[1]) && parts[1].replace(/=+$/, '').length % 4 !== 1) {
    try {
      const b64 = parts[1].replace(/=+$/, '').replace(/-/g, '+').replace(/_/g, '/');
      const bytes = Uint8Array.from(atob(b64 + '='.repeat((4 - (b64.length % 4)) % 4)), (c) => c.charCodeAt(0));
      claims = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
    } catch {
      claims = null;
    }
  }
  if (!claims || typeof claims !== 'object' || Array.isArray(claims)) return SERVER_ACCOUNT;
  return `jwt:${digestOf(JSON.stringify([claims.iss ?? null, claims.sub ?? null]))}`;
}

/** The account a replica keeps (`_sync_account`), null for none: one no token was handed to, or an older client's. */
function keptAccount(db) {
  try {
    return db.run('get _sync_account where id = 1').rows?.[0]?.account ?? null;
  } catch {
    return null;
  }
}

/** FNV-1a over 64 bits of `text`'s UTF-8, as 16 hex digits: it tells two names apart, and is no secret. */
function digestOf(text) {
  let h = 0xcbf29ce484222325n;
  for (const b of new TextEncoder().encode(text)) h = ((h ^ BigInt(b)) * 0x100000001b3n) & 0xffffffffffffffffn;
  return h.toString(16).padStart(16, '0');
}
/**
 * The history a shape's cursor is of, as its last seed named it after the
 * last part's rows (`"history":"<term>-<id>"`, none for the root's): a
 * stream resumed names it (`Fennec-History`), and the server seeds it
 * again where it no longer holds the cursor on it -- a server back from a
 * power loss at an older change, its next writes numbered with changes the
 * stream already had. Written by a seed alone, never by a change.
 */
const PUT_HISTORY = 'put _sync_history {id: $1, collection: $2, history: $3}';
/** The history the last part of a seed names: a header's text, so none with a quote, an escape or a control in it. */
const seedHistory = ({ history: h }) => (typeof h === 'string' && /^[^"\\\p{C}]+$/u.test(h) ? h : null);
/**
 * The server's rows a statement writes into the replica (`#putRows`), as
 * `put <c> $1`'s one parameter or as the builder's text. A chunk bounds
 * what a statement holds at once, in the page's heap and in the module's
 * memory, which never shrinks: a 300 000-row seed of 1 000 rows a
 * statement was as fast as of 500 but left the module at 38 MB against
 * 29, and 2 000 to 10 000 were up to 2.3% slower, the page's peak 27 to
 * 61 MB higher (docs/design/js-client.md#the-servers-rows).
 */
const PUT_ROWS = 500;
/**
 * A part of a seed sent in parts, its head read without its rows: the
 * server writes `{"seq":S,"part":N,"rows":[...],"more":true}`, `part` past
 * the first and `more` before the last, so a part held aside until the
 * last is parsed once, as the seed lands. Any other is parsed whole, `msg`:
 * the last, which lands as it was parsed here, and one with a member more
 * after `more`, a later server's -- taken for the last by its end, a third of
 * the rows was the seed.
 */
function seedHead(data) {
  const m = data.endsWith('],"more":true}') && /^\{"seq":(\d+)(?:,"part":(\d+))?,"rows":\[/.exec(data);
  if (m) return { seq: Number(m[1]), part: Number(m[2] ?? 0), more: true };
  const msg = data ? JSON.parse(data) : {};
  return { seq: msg.seq ?? 0, part: msg.part ?? 0, more: msg.more === true, msg };
}
/** The rows of a part the leader hands a new tab of what it holds. */
const HELLO_ROWS = 2_000;
/**
 * A shape's cursor while a seed of several parts lands (`#landParts`): no
 * change of the server's, so a replica opened again holding it knows the
 * landing never ended.
 */
const LANDING = -1;
/**
 * A vector's or bytes' type: the builder's text hands its value to the
 * module as `f32`s (`vectorsApart`), where in a parameter it is digits the
 * module reads a number at a time -- a seed of 32-dim vectors' rows took
 * 1.7x as long so, 128-dim 2.4x, 512 bytes a row 1.6x.
 */
const APART = /^(vector<|bytes$)/;
/** Whether a field of `schema` is `APART`'s. */
const apartIn = (schema) => !!schema?.fields.some((f) => APART.test(f.type));
/** The fields of `schema` that hold ints: an `int`, a list of them, a json's. */
const intsIn = (schema) => (schema?.fields ?? []).filter((f) => /int|json/.test(f.type)).map((f) => f.name);
/**
 * Whether one of `rows` holds a number from 2^53 on, its id or a field of
 * `ints`: of an int there `JSON.parse` keeps the nearest a double is. Every
 * seed and change is asked, so those alone, and the id by its name: read as
 * the others are, it cost eight times the look.
 */
function longIn(ints, rows = []) {
  for (let i = 0; i < rows.length; i++) {
    const r = rows[i];
    if (r.id >= 2 ** 53) return true;
    for (let k = 0; k < ints.length; k++) {
      const x = r[ints[k]];
      if (typeof x === 'number' ? Math.abs(x) >= 2 ** 53 : typeof x === 'object' && x !== null && holdsWide(x)) return true;
    }
  }
  return false;
}
/** An int of 16 digits or more, as the JSON of a server's or the module's writes a value; the second passes over a text, which may hold its like. */
const LONG = /([:,[])(-?\d{16,})(?=[,\]}])/g;
const LONG_BUT_IN_TEXT = /"[^"\\]*(?:\\.[^"\\]*)*"|([:,[])(-?\d{16,})(?=[,\]}])/g;
/** What stands ahead of such an int's digits in `exactly`'s rows: half a surrogate pair, which no text of a server's or the module's holds. */
const DIGITS = '\\ud800';
/** `DIGITS`' texts in the JSON of such rows, `$1` the digits. */
const AS_DIGITS = /"\\ud800(-?\d+)"/g;
/**
 * The rows `text` holds -- a seed's part, a change, a list of them -- with
 * each int a number may round as a text of its digits, `DIGITS` ahead: a
 * run writes them as those digits (`EXACT`). An id is the number a replica
 * finds its row by. Marked by a pattern and parsed, at a fifth of a reviver's
 * time, which some browsers give no digits: where a text of a row's holds
 * its like the mark's quote ends that text, the parse fails, and the texts
 * are passed over one by one.
 */
function exactly(text) {
  let v;
  try {
    v = JSON.parse(text.replace(LONG, `$1"${DIGITS}$2"`));
  } catch {
    v = JSON.parse(text.replace(LONG_BUT_IN_TEXT, (m, before, digits) => (digits ? `${before}"${DIGITS}${digits}"` : m)));
  }
  const rows = v.rows ?? v.puts ?? v;
  for (const r of rows) if (typeof r.id === 'string') r.id = Number(r.id.slice(1));
  return rows;
}
/** Whether a field of `schema` compares by a collation: the server's schema and `describe()` name it, `schemas()` does not. */
const collatedIn = (schema) => !!schema?.fields.some((f) => f.collate);
/** An answer with no `Fennec-Seq`: no stream is known to be past it. */
const NO_SEQ = Number.MAX_SAFE_INTEGER;
/** The longest a server's `retry_after` is waited: `setTimeout` fires at once past 2^31 ms. */
const RETRY_AFTER_MAX_MS = 3_600_000;
/**
 * A replica's request waits 30 s for its answer's head and each piece, a
 * stream 90 s for its head and each piece (a keep-alive comes every 20 s),
 * as Kotlin's and Dart's transports: past it the request is aborted, a
 * write sent again under its key, a stream opened from its cursor -- a
 * silent proxy held them till a reload. A body past a `BODY_PIECE` of
 * UTF-8 is given 30 s more each, as Dart sends each piece: `fetch` shows
 * no upload's progress. `BOUNDS` sets them for the tests.
 */
const SYNC_BOUNDS = { request: 30000, stream: 90000 };
const BODY_PIECE = 65536;
const BOUNDS = Symbol.for('fennecdb.sync.bounds');
/**
 * The code fennec-server tells a token past its `exp` by, on a request's
 * 401 and on the `error` event ending a stream at the `exp`: an app
 * refreshes the token silently at it. A 401 naming no code may be cured by
 * a fresh token too -- a key rotation, a token not valid yet, an older
 * server's expiry, none sent -- so it never means "sign out" by itself.
 * The native core's `TOKEN_EXPIRED`.
 */
const TOKEN_EXPIRED = 'token_expired';
/** `pushed()`'s refusal once the replica closed with writes unanswered. */
const UNPUSHED = 'closed before its writes were answered';
/** An insert `if absent` answered by a leader that does not say what the server wrote (`#unwritten`). */
const UNSAID = 'the server answered, and the tab that leads, of an earlier version, did not say whether it wrote: load that tab again';
/** One the server answered with a note in its first answer's place, which it keeps to 64 KB. */
const UNKEPT = 'the server kept no answer that says what the write made: the rows it holds come with the stream';

/**
 * What an answer says beyond its words -- the tenant's quota and its wait,
 * to the millisecond (`retry_after_ms`) or in the seconds `Retry-After`
 * gives -- read from the body fennec-server writes
 * beside its headers, as the native core reads it: a page on another
 * origin reads a header only where the server lists it for CORS.
 */
function said(body) {
  let b = null;
  try {
    b = JSON.parse(body);
  } catch {
    /* not JSON: nothing said */
  }
  const { quota, retry_after: s, retry_after_ms: ms, reason, code } = b ?? {};
  // The wait itself where the server says it, whole seconds otherwise.
  const wait = typeof ms === 'number' && ms > 0 ? ms : typeof s === 'number' && s > 0 ? s * 1000 : 0;
  return {
    quota: typeof quota === 'string' && quota ? quota : null,
    retryMs: Math.min(Math.floor(wait), RETRY_AFTER_MAX_MS),
    // What a `require n else '<reason>'` the server found unmet said.
    reason: typeof reason === 'string' && reason ? reason : null,
    // The code the server tells the refusal by, read from the body alone,
    // never its words, and passed on as it came: `TOKEN_EXPIRED`, or a
    // later server's.
    code: typeof code === 'string' && code ? code : null,
  };
}

/**
 * `res` as `sseEvents` reads it, `c`'s clock running `ms` only while a
 * piece is waited for: the server's silence is bounded, never the time a
 * seed's part takes to land. Held at a piece by a tick past any end, which
 * sets no timer: 0.16 us a piece, where `end(true)` cleared one and set
 * another at each, 0.47.
 */
function paced(res, c, ms) {
  const r = res.body.getReader();
  const read = () => {
    c.tick(ms);
    return r.read().finally(() => c.tick(Infinity));
  };
  return { body: { getReader: () => ({ read, cancel: (why) => r.cancel(why) }) } };
}

/** A key's text, as the native core writes it: a text as it is, else its JSON. */
const keyText = (k) => (typeof k === 'string' ? k : JSON.stringify(k));

/** An id as a replica's rows show it: a BigInt's number. */
const shownId = (id) => (typeof id === 'bigint' ? Number(id) : id);

/** An id a row shows as a statement names it: past 2^53 every digit of its number, and of one past an int64 the end its row is kept under. */
const writtenId = (id) => (id < 2 ** 53 ? id : id < 2 ** 63 ? BigInt(id) : 2n ** 63n - 1n);

/**
 * `d`, a BigInt its shape's `key` the number a replica reads its row back by,
 * or as the app writes one (`unsent`), and its id past 2^53 the BigInt still,
 * which a write is taken by (`exactId`).
 */
function numbered(d, key) {
  for (const f of [key, 'id']) {
    const v = d?.[f];
    if (typeof v !== 'bigint') continue;
    const x = sent(v, f);
    if (typeof x === 'bigint' && BigInt(Number(x)) !== x) {
      throw new FennecError(`${f} is ${v}, which no JavaScript number holds, and a replica finds its rows by numbers`);
    }
    d = { ...d, [f]: f === 'id' ? x : shownId(x) };
  }
  return d;
}

/**
 * Query builder that goes through the optimistic write path.
 *
 * Because `Query` clones through `this.constructor`, every step of the
 * chain stays this class: `db.from('x').where(...).delete()` still goes
 * local first, server second.
 */
class SyncQuery extends Query {
  insert(docs, opts) {
    return this.context.write('insert', this, docs, opts);
  }
  // FennecQL's `insert`, applied as an insert is: a held id the replica
  // holds is refused here, before anything is sent, and one only the
  // server holds is its 409, the rows put back.
  insertNew(docs, opts) {
    return this.context.write('insertNew', this, docs, opts);
  }
  update(patch, opts) {
    return this.context.write('update', this, patch, opts);
  }
  upsert(docs, patch, opts) {
    return this.context.write('upsert', this, [docs, patch], opts);
  }
  delete(opts) {
    return this.context.write('delete', this, null, opts);
  }
}

/**
 * Local replica + server connection.
 *
 * ```js
 * const db = await sync({
 *   url: 'http://127.0.0.1:8080',
 *   shapes: [{ collection: 'tasks', where: { status: 'open' }, key: 'key' }],
 * });
 * await db.ready();
 *
 * const rows = await db.from('tasks').where('priority', '>=', 3).rows(); // local
 * const stop = db.live(db.from('tasks'), (rows) => render(rows));        // live
 * await db.from('tasks').insert({ title: 'new', status: 'open' });       // optimistic
 * ```
 *
 * It does what the native core does (`crates/fennec-abi/src/sync`), and the
 * two are held to one script, `integrations/sync-scenarios.json`: writes go
 * one at a time and in order, each under an `Idempotency-Key` it keeps until
 * the server answers; no answer, a 408, a 429 or a 5xx is tried again with
 * backoff -- or after the `retry_after` a quota's 429 or a move's 503 names,
 * where longer -- a 401 asks the `tokenProvider` for a token, handed a
 * `TokenRefusal` (`errorCode`, `expired`, `hadToken`, `attempt`), after a
 * wait of 1 s doubling to 60 s where the one handed over was refused too,
 * and a 507 naming a tenant's quota and any other 4xx are a refusal, put
 * back. Moving this layer onto that core instead was measured at +21 KB
 * brotli.
 */
export class FennecSync {
  #local;
  #remote;
  #url;
  #token;
  /**
   * Bumped at each other token handed over: what a request carried is this
   * number (`#carried`), so a 401 to one sent before is told from a refusal
   * of the token held now.
   */
  #tokenGen = 0;
  /** How many times in a row a token was asked for since the server last took the one held. */
  #tokenAsks = 0;
  /** The token last refused for its expiry (`#carried`): refused for its expiry again, it was handed back as it was. */
  #expiredGen = null;
  /**
   * The token the server last took (`#answered`), and the first one handed
   * over since, which it has not: an expiry of either starts the count over
   * (`#wantToken`).
   */
  #taken = null;
  #untaken = null;
  /**
   * The `TokenRefusal` the sync waits on a token for, while it does, and
   * where its ask stands: `delayed` (the wait before it runs), `asked` (the
   * provider asked, no answer yet) or `failed` (it threw, or handed over
   * none, `#tokenWhy` saying why), as the native core's `Stage` -- the
   * status's `token`.
   */
  #want = null;
  #stage = null;
  #tokenWhy = '';
  /** The provider is at work: one call is out at a time. */
  #providing = false;
  #fetch;
  /** `SYNC_BOUNDS`, or the tests' (`BOUNDS`). */
  #bounds;
  #shapes = new Map();
  #lives;
  #scheduled = null;
  #flushers = [];
  #pendingTick = null;
  #closed = false;
  #abort = new AbortController();
  #ready;
  #resolveReady;
  #unready;
  #persistKey;
  #cryptoKey;
  #persisting = null;
  #persistAgain = false;
  /** The last persist's failure; a follower's `stored()` callers, and its last ask. */
  #unstored = null;
  #storing = [];
  #asked = null;
  #chan = null;
  #leader = true;
  #leaderMode;
  #locks;
  #release = null;
  #onError;
  #onRefused;
  #tokenProvider;
  /** A `batch` being gathered: what each write applied. */
  #batch = null;
  /** Writes the server has not answered, in order: `{n, path, body, key, undo, counts, rows?, touched?, label, done?, count}`. */
  #queue = [];
  /**
   * The rows writes the server took changed here, by collection and id, until
   * their stream names them or passes the write without (`#dropPassed`):
   * `{id, undo, until, at, next}`, the undo of the first write over the row,
   * so that what it read of it is what the stream last sent, the change of
   * the last, and its turn (`lineUp`). The native core's `untold`. Read by
   * `#untold`, which adds those of the `#last` such write.
   */
  #owed = new Map();
  /**
   * That write, `{undo, until, rows}`: the next change is mostly its own, naming
   * its rows as it had them (`#heard`), and none is held then. Each held at
   * once, a batch of 20 cost a page a fifteenth more.
   */
  #last = null;
  /** Rows of inserts under temporary ids: `{collection, key, temp, op, until}`. */
  #temps = [];
  #nextTemp = TEMP_BASE;
  #nextN = 1;
  #sending = false;
  #sendAttempt = 0;
  #sendWaiting = false;
  #schemaBusy = false;
  #schemaAttempt = 0;
  #schemaWaiting = false;
  /** The next hello of a tab that waits for its leader's rows (`#hello`). */
  #asks = null;
  /** Writes left from before go before the streams open, so what they bring holds them. */
  #flushing = false;
  #offline = false;
  /** Waiting for a token after a 401. */
  #paused = false;
  #fault = null;
  /**
   * Why `GET /collections` was not answered with one, until it is. Apart from
   * `#fault`, as each shape's `unmade` and `lacks` are: a write's answer and
   * another shape's stream take a connection's back, and with it went why a
   * shape stood still, no error between two tries.
   */
  #listing = null;
  #waits = new Set();
  #pushed = [];
  #listeners = null;
  /** Why this tab stores nothing under `persist` (`status()`'s `unkept`), and whether to read the store again. */
  #unkept = null;
  #unkeptAgain = false;
  #taking = null;
  /** The key's lock held, or no lock manager to hold one with; its release, and its request. */
  #holding = false;
  #releaseStore = null;
  #storeAsk = null;
  /** The key's lock let go of, past the close's bound: no persist is started after the one out (`#letGo`). */
  #fenced = false;
  /** This replica's claim on the store (`claim`), which each of its writes finds there or stores nothing. */
  #owner = null;
  /** This tab holds the election: its followers are told why it stores nothing (`#unkeptBy`), and say it. */
  #elected = false;
  #theirs = null;
  /** Whose the replica is (`accountOf`, `_sync_account`): null until a token is handed over. */
  #account = null;
  /** The election this tab is in, counted: a lock granted to one it left asks nothing (`#move`). */
  #electGen = 0;
  /** Ends this tab's wait for the key's lock: at its close, and where it leaves the election it waited in. */
  #storeWait = null;

  constructor(local, opts) {
    this.#local = local;
    this.#url = String(opts.url).replace(/\/+$/, '');
    this.#token = tokenOf(opts.token);
    // The token started with is the first one handed over.
    this.#untaken = this.#token ? 0 : null;
    this.#fetch = opts.fetch ?? globalThis.fetch;
    if (typeof this.#fetch !== 'function') {
      throw new FennecError('fetch not found: pass one via opts.fetch');
    }
    this.#fetch = this.#fetch.bind(globalThis);
    this.#bounds = { ...SYNC_BOUNDS, ...opts[BOUNDS] };
    this.#remote = new FennecHttp(this.#url, { token: this.#token, fetch: this.#fetch });
    this.#persistKey = named(opts.persist, "sync({ persist: 'todos', cryptoKey })") ?? null;
    this.#cryptoKey = sealed(opts.cryptoKey);
    this.#onError = opts.onError ?? null;
    this.#onRefused = opts.onRefused ?? null;
    this.#tokenProvider = opts.tokenProvider ?? null;
    this.#leaderMode = opts.leader ?? 'auto';
    // The lock manager can be supplied from outside: the default is the Web
    // Locks API, but making it injectable keeps this testable and leaves
    // room for another coordination mechanism.
    this.#locks = opts.locks ?? globalThis.navigator?.locks ?? null;
    this.#lives = new Lives(local);

    for (const raw of opts.shapes ?? []) {
      const shape = normalizeShape(raw, this.#url);
      if (this.#shapes.has(shape.collection)) {
        throw new FennecError(
          `two shapes for \`${shape.collection}\`: one collection per shape ` +
            '(a seed has to say "this is the whole collection")',
        );
      }
      this.#shapes.set(shape.collection, shape);
    }
    if (this.#shapes.size === 0) throw new FennecError('at least one shape is required');

    this.#ready = new Promise((res, rej) => {
      this.#resolveReady = res;
      this.#unready = rej;
    });
    // Refused at a close before the seed (`close()`), awaited by none.
    this.#ready.catch(() => {});
  }

  /**
   * The local database. For raw FennecQL: `db.local.run(...)`; a named
   * statement there is refused as the server's (`NAMED`).
   */
  get local() {
    return this.#local;
  }

  /** The remote endpoint (`FennecHttp`). For queries outside the shapes. */
  get remote() {
    return this.#remote;
  }

  /** Resolves once the first seed of every shape has landed; rejects once closed before it. */
  ready() {
    return this.#ready;
  }

  /** Resolves once the server has answered every write made so far; rejects once closed before it. */
  pushed() {
    if (!this.#queue.length) return Promise.resolve();
    // Closed, no answer comes: one asked for after the close waited for good.
    if (this.#closed) return Promise.reject(new FennecError(UNPUSHED));
    return new Promise((...w) => this.#pushed.push(w));
  }

  /** Resolves once every write made so far is in IndexedDB, what a reload keeps (js-client.md#what-a-reload-keeps). */
  async stored() {
    if (!this.#stores()) return;
    if (this.#unkept) throw this.#unkept;
    if (!this.#leader) {
      // The leader stores them: asked after them, on the channel they went by.
      this.#chan.postMessage({ t: 'stored', id: (this.#asked = newKey()), k: this.#persistKey });
      return new Promise((...w) => this.#storing.push(w));
    }
    // One out goes on once more, one that failed is tried again; closed, as the last ended.
    this.#persistSoon();
    const e = await (this.#persisting ?? this.#unstored);
    if (e) throw e;
  }

  /** A follower's `stored()` answered: stored, or not with `m`. */
  #kept(m) {
    for (const [res, rej] of this.#storing.splice(0)) m ? rej(new FennecError(m)) : res();
  }

  /** Shape state: `{collection, cursor, seeded, connected, pending, error, quota, errorCode, token, leader, unkept}`. */
  status() {
    // While a token is wanted the error is the token's too, both said here
    // from where its ask stands and never kept as a fault, as the native
    // core's status says them: kept as one, a fault set after it -- a
    // stream's end, as streams end offline, where providers fail -- was
    // written over it, and an app handing its tokens over by the status
    // missed the ask while nothing was sent.
    const token = this.#paused && this.#want ? Object.freeze({ stage: this.#stage, refusal: this.#want }) : null;
    const fault = token ? { message: this.#tokenMessage(), quota: null, code: this.#want.errorCode } : this.#fault ?? this.#listing;
    const shapes = [...this.#shapes.values()];
    // What the last listing left standing: the first collection it could not
    // make, or what the others were made without.
    const of = (k) => shapes.map((s) => s[k]).filter(Boolean);
    const listed = of('unmade')[0] || of('lacks').join('. ') || null;
    return shapes.map((s) => ({
      collection: s.collection,
      cursor: s.cursor,
      seeded: s.seeded,
      connected: s.connected,
      pending: this.#queue.length,
      error: fault?.message ?? listed ?? (s.error ? String(s.error.message ?? s.error) : null),
      // The tenant's quota the error names: a stream over the `streams`
      // quota is not connected, as one the network dropped is not.
      quota: fault?.quota ?? null,
      // The code a 401 the sync waits on for a token named: `token_expired`
      // once the token's `exp` passed, null for none.
      errorCode: fault?.code ?? null,
      // The token the sync waits on, null while it waits on none: where its
      // ask stands and the `TokenRefusal` it says or, delayed, will say.
      token,
      leader: this.#leader,
      // Why this tab stores nothing under `persist`, or a follower why the
      // tab elected to lead does not; null where it stores or the leader does.
      unkept: this.#unkept?.message ?? this.#theirs,
    }));
  }

  /**
   * A new token of the replica's account: the requests from here on carry
   * it, and what a 401 stopped goes on. Another account's throws, taken no
   * more than one never given (`#foreign`), as one no request carries does
   * (`tokenOf`).
   */
  setToken(token) {
    token = tokenOf(token);
    const named = accountOf(token);
    if (named && this.#account && named !== this.#account) {
      this.#foreign();
      throw new FennecError(FOREIGN);
    }
    if (named && !this.#account) this.#bind(named);
    // Another token than the one held: a 401 to what was sent with that one
    // is no longer a refusal of the token held. The same one handed over
    // again keeps its number, and is asked about again where refused again.
    const again = token === this.#token;
    if (!again) {
      this.#tokenGen++;
      this.#token = token;
      this.#remote = new FennecHttp(this.#url, { token: this.#token, fetch: this.#fetch });
      if (this.#untaken === null) this.#untaken = this.#carried();
    }
    // The token just refused, handed over again while the wait before the
    // next ask runs -- an app handing back its cached one at the status's
    // errorCode -- is the token the wait is for: it stands, or every wait
    // is skipped.
    if (this.#paused && !(again && this.#stage === 'delayed')) {
      this.#paused = false;
      this.#fault = null;
      // Another token handed over before the wait for a second ask ran
      // out: it is what the ask would have brought.
      this.#want = null;
      this.#stage = null;
      this.#unwait('token');
    }
    this.#kick();
  }

  /**
   * The network is gone (`false`): the streams end and writes wait. Back
   * (`true`): what waited goes at once, the backoff forgotten -- but not a
   * server's `retry_after`, since the network says nothing of a tenant's
   * quota, nor the wait before a token is asked for again -- and the
   * `tokenProvider` is asked again where it threw or handed over none, never
   * while it is still at work. A page has it from `online` and `offline` on
   * its own.
   */
  setOnline(on) {
    if (!on) {
      this.#offline = true;
      for (const s of this.#shapes.values()) this.#cancel(s);
      return;
    }
    this.#offline = false;
    this.#sendAttempt = this.#schemaAttempt = 0;
    for (const w of this.#waits) {
      if (w.server) continue;
      clearTimeout(w.t);
      this.#waits.delete(w);
    }
    const held = (what) => [...this.#waits].some((w) => w.what === what);
    for (const s of this.#shapes.values()) {
      s.attempt = s.tries = 0;
      s.waiting = held(s);
      s.held = false;
    }
    this.#sendWaiting = held('send');
    this.#schemaWaiting = held('schema');
    // A write the server said to hold back lets the streams open, as its 429 did.
    this.#flushing = this.#queue.length > 0 && !this.#sendWaiting;
    // A provider that threw -- its issuer out of reach with the network --
    // handed over nothing, and the sync would wait for good. Not while it is
    // still at work, called a second time for one refusal.
    if (this.#paused && this.#stage === 'failed') this.#ask();
    this.#kick();
  }

  /**
   * Query builder. Reads are **local** (no network); a write goes local
   * first, then to the server.
   */
  from(name) {
    const collection = ident(nameOf(name), 'collection');
    if (!this.#shapes.has(collection)) {
      throw new FennecError(
        `no shape for \`${collection}\`: that collection is not in the local ` +
          'replica. To ask the server, use db.remote.from(...)',
      );
    }
    return new SyncQuery({
      collection,
      context: this,
      exec: (sql, params, held) => {
        servers(held);
        // A read's `require` inside `batch()` would be the replica's count,
        // and the server the batch lands on never sees it: refused as the
        // native core refuses one beside a synced write.
        if (this.#batch && GUARDED_READ.test(sql)) throw new FennecError(GUARDED);
        return this.#local.query(sql, params);
      },
      rel: declared.get(this)?.relations,
    });
  }

  /**
   * Live query: re-run after every local change.
   *
   * **No** incremental maintenance, deliberately: the local query is
   * indexed and already returns in under a millisecond. An incremental
   * diff could not give the right answer for `near` anyway -- a single
   * insert can reorder the whole top-k.
   *
   * `Fennec.live`'s contract, over the replica: `query` a builder `Query`,
   * a FennecQL text or `[text, params]`. Unlike a page's own database, a
   * replica runs its live queries at the next frame (`#touch`).
   *
   * Returns: the function that ends the subscription.
   */
  live(query, cb, opts = {}) {
    return this.#lives.add(query, cb, opts, this.#localExec, opts.onError ?? this.#onError);
  }

  /**
   * Several writes as **one**: applied together, sent as one `/batch` under
   * one key, and landed by the server as one block or refused -- and put
   * back -- whole. Resolves with the number of statements once the server
   * has them.
   */
  async batch(fn, opts) {
    // A key here made nothing once: the batch twice was its writes twice.
    servers(opts);
    only(opts, "a replica's batch", []);
    if (this.#batch) throw new FennecError('nested batches are not supported');
    const b = [];
    this.#batch = b;
    try {
      await fn(this);
    } catch (e) {
      this.#batch = null;
      this.#undo(b.flatMap((a) => a.undo));
      throw e;
    } finally {
      this.#batch = null;
    }
    if (b.length === 0) return 0;
    await this.#enqueue(b);
    return b.filter((a) => a.lines.length).length;
  }

  /** Finishes any pending live-query runs (for tests). */
  async flush() {
    // When a tick is scheduled, wait for its *run* first: once the timer
    // fires `#pendingTick` is set, and that is what finishes the live queries.
    while (this.#scheduled || this.#pendingTick) {
      if (this.#pendingTick) {
        await this.#pendingTick;
        continue;
      }
      await new Promise((r) => this.#flushers.push(r));
    }
  }

  /**
   * Closes the subscriptions and gives up the lead, and the store once the
   * persist it has out settled (`#letGo`). The local database stays open.
   */
  close() {
    this.#closed = true;
    replicas.delete(this.#local);
    this.#abort.abort();
    this.#storeWait?.abort();
    for (const s of this.#shapes.values()) this.#cancel(s);
    for (const w of this.#waits) clearTimeout(w.t);
    this.#waits.clear();
    this.#chan?.close();
    this.#kept('closed before its writes were stored');
    for (const [, rej] of this.#pushed.splice(0)) rej(new FennecError(UNPUSHED));
    this.#unready(new FennecError('closed before every shape was seeded'));
    this.#release?.();
    this.#letGo();
    this.#lives.clear();
    if (this.#listeners) {
      for (const [k, f] of this.#listeners) globalThis.removeEventListener?.(k, f);
    }
  }

  // ------------------------------------------------------------ writes

  /**
   * `SyncQuery`'s write hook: applied to the replica, what puts it back in
   * hand, and queued for the server with an idempotency key. Resolves with
   * the rows the write reached once the server has it -- here, or there
   * where it wrote fewer (`#unwritten`) -- and rejects -- the replica put
   * back -- when the server refuses it; a network failure or a server error
   * is not a refusal, and the write waits and goes again.
   *
   * Everything up to the first `await` is **synchronous**, so the
   * optimistic row is in the local store before the caller even awaits the
   * promise. A single microtask in between would break the "visible
   * immediately" promise.
   */
  async write(verb, q, arg, opts) {
    servers(opts);
    let applied;
    const wait = this.#optimistic(() => {
      const was = met(this.#local);
      applied = this.#apply(verb, q, arg, opts);
      // `ran`: the replica's run read every value its lines send.
      if (applied?.ran && was !== undefined) applied.wide = met(this.#local) !== was;
    });
    if (wait) await wait;
    if (!applied) return 0;
    if (this.#batch) {
      this.#batch.push(applied);
      return applied.count;
    }
    return this.#enqueue([applied]);
  }

  /**
   * One statement applied to the replica: the lines the server is sent, the
   * undo -- `{c, del, put}`, the native core's -- and the temporary rows.
   *
   * - An insert into a shape with a `key` gets a key where it has none and
   *   a temporary id, and is matched with the server's copy by the key;
   *   one naming its id is applied under it. Without either it waits for
   *   the server: with nothing to match it by, the copy would leave two.
   *   An `insertNew` is sent and applied as `insert`, which refuses an id
   *   the replica holds as the server refuses one it holds; one with
   *   `ifAbsent` is `#applyAbsent`'s.
   * - An update or a delete works by the filter, the rows it reaches read
   *   first: putting them back is the undo. A row of an insert the server
   *   has not answered has a temporary id the server never saw: a write
   *   that names it (`byTemporary`) reaches the row there by its key, in a
   *   second line. Any other reaches it as it is written, once the insert
   *   before it landed; by its key too, an increment landed twice, and a
   *   delete of `owner = 'b'` took the lock whoever held the name had.
   */
  #apply(verb, q, arg, opts) {
    const c = q.collection;
    const shape = this.#shapes.get(c);
    const base = q.plain();
    const key = shape.key;
    if (opts?.returning || ((verb === 'update' || verb === 'delete') && q.picks)) {
      throw new FennecError(PICKED);
    }
    if (verb === 'insert' || verb === 'insertNew') {
      const write = verb === 'insert' ? 'toInsert' : 'toInsertNew';
      const list = Array.isArray(arg) ? arg : [arg];
      if (list.length === 0) return null;
      const docs = list.map((d) => {
        // Copied, a promise not awaited was a row of nothing but its key.
        if (!isSpec(d)) throw new FennecError('expected a document object');
        const doc = numbered(Object.fromEntries(fieldsOf(d, 'a document')), key);
        if (key && doc[key] == null) {
          delete doc[key];
          doc[key] = newKey();
        }
        return doc;
      });
      if (write === 'toInsert' && flag(opts?.ifAbsent, 'ifAbsent')) return this.#applyAbsent(c, base, key, docs, opts);
      // `require` goes to the server with the write, and is held here too,
      // its reason with it.
      const line = base[write](docs, opts);
      const named = docs.filter((d) => d.id != null).map((d) => d.id);
      if (!key && named.length < docs.length) {
        return { lines: [line], undo: { c, del: [], put: '[]' }, ids: [], temps: [], count: docs.length };
      }
      const before = named.length ? this.#held(...from(c).where('id', 'in', named).toFennecQL()) : { rows: [], text: '[]' };
      const held = new Set(before.rows.map((r) => r.id));
      const temps = [];
      const fresh = [];
      let next = this.#nextTemp;
      const local = docs.map((d) => {
        if (d.id != null) {
          const id = shownId(d.id);
          if (!held.has(id)) fresh.push(id);
          return d;
        }
        const t = next++;
        fresh.push(t);
        if (key) temps.push([keyText(d[key]), t]);
        const { id: _, ...rest } = d;
        return { id: t, ...rest };
      });
      this.#local.run(...from(c)[write](local, opts));
      this.#nextTemp = next;
      return { lines: [line], undo: { c, del: fresh, put: before.text, whole: true }, ids: [...held, ...fresh], temps: temps.map(([k, t]) => [c, k, t]), count: docs.length, ran: true };
    }
    if (verb === 'upsert') return this.#applyUpsert(c, base, key, arg, opts);
    const stmt = verb === 'update' ? base.toUpdate(arg, opts) : base.toDelete(opts);
    // `select()` drops the projection: writing back needs every field.
    const [read, held] = base.select().toFennecQL();
    const before = this.#held(read, held);
    const ids = new Set(before.rows.map((r) => r.id));
    const waiting = key ? this.#temps.filter((t) => t.collection === c && ids.has(t.temp)) : [];
    // Those of the batch being gathered are not in `#temps` yet: one block
    // with their insert, reached as every write of it is but by such an id.
    const named = key && byTemporary(read, held);
    const own = named ? (this.#batch ?? []).flatMap((a) => a.temps).filter(([of, , temp]) => of === c && ids.has(temp)) : [];
    // `require` counts the rows the server's copy finds. The insert of one
    // it has not answered may yet be refused, and the guard behind it then
    // for a reason of its own, `edited by another` where no one edited; and
    // named by its temporary id the count is split between two lines.
    if (waiting.length + own.length && opts?.require != null) {
      throw new FennecError('a write with `require` cannot reach a row whose insert the server has not answered yet');
    }
    const keys = named ? [...waiting.map((t) => t.key), ...own.map(([, k]) => k)] : [];
    const count = this.#local.run(...stmt).count ?? 0;
    const lines = [stmt];
    if (keys.length) {
      const k = from(c).where(key, 'in', keys);
      lines.push(verb === 'update' ? k.toUpdate(arg) : k.toDelete());
    }
    return { lines, undo: { c, del: [], put: before.text }, ids, temps: [], count, ran: true };
  }

  /**
   * An upsert, sent as written: the server sets the row holding each
   * document's `@unique` value, its set worked out over that row again.
   * Here, where a replica's `@unique` is a plain hash, a document finds its
   * row by its id or the shape's key -- each names one, or there is nothing
   * to match the server's copy by -- and the replica runs the upsert by id:
   * a row it holds set, the rest made under temporary ids, the rows set
   * read first to put back.
   */
  #applyUpsert(c, base, key, [docs, patch], opts) {
    const list = (Array.isArray(docs) ? docs : [docs]).map((d) => numbered(d, key));
    if (list.length === 0) return null;
    const line = base.toUpsert(list, patch, opts);
    if (!list.every((d) => d.id != null || (key && d[key] != null))) {
      if (key) throw new FennecError(UPSERT_KEY);
      return { lines: [line], undo: { c, del: [], put: '[]' }, ids: [], temps: [], count: list.length };
    }
    const { local, held, made, temps, next } = this.#placed(c, key, list);
    const before = held.size ? this.#held(...from(c).where('id', 'in', [...held]).toFennecQL()) : { rows: [], text: '[]' };
    const count = this.#local.run(...from(c).toUpsert(local, patch, opts)).count ?? 0;
    this.#nextTemp = next;
    return { lines: [line], undo: { c, del: made.flat(), put: before.text }, ids: [...held, ...made.flat()], temps, count, ran: true };
  }

  /**
   * An insert `if absent`. A document whose id, or the shape's key, a row
   * here holds is passed over here too. The server passes over more: a row
   * outside the shapes, or made since, holds an id or a `@unique` value
   * nothing here knows of, and the lock the page showed as taken is
   * another's. So each document is a line of its own, whose answer counts
   * it written or not (`#unwritten`): the row made here for one that was
   * not is taken back, and the promise answers how many the server wrote.
   */
  #applyAbsent(c, base, key, docs, opts) {
    // A count over several documents, asked of each: all of them, or none.
    const n = opts.require;
    const each = docs.length > 1 && n ? { ...opts, require: 1 } : opts;
    if (each !== opts && n !== docs.length) {
      throw new FennecError(`a synced insert of ${docs.length} documents with ifAbsent requires all of them, or 0 (got ${n})`);
    }
    const lines = docs.map((d) => base.toInsert(d, each));
    const step = (del) => ({ c, del, put: '[]' });
    if (!key && docs.some((d) => d.id == null)) {
      return { lines, undo: docs.map(() => step([])), ids: [], temps: [], count: docs.length, absent: true };
    }
    const { local, made, temps, next } = this.#placed(c, key, docs, true);
    const count = this.#local.run(...from(c).toInsert(local, opts)).count ?? 0;
    this.#nextTemp = next;
    return { lines, undo: made.map(step), ids: made.flat(), temps, count, absent: true };
  }

  /**
   * `list`'s documents under the ids the replica runs them by: a
   * document's own, or the row's its key finds here, or a temporary one --
   * `absent`, its key's row before an id of its own no row here holds.
   * `held`: the rows found; `made`: by document, the id made for it.
   */
  #placed(c, key, list, absent = false) {
    const one = (field, v) => this.#local.run(...from(c).select('id').where(field, v).limit(1).toFennecQL()).rows?.[0]?.id ?? null;
    const held = new Set();
    const fresh = new Set();
    const temps = [];
    // A key twice in the page: the second finds the row the first makes.
    const found = new Map();
    let next = this.#nextTemp;
    const made = [];
    const local = list.map((d) => {
      const k = key && d[key] != null && (absent || d.id == null) ? keyText(d[key]) : null;
      const given = shownId(d.id);
      let id = given != null ? one('id', given) : null;
      if (id === null && k !== null) id = found.get(k) ?? one(key, d[key]);
      const mine = id === null && !fresh.has(given);
      if (id !== null && !fresh.has(id)) held.add(id);
      if (id === null) {
        id = given ?? next++;
        fresh.add(id);
        if (given == null) temps.push([c, k, id]);
      }
      made.push(mine ? [id] : []);
      if (k !== null) found.set(k, id);
      const { id: _, ...rest } = d;
      return { id: writtenId(id), ...rest };
    });
    return { local, held, made, temps, next };
  }

  /**
   * What `#apply` made, queued: kept in the replica's `_sync_queue` and
   * `_sync_temps`, then sent -- by this tab when it leads, or by the one
   * that does. Resolves with the rows it reached once the server has it.
   */
  #enqueue(applied) {
    const lines = applied.flatMap((a) => a.lines);
    // What the answer is held to (`#unwritten`): the rows a step changed
    // here, 0 for a document of an insert `if absent`, and the first and the
    // last of its lines. Any other insert is written `whole`, or refused.
    let end = 0;
    const undo = applied.flatMap((a) => {
      const at = end;
      end += a.lines.length;
      if (a.absent) return a.undo.map((s, i) => ({ ...s, count: [0, at + i, at + i] }));
      return a.count && !a.undo.whole ? { ...a.undo, count: [a.count, at, end - 1] } : a.undo;
    });
    const n = this.#nextN++;
    const op = {
      n,
      path: lines.length === 1 ? '/query' : '/batch',
      body: applied.flatMap((a) => a.lines.map((l) => ndjson(l, a.wide))).join('\n'),
      key: `fennec-${newKey()}`,
      undo: JSON.stringify(undo),
      counts: countsOf(undo),
      rows: applied.map((a) => [(a.undo[0] ?? a.undo).c, a.ids]),
      label: lines[0][0].slice(0, 500),
      count: applied.reduce((s, a) => s + a.count, 0),
      done: null,
    };
    const p = new Promise((resolve, reject) => {
      op.done = { resolve, reject };
    });
    this.#keep(op);
    for (const a of applied) {
      for (const [collection, key, temp] of a.temps) {
        const t = { collection, key, temp, op: n, until: 0 };
        this.#temps.push(t);
        this.#saveTemp(t);
      }
    }
    this.#queue.push(op);
    this.#touch();
    this.#persistSoon();
    if (this.#leader) this.#kick();
    else this.#chan?.postMessage({ t: 'op', op: wire(op) });
    return p;
  }

  /** The rows a read of the replica's answers, and their JSON, which holds every digit of their ints: what an undo keeps, and another tab is handed. */
  #held(sql, params) {
    return this.#local.run(sql, params, TEXT);
  }

  #keep(op) {
    this.#local.run(PUT_OP, [op.n, op.path, op.body, op.key, op.undo, op.label]);
  }

  #saveTemp(t) {
    this.#local.run(PUT_TEMP, [t.temp, t.collection, t.key, t.op, t.until]);
  }

  /**
   * Puts back what writes did, the last first: each step's ids deleted,
   * its rows written back -- but for the ids the server sent since
   * (`kept`, `#heard`), whose rows stay as the server sent them. Answers the
   * ids deleted.
   */
  #undo(steps) {
    const gone = [];
    for (const s of [...steps].reverse()) {
      try {
        const kept = new Set(s.kept);
        const ids = s.del.filter((id) => !kept.has(id));
        gone.push(...ids);
        this.#deleteLocal(s.c, ids);
        const exact = s.put.search(LONG) >= 0;
        const rows = (exact ? exactly(s.put) : JSON.parse(s.put)).filter((r) => !kept.has(r.id));
        this.#writeRows(this.#shapes.get(s.c) ?? { collection: s.c }, rows, exact);
      } catch (e) {
        this.#told(e);
      }
    }
    this.#touch();
    return gone;
  }

  /**
   * Runs `fn`, the optimistic half of a write, at once, and again once the
   * collation data it was refused for is here -- refused before it changed
   * anything. Not `async`: when `fn` runs at once, as it does unless the
   * module lacks that data, nothing is awaited, and the change is visible
   * the moment `write` is called.
   */
  #optimistic(fn) {
    try {
      fn();
      return undefined;
    } catch (e) {
      if (!e.collation || e.ran) throw e;
      return this.#local.collation(...e.collation).then((fetched) => {
        if (!fetched) throw e;
        return this.#optimistic(fn);
      });
    }
  }

  get #localExec() {
    return (sql, params) => this.#local.query(sql, params);
  }

  #deleteLocal(collection, ids) {
    if (ids.length === 0) return 0;
    return this.#local.run(...from(collection).where('id', 'in', ids.map(writtenId)).toDelete()).count ?? 0;
  }

  // ----------------------------------------------------------- driving

  /**
   * Asks for whatever is due: the schemas, the queue's next write, the
   * streams. A collection to be made holds the rest back while it is asked
   * for, never while its shape or the schemas wait to ask again: one that
   * cannot be made stopped every other shape and every write with its own.
   * Nor does the wait of one (`held`) keep another from asking.
   */
  #kick() {
    if (this.#closed || this.#offline) return;
    if (!this.#schemaWaiting && [...this.#shapes.values()].some((s) => !s.held && (!s.made || (s.rebuild && !s.waiting)))) {
      this.#schemas().catch((e) => this.#told(e));
      return;
    }
    if (!this.#leader) return;
    if (this.#unsure) this.#schemas().catch((e) => this.#told(e));
    this.#pump().catch((e) => this.#told(e));
    if (this.#paused || (this.#flushing && this.#queue.length)) return;
    for (const s of this.#shapes.values()) this.#connect(s);
  }

  /**
   * Waits out the backoff for `attempt` -- 250 ms doubling to 15 s, 30%
   * jitter on top, so a server back up is not met by every client at once
   * -- or the server's `retryMs` where that is longer, never cut to the
   * 15 s, the jitter on top all the same: the clients a quota refused in
   * one moment are told one `Retry-After`. Then runs `then`. `what` is the
   * send, the schema or a shape, which `setOnline` keeps waiting on a
   * server's word. The timer does not hold up a Node process's exit.
   */
  #wait(what, attempt, retryMs, then) {
    const base = Math.max(Math.min(250 * 2 ** Math.min(attempt, 10), 15000), retryMs);
    const w = {
      what,
      server: retryMs > 0,
      t: setTimeout(() => {
        this.#waits.delete(w);
        if (!this.#closed) then();
      }, base + Math.random() * base * 0.3),
    };
    w.t.unref?.();
    this.#waits.add(w);
  }

  /** Ends the wait of `what`, unheard. */
  #unwait(what) {
    for (const w of this.#waits) {
      if (w.what !== what) continue;
      clearTimeout(w.t);
      this.#waits.delete(w);
    }
  }

  /** `onError` told `e`: one that throws is the page's error (`heard`), never the sync's. */
  #told(e) {
    heard(this.#onError, e);
  }

  #setFault(message, status, connection, quota = null) {
    this.#fault = { message, status, connection, quota };
  }

  #clearConnectionFault() {
    if (this.#fault?.connection) this.#fault = null;
  }

  /** The token a request sent now carries: the number of the one handed over last, null for none. */
  #carried() {
    return this.#token ? this.#tokenGen : null;
  }

  /**
   * The server answered a request, or a stream's head, that carried
   * `carried` with `status`. A 2xx to the token held is the server taking
   * it, and the next ask is a first one again; nothing else is -- a 408, a
   * 429 or a 5xx may come before a token is read (the connection ceiling's
   * 503, a router's while a tenant moves).
   */
  #answered(status, carried) {
    if (status >= 200 && status < 300 && carried === this.#carried()) {
      this.#tokenAsks = 0;
      this.#taken = carried;
      this.#untaken = null;
    }
  }

  /**
   * A 401 to a request, or a stream, that carried `carried`. Sent before a
   * token handed over since -- or none -- it goes again with that one, the
   * provider asked nothing: the refusal is of a token no longer held, and
   * counted, it would make the next ask wait for a refusal that crossed
   * the handover. Returns whether a token is wanted.
   */
  #tokenRefused(code, carried) {
    if (carried !== this.#carried()) return false;
    this.#wantToken(code, carried);
    return true;
  }

  /**
   * Nothing is sent until a token is handed over, and the `tokenProvider`
   * is asked for one (`#ask`) -- at once the first time in a row, after 1 s
   * doubling to 60 s where the token handed over at the last ask was
   * refused too: one minted again at once is refused for what minting does
   * not change, and a provider that hands one over at every ask would loop
   * at the network's speed. An expiry of a token that was good is no such
   * refusal, and starts the count again: of the token the server took
   * last, which ran out in use, and of the first handed over since, which
   * may have run out before it was sent -- a page offline. Any other token
   * refused for its expiry was minted expired, as every one is where the
   * server's clock runs ahead of the issuer's by a token's lifetime, and
   * asked for again at once each would cost an issuer's call a round trip:
   * it counts, as does the token already refused for its expiry, handed
   * back as it was. Asked already, a second 401 -- a stream's at the `exp`
   * beside a write's -- asks nothing more.
   */
  #wantToken(code, carried) {
    if (this.#paused) return;
    this.#paused = true;
    const expired = code === TOKEN_EXPIRED && carried !== null;
    if (expired && carried !== this.#expiredGen && (carried === this.#taken || carried === this.#untaken)) {
      this.#tokenAsks = 1;
    } else this.#tokenAsks++;
    if (expired) this.#expiredGen = carried;
    const attempt = this.#tokenAsks;
    this.#want = Object.freeze({ errorCode: code, expired: code === TOKEN_EXPIRED, hadToken: carried !== null, attempt });
    this.#stage = 'delayed';
    if (attempt === 1) return this.#ask();
    // A floor, as a server's word is: kept when the network comes back.
    this.#wait('token', 0, Math.min(1000 * 2 ** Math.min(attempt - 2, 6), 60000), () => this.#ask());
  }

  /**
   * Hands the `tokenProvider` the `TokenRefusal` wanted: the code the 401
   * named (`errorCode`, `token_expired` where the token's `exp` passed),
   * whether that is an expiry (`expired`), whether the refused request
   * carried a token (`hadToken`), and how many times in a row it is asked
   * since the server last took the token held (`attempt`). `status()`'s
   * `token` says the same, asked, for an app that hands its tokens over
   * with `setToken`.
   */
  #ask() {
    const refusal = this.#want;
    if (!refusal || this.#closed) return;
    this.#stage = 'asked';
    // One call out at a time: called again while at work -- the app's own
    // `setToken` went on and was refused meanwhile -- a provider would mint
    // twice for one refusal, and the second token, coming late, end the
    // wait the first one's refusal began. Its answer answers this ask too.
    // Nothing bounds the call, which may wait on a sign-in: one that never
    // returns is called no second time, and the app's own `setToken` gets
    // the sync going.
    if (!this.#tokenProvider || this.#providing) return;
    this.#providing = true;
    Promise.resolve()
      .then(() => this.#tokenProvider(refusal))
      .then(
        (t) => {
          this.#providing = false;
          if (this.#closed) return;
          // Another account's, or one no request carries: the ask failed, `onError` told.
          try {
            if (!(t = tokenOf(t))) return this.#tokenFailed('it handed over no token');
            this.setToken(t);
          } catch (e) {
            this.#tokenFailed(e.message);
            this.#told(e);
          }
        },
        (e) => {
          this.#providing = false;
          // The status first: an `onError` that throws leaves it said.
          if (!this.#closed) this.#tokenFailed(String(e?.message ?? e));
          this.#told(e);
        },
      );
  }

  /**
   * The provider threw, or handed over none: the status's `token` says so,
   * `failed` beside the refusal it was handed, its error why, and
   * `setOnline(true)` asks again, as the native core does at
   * `{"token_failed":..}`. One answering an ask the sync no longer waits on
   * says nothing of the token wanted now.
   */
  #tokenFailed(why) {
    if (!this.#paused || this.#stage !== 'asked') return;
    this.#stage = 'failed';
    this.#tokenWhy = why;
  }

  /**
   * Another account's token was handed over (`FOREIGN`): where one is
   * wanted the ask failed, as a provider's that handed over none, and
   * `setOnline(true)` asks again; otherwise the status's error says so, the
   * sync going on under the token it holds (the core's `Sync::foreign`).
   */
  #foreign() {
    if (this.#paused && this.#want) {
      this.#stage = 'failed';
      this.#tokenWhy = FOREIGN;
      this.#unwait('token');
    } else this.#setFault(FOREIGN, 0, false);
  }

  /**
   * The first token of a replica none was handed to -- or, `told`, of the
   * tab of its election that was handed it -- makes it that account's from
   * here on, kept before anything goes under it. A tab elected as no one's
   * moves to its account's election (`#move`).
   */
  #bind(account, told = false) {
    this.#account = account;
    this.#local.run(PUT_ACCOUNT, [account]);
    this.#persistSoon();
    if (this.#chan) this.#move(told);
  }

  /** The status's error while a token is wanted, by where its ask stands (the core's `Want::message`). */
  #tokenMessage() {
    const r = this.#want;
    if (this.#stage === 'delayed') return 'the token handed over was refused too (401): another is asked for after a wait';
    if (this.#stage === 'failed') return this.#tokenWhy ? `the token provider failed: ${this.#tokenWhy}` : 'the token provider failed';
    if (r.expired) return 'the token expired (401): a fresh one is wanted';
    return r.hadToken ? 'the server refused the token (401): a fresh one is wanted' : 'the server wants a token (401): none was sent';
  }

  /**
   * Whether the listing is asked for once more: a seed landed, but the first
   * of a collection just made, and says nothing of a schema changed since the
   * listing it was made of. Once for every such shape, when no other is being
   * seeded, and before a shape whose rows were `refused` opens its stream
   * again (the core's `Sync::look`).
   */
  get #unsure() {
    const shapes = [...this.#shapes.values()];
    if (!shapes.some((s) => s.unsure && !s.held)) return false;
    return shapes.some((s) => s.refused && !s.waiting && !s.held) || !shapes.some((s) => s.stream && (s.fresh || !s.seeded));
  }

  /**
   * The server's collections, made in the replica as it declares them --
   * field order is part of the record encoding, and rows cannot be decoded
   * if the two drift -- and made again when its schema changed. An answer
   * serves the shapes that wanted it as it was asked for.
   */
  async #schemas() {
    if (this.#schemaBusy || this.#schemaWaiting || this.#paused) return;
    this.#schemaBusy = true;
    // Its leader compares for a tab that follows.
    for (const s of this.#shapes.values()) s.asked = !s.held && (!s.made || s.rebuild || (s.unsure && this.#leader));
    const carried = this.#carried();
    const [status, , body] = await this.#call('GET', '/collections', null, {});
    if (this.#closed) return;
    this.#answered(status, carried);
    if (status === 401) {
      this.#schemaBusy = false;
      // Refused for a token since replaced, it is asked again with that one.
      return this.#tokenRefused(said(body).code, carried) || this.#kick();
    }
    const news = [];
    try {
      if (status < 200 || status > 299) throw new FennecError(`could not read the server's collections: ${why(status, body)}`);
      const all = JSON.parse(body);
      if (!Array.isArray(all)) throw new FennecError("the server's collections are not a list");
      this.#listing = null;
      this.#schemaAttempt = 0;
      await this.#make(all, news);
    } catch (e) {
      const { quota, retryMs } = said(body);
      this.#fault = null;
      this.#listing = { message: String(e.message ?? e), quota };
      this.#told(e);
      this.#schemaWaiting = true;
      this.#wait('schema', this.#schemaAttempt++, retryMs, () => {
        this.#schemaWaiting = false;
        this.#kick();
      });
    }
    this.#schemaBusy = false;
    if (this.#closed) return;
    this.#news(news);
    // A tab that follows can hold its rows now.
    this.#hello();
    this.#kick();
    // Offline, or waiting for a token, a first seed may come hours after this listing.
    if (this.#leader) for (const s of this.#shapes.values()) s.first &&= !!s.stream;
  }

  /**
   * Every shape that wanted the listing held to it, each alone: one that
   * cannot be made says why until it is (`unmade`), shown over what failed
   * before, and is asked for again after its backoff, the others made. The
   * shapes that stand still share one wait and one request at its end, the
   * one that failed last beginning it (the core's `Sync::make_all`).
   */
  async #make(all, news) {
    let failed = null;
    let tries = Infinity;
    for (const s of this.#shapes.values()) {
      if (!s.asked) continue;
      try {
        const schema = all.find((x) => x?.name === s.collection);
        if (!schema) throw new FennecError(`the server has no \`${s.collection}\` collection`);
        if (await this.#remake(s, schema, news)) this.#relay({ t: 'schema', c: s.collection, s: schema });
        s.unmade = null;
        s.tries = 0;
      } catch (e) {
        s.unmade = String(e.message ?? e);
        s.held = true;
        tries = Math.min(tries, s.tries++);
        failed ??= e;
      }
    }
    if (!failed) return;
    this.#fault = null;
    this.#told(failed);
    this.#unwait('make');
    this.#wait('make', tries, 0, () => {
      for (const s of this.#shapes.values()) s.held = false;
      this.#kick();
    });
  }

  /** What each collection was made without (`#create`), told once, and the status's error until it is made whole. */
  #news(news) {
    if (news.length) this.#fault = null;
    for (const n of news) this.#told(new FennecError(n));
  }

  /**
   * `shape`'s collection made as `schema` says: anew, or again over the one
   * the replica holds, which it answers -- its rows kept in the fields that
   * are left, so it reads as it did until the seed writes the shape over it,
   * and the rows of writes not yet answered stay as a seed keeps them. A field
   * of another type now the module refuses, and it comes with the seed. A
   * `required` a row held has no value for is asked of no write until the
   * collection is next made: an app offline after a field was renamed read
   * none of its rows. A schema that makes what it was made of leaves it as it
   * is.
   *
   * No change said so (`told`): the listing alone does, and the shape is sent
   * whole again. One that says two things by turns waits the backoff each
   * second time in a row, the stream open (the core's `Sync::make`).
   */
  async #remake(s, schema, news, told = s.rebuild) {
    const c = s.collection;
    const made = () => this.#local.schemas().find((x) => x.name === c);
    const types = (x) => new Map(x.fields.map((f) => [f.name, f.type]));
    const had = made();
    // A listing under way is from before this one.
    s.asked = false;
    const left = [];
    const same = !!had && !!s.text && (s.text === schemaDDL(schema) || s.text === schemaDDL(schema, this.#reads, left));
    const compared = had && !same && !told;
    if (compared && s.differed % 2) {
      s.tries = s.differed++ >> 1;
      throw new FennecError(`\`${c}\` is asked for again after a wait: the server lists its schema otherwise from one answer to the next`);
    }
    // The code's schema checked again: the server's changed under it.
    const check = () => {
      const d = declared.get(this);
      if (d) checked(this.#remote, d, 'follow').catch((e) => this.#told(e));
    };
    if (same) {
      // A look tells nothing anew: an app opened again was told.
      Object.assign(s, { rebuild: false, unsure: false, refused: false, differed: 0, lacks: s.lacks && lacking(c, left) });
      this.#local.run(PUT_SCHEMA, [s.row, c, s.text, true]);
      this.#persistSoon();
      if (told) check();
      return false;
    }
    const held = had ? this.#held(`get ${c}`) : null;
    s.text = this.#create(s, schema, !!had, news);
    if (had) {
      this.#cancel(s);
      s.rebuild = s.fresh = true;
      if (compared) s.differed++;
    }
    s.unsure = s.refused = false;
    s.first = !had;
    const has = made();
    const is = types(has);
    s.apart = apartIn(has);
    s.ints = intsIn(has);
    s.collated = s.text.includes(' collate ');
    s.fields = new Set(is.keys());
    if (had) {
      const was = types(had);
      const exact = held.text.search(LONG) >= 0;
      const rows = (exact ? exactly(held.text) : held.rows)
        .map((r) => Object.fromEntries(Object.entries(r).filter(([k, v]) => v !== null && (k === 'id' || was.get(k) === is.get(k)))));
      const met = (f) => !required(f) || rows.every((r) => f.name in r);
      if (!schema.fields.every(met)) {
        const fields = schema.fields.map((f) => ({ ...f, required: met(f) && f.required }));
        this.#create(s, { ...schema, fields }, true, [], s.text);
      }
      await this.#putRows(s, rows, exact);
      check();
    }
    s.made = true;
    s.rebuild = false;
    this.#touch();
    this.#persistSoon();
    return !!had;
  }

  /**
   * The collection made of `schema` in one block with the drop of the one
   * `had`: refused, the replica and its store keep what they hold, which a
   * drop of its own had taken from a page a release behind its server. As it
   * is listed, whole; only where the module refuses that, of the pieces it
   * takes (`schemaDDL`, `#reads`). Answers the text, `news` and the status
   * (`lacks`) told what it leaves out.
   *
   * Over one it `had`, the shape is kept at change 0 until the next seed
   * lands: a page that ended before it went on from a cursor past the rows.
   * `listed` is the listing's own text, kept in its place where the
   * collection asks for less.
   */
  #create(s, schema, had, news, listed) {
    const c = schema.name;
    const before = had ? [`drop collection ${c}`, [PUT_SHAPE, [s.row, c, s.fingerprint, 0, s.seeded]]] : [];
    const left = [];
    const make = (text) => {
      this.#block(true, ...before, text, [PUT_SCHEMA, [s.row, c, listed ?? text, true]]);
      s.lacks = lacking(c, left);
      if (s.lacks) news.push(s.lacks);
      return text;
    };
    try {
      return make(schemaDDL(schema));
    } catch {
      return make(schemaDDL(schema, this.#reads, left));
    }
  }

  /** Statements, a text or `[text, params]` each, run in a block, put back unless `kept`. */
  #block(kept, ...run) {
    block(this.#local, 0);
    try {
      for (const q of run) this.#local.run(...[q].flat());
      block(this.#local, kept ? 1 : 2);
    } catch (e) {
      block(this.#local, 2);
      throw e;
    }
  }

  /** Whether the module takes a collection of `lines`: one built without a feature refuses its words only as they run. */
  #reads = (lines) => {
    try {
      this.#block(false, `create collection _sync_reads (${lines})`);
      return true;
    } catch {
      return false;
    }
  };

  /**
   * The server's schema is not the replica's: a change said so, or rows came
   * with a field the replica has not got, `name`. The stream ends, the
   * collection is made again from `GET /collections`, and the shape is sent
   * whole -- a rename or a drop is not told apart from the rows.
   *
   * At once the first time: the schema was read before the server's changed.
   * Again before a seed of the shape landed, rows and listing disagree
   * whatever is asked -- 207 times in 1.8 s -- and it waits the stream's
   * backoff, `onError` told why (the core's `Sync::refresh`).
   */
  #refresh(s, name) {
    this.#cancel(s);
    s.rebuild = true;
    // A listing under way was asked for before this change, and so was the one it waits after.
    s.asked = s.unsure = s.refused = s.held = false;
    if (s.fresh) {
      const why = name != null ? `its rows name \`${name}\`, which the server did not list` : 'its schema changed again before its rows came';
      const e = new FennecError(`\`${s.collection}\` is asked for again after a wait: ${why}`);
      s.unmade = e.message;
      this.#fault = null;
      this.#told(e);
      // Waiting for a token, nothing is sent: the token asks again.
      if (!this.#paused) this.#retry(s, 0);
    }
    s.fresh = true;
    this.#kick();
  }

  /** Opens `s`'s stream again after the backoff, or the server's `retryMs`. */
  #retry(s, retryMs) {
    s.waiting = true;
    this.#wait(s, s.attempt++, retryMs, () => {
      s.waiting = false;
      this.#kick();
    });
  }

  /** The first name in `rows` that no field of the replica's collection has, null where it has them all. */
  #unlisted(s, rows) {
    for (const r of rows) for (const k in r) if (k !== 'id' && !s.fields.has(k)) return k;
    return null;
  }

  /** Sends the queue's next write: one at a time and in order, so the server ends holding the last. */
  async #pump() {
    if (this.#sending || this.#sendWaiting || this.#paused || this.#offline || this.#closed) return;
    const op = this.#queue[0];
    if (!op) return;
    this.#sending = true;
    const type = op.path === '/batch' ? 'application/x-ndjson' : 'application/json';
    const carried = this.#carried();
    const [status, seq, body] = await this.#call('POST', op.path, op.body, { 'content-type': type, 'idempotency-key': op.key });
    this.#sending = false;
    if (this.#closed) return;
    this.#answered(status, carried);
    const s = status >= 200 && status < 300 ? null : said(body);
    if (!s) {
      this.#sendAttempt = 0;
      this.#clearConnectionFault();
      this.#landed(op, seq, body);
    } else if (status === 401) {
      // Kept either way; refused for a token since replaced, it goes again
      // with that one as the kick below pumps.
      this.#tokenRefused(s.code, carried);
    } else if (status === 507 && s.quota) {
      // A tenant past its quota of bytes or rows: waiting makes no room,
      // deleting does, and a write that only deletes always lands. Held,
      // this write would hold every write behind it -- the delete that
      // would make its room among them -- for good, so it is a refusal. A
      // 507 naming none (past `--max-memory`, or a proxy's) is waited out.
      this.#refused(op, status, why(status, body), s.quota);
    } else if (status === 0 || status === 408 || status === 429 || status >= 500) {
      // No answer, or one that says to come back: the write stays, and goes
      // again under its key, which the server answers as the first time if
      // the first reached it -- after the `retry_after` a quota's 429 names,
      // or a move's or a failover's 503, where that is longer than the
      // backoff.
      this.#setFault(why(status, body), status, true, s.quota);
      this.#flushing = false;
      this.#sendWaiting = true;
      this.#wait('send', this.#sendAttempt++, s.retryMs, () => {
        this.#sendWaiting = false;
        this.#kick();
      });
    } else {
      this.#refused(op, status, why(status, body), s.quota, s.reason);
    }
    this.#kick();
  }

  /**
   * A request's `[status, Fennec-Seq, body]`; status 0 when none came, nor
   * its answer within `SYNC_BOUNDS` and `ANSWER_MOST`.
   */
  async #call(method, path, body, headers) {
    if (this.#token) headers.authorization = `Bearer ${this.#token}`;
    const ms = this.#bounds.request;
    // A body's UTF-8 bytes, counted only where they may pass a piece: a
    // UTF-16 unit is three at most.
    const n = body?.length * 3 > BODY_PIECE ? new TextEncoder().encode(body).length : 0;
    const c = bounded(this.#abort.signal, n > BODY_PIECE ? ms * (1 + Math.ceil(n / BODY_PIECE)) : ms);
    try {
      const res = await this.#fetch(`${this.#url}${path}`, { method, headers, body, signal: c.signal });
      return [res.status, Number(res.headers?.get?.('fennec-seq')) || 0, await textOf(res, c, ms, ANSWER_MOST)];
    } catch (e) {
      return [0, 0, String((c.late ?? e)?.message ?? e)];
    } finally {
      c.end();
    }
  }

  /** The server took `op`, its answer `body`: it leaves the queue, and its rows wait for the server's copies. */
  #landed(op, seq, body) {
    const at = this.#queue.indexOf(op);
    if (at < 0) return;
    this.#queue.splice(at, 1);
    const until = seq || NO_SEQ;
    const wrote = this.#unwritten(op, until, body);
    for (const t of this.#temps) {
      if (t.op !== op.n) continue;
      t.op = 0;
      t.until = until;
      this.#saveTemp(t);
    }
    // Last: a page that ends before it (`openFile`) sends the write again and is
    // answered the same. Gone first, it left the row it made for good.
    this.#local.run('del _sync_queue where id = $1', [op.n]);
    // A stream already past it: the server's copy came, or the shape does
    // not hold the row.
    for (const s of this.#shapes.values()) if (s.cursor >= until) this.#dropPassed(s.collection, s.cursor);
    this.#settled(op, { t: 'ans', key: op.key, status: 200, seq, body });
    if (wrote === null) op.done?.reject(new FennecError(body === undefined ? UNSAID : UNKEPT));
    else op.done?.resolve(wrote);
  }

  /**
   * What `op` did here and its answer counts fewer rows of, a statement's
   * lines together, is put back as a refused write's is, but where the server
   * sent a row since: a policy filters a row out of a write without a word,
   * and no change ever names one that never changed. The count says not which
   * row, so every row of the statement goes back: of one that wrote none, to
   * how the statement found it; of one that wrote some, to what the stream
   * last sent of it, since what the server did make of a row comes with the
   * stream only where it shows something else than that -- a note ticked and
   * unticked in one batch stood ticked for good. One an insert the server took
   * made stays, its copy on the way. The steps a `#rebase` gave it go with
   * them. The other rows it changed wait for their stream, until it is at
   * `until` (`#owe`). The native core's rule (`Sync::unwritten`).
   *
   * Answers the rows the write reached: the server's count where that is the
   * lesser, and always of an insert `if absent`, null where it says none --
   * relayed by a leader of 1.0.0-rc.1, which relays no body, or a note in the
   * place of one too long to keep (`UNKEPT`). Every row that insert made is
   * taken back then, the stream bringing those the server holds, and the
   * write rejects, never answering that a lock another holds is taken.
   */
  #unwritten(op, until, body) {
    // Those the server sent none of since (`#heard`), else as the write knew them.
    const rows = op.touched ?? op.rows ?? touchedIn(JSON.parse(op.undo));
    if (!op.counts.length) {
      this.#owe(op, until, rows);
      return op.count;
    }
    let said = null;
    try {
      said = JSON.parse(body);
    } catch {
      /* it does not say */
    }
    const each = said?.results ?? [said];
    let wrote = 0;
    // The rows each statement wrote, null where they are no fewer than here.
    const took = op.counts.map(([here, first, last]) => {
      let there = 0;
      // NaN where a line does not say, no fewer than any count.
      for (let at = first; at <= last; at++) there += each[at]?.affected ?? NaN;
      wrote += there;
      return there < here ? there : here || there ? null : 0;
    });
    if (took.every((n) => n === null)) this.#owe(op, until, rows);
    else this.#short(op, until, took);
    if (op.counts.some(([here]) => !here)) return wrote >= 0 ? wrote : null;
    return wrote < op.count ? wrote : op.count;
  }

  /** `op`'s statements that wrote fewer rows put back, by the rows each `took` (`#unwritten`). */
  #short(op, until, took) {
    const own = JSON.parse(op.undo);
    // The rows of the statements that wrote some, and of those that wrote none.
    const [some, none, owed] = [new Map(), new Map(), new Map()];
    for (const s of own) {
      // Undefined where an undone write left the step (`#rebase`).
      s.took = s.count ? took.shift() : s.whole ? null : undefined;
      if (typeof s.took === 'number') for (const id of idsOf(s)) under(s.took ? some : none, s.c).add(id);
    }
    const steps = [...this.#before(some), ...own];
    const run = (s, id) => some.get(s.c)?.has(id) || s.took === 0 || (s.took === undefined && none.get(s.c)?.has(id));
    for (const [c, rows] of firstIn(steps)) {
      for (const [id, { step, made }] of rows) {
        // One a statement the server took made, which the stream never sent,
        // stays as it is till it does.
        if (made && step.took === null) some.get(c)?.delete(id);
        if (!run(step, id)) under(owed, c).add(id);
        else if (some.get(c)?.has(id)) this.#untold().get(c)?.delete(id);
      }
    }
    const over = steps.map((s) => stepFor(s, (id) => run(s, id)));
    const gone = this.#undo(over);
    this.#rebase(over);
    this.#owe(op, until, owed);
    this.#deleteLocal('_sync_temps', gone);
    this.#temps = this.#temps.filter((t) => !gone.includes(t.temp));
  }

  /**
   * The `rows` of a landed write, by collection, its stream tells of by
   * `until`, `undo` what puts them back.
   */
  #owe({ undo }, until, rows) {
    this.#untold();
    this.#last = { undo, until, rows };
  }

  /** `#owed`, the `#last` write's rows among them: each held with the first write's over it. */
  #untold() {
    const { undo, until, rows } = this.#last ?? { rows: [] };
    this.#last = null;
    for (const [c, ids] of rows) {
      const told = under(this.#owed, c, Map);
      for (const id of ids) {
        const was = told.get(id);
        if (was?.at <= until) was.until = until;
        else told.set(id, lineUp(told, { id, undo: was?.undo ?? undo, until, at: 0, next: null }));
      }
    }
    return this.#owed;
  }

  /**
   * The steps that put each of `rows`, a collection's by their ids, that is
   * `#untold` yet back as its stream last sent it: statements' the server took,
   * none a step the writes waiting hold too.
   */
  #before(rows) {
    const by = new Map();
    const untold = this.#untold();
    for (const [c, ids] of rows) {
      for (const id of ids) {
        const was = untold.get(c)?.get(id);
        if (was) under(under(by, was.undo, Map), c).add(id);
      }
    }
    return [...by].flatMap(([undo, rows]) => JSON.parse(undo).map((s) => ({ ...stepFor(s, (id) => rows.get(s.c)?.has(id)), left: false, took: null })));
  }

  /**
   * The server refused `op`: what it did is put back, the last statement's
   * first, and the app told -- with the tenant's quota where one refused
   * it, so a page says "storage full" rather than "refused", and the reason
   * a `require n else '<reason>'` gave, so it says "no seats left".
   */
  #refused(op, status, message, quota = null, reason = null) {
    const at = this.#queue.indexOf(op);
    if (at < 0) return;
    this.#queue.splice(at, 1);
    const steps = JSON.parse(op.undo);
    this.#undo(steps);
    this.#rebase(steps);
    this.#local.run('del _sync_queue where id = $1', [op.n]);
    const gone = this.#temps.filter((t) => t.op === op.n).map((t) => t.temp);
    this.#deleteLocal('_sync_temps', gone);
    this.#temps = this.#temps.filter((t) => t.op !== op.n);
    this.#setFault(message, status, false, quota);
    this.#settled(op, { t: 'ans', key: op.key, status, message, quota, reason });
    const e = Object.assign(new FennecError(message), { status, query: op.label }, quota && { quota }, reason && { reason });
    if (!op.foreign) this.#onRefused?.(e);
    if (op.done) op.done.reject(e);
  }

  #settled(op, ans) {
    if (!this.#queue.length) {
      this.#flushing = false;
      for (const [r] of this.#pushed.splice(0)) r();
    }
    this.#touch();
    this.#persistSoon();
    this.#relay(ans);
  }

  /**
   * The rows of `collection` our writes the server answered at or before
   * `cursor` left here, its stream there now. A temporary one goes: the
   * server's copy is here by now, or the shape does not hold it. One the stream
   * never named since shows what it last sent of it, and is put back to that:
   * an update of all a shape holds reached as many rows there, one of them
   * outside the shape. It counts as sent then, to a write waiting too.
   */
  #dropPassed(collection, cursor) {
    this.#dropTemps(collection, this.#temps.filter((t) => t.collection === collection && t.op === 0 && t.until <= cursor));
    const told = this.#untold().get(collection);
    const ids = [];
    // To the first it has not passed: each looked at, 3 000 writes told of
    // after the last of them had landed cost a sixth more.
    for (let row; (row = told?.next)?.at <= cursor; ) {
      told.next = row.next;
      if (told.get(row.id) !== row) continue; // named since
      if (row.until <= cursor) ids.push(row.id);
      else lineUp(told, row); // written again since: passed with that write
    }
    if (!ids.length) return;
    this.#undo(this.#before([[collection, ids]]));
    this.#heard(collection, ids);
  }

  /**
   * Runs `fn`, awaiting nothing, over the shapes' rows as their streams last
   * sent them: what the writes of this replica did, waiting, not told of yet or
   * of a batch being made, is put back in a block that is let go of. Handed to
   * a new tab as they stood here, a row the server then refused or filtered
   * stood so there for good: the write is this tab's alone to put back.
   */
  #asSent(fn) {
    const untold = [...this.#untold()].map(([c, told]) => [c, told.keys()]);
    const steps = [...this.#before(untold), ...this.#queue.flatMap((op) => JSON.parse(op.undo)), ...(this.#batch ?? []).flatMap((a) => a.undo)];
    if (!steps.length) return fn();
    block(this.#local, 0);
    try {
      this.#undo(steps);
      fn();
    } finally {
      block(this.#local, 2);
    }
  }

  /**
   * The temporary rows `gone` of `c` for good. No change ever names such an
   * id, so what a write not answered yet would put back of them is marked
   * here, as `#heard` marks what the server sends: an update of a row just
   * inserted, refused once the server's copy stood in its place, left the row
   * twice. Marked before they go: a page that ends between the two (`openFile`)
   * finds them, and drops them again.
   */
  #dropTemps(c, gone) {
    if (!gone.length) return;
    const ids = gone.map((t) => t.temp);
    this.#heard(c, ids);
    this.#deleteLocal(c, ids);
    this.#deleteLocal('_sync_temps', ids);
    this.#temps = this.#temps.filter((t) => !gone.includes(t));
  }

  // ---------------------------------------------------------- applying

  /**
   * A part of the seed: the whole shape, or a part of it where the server
   * sent it in parts. A part without `part` begins the seed, letting go of
   * the parts of one before it; each with `more` is held as the text it
   * came as, and the last lands them all (`#landSeed`). So every read and
   * live query before the last answers the replica as it was, and a stream
   * that ends before it leaves that as it was: its parts go, and the stream,
   * opened again, seeds again from its start. The page holds them, not the
   * module: the module's memory is the replica's and never shrinks, and a
   * part written into it would go through `persist`'s journal only to be
   * deleted. The native core's rule (`Sync::seed`), which keeps them in
   * the replica's file.
   */
  async #seedPart(s, data, relayed = false) {
    const head = seedHead(data);
    if (head.part === 0) s.parts = null;
    else if (s.parts?.seq !== head.seq || s.parts.texts.length !== head.part) {
      s.parts = null;
      // Relayed, the leader's stream ended mid-seed: the tab waits for the
      // seed begun again, as the leader does.
      if (relayed) return false;
      throw new FennecError(`part ${head.part} of a seed at ${head.seq} came out of order`);
    }
    if (head.more) {
      (s.parts ??= { seq: head.seq, texts: [] }).texts.push(data);
      return true;
    }
    const texts = s.parts?.texts ?? [];
    s.parts = null;
    texts.push(data);
    return this.#landSeed(s, head.seq, texts, head.msg);
  }

  /**
   * The seed landed: its parts, written over the shape's collection, and
   * what the replica holds of it and the seed does not deleted -- written
   * over rather than cleared first, so a row that stayed keeps its vector's
   * node -- except the rows of writes the server has not answered yet, and
   * of those it answered after the seed was taken, whose copies come later.
   * It lands a part at a time in this task (`#landParts`): JavaScript runs
   * one task at a time, so no read, write or live query of the page comes
   * between its first write and its last. Not in a block: a block holds
   * every write it makes until it lands, and the module's memory, which
   * never shrinks, grew 68.7 -> 168.9 MB for a seed of 300 000 rows so, and
   * 3.8 -> 5.0 MB for one of 5 000 (docs/design/js-client.md#seeds-in-parts).
   * Nothing is awaited from the first write to the last, so a collated
   * field's data, which a statement half way may be refused for, is fetched
   * first for a seed of several parts; one of one part lands in a block,
   * put back whole where it is refused, the chunks it named fetched and the
   * seed landed again -- only those, as a write fetches them.
   */
  async #landSeed(s, seq, texts, last) {
    // Refused before its first write where the memory cannot grow by its
    // text, which a row stored takes as much as or more: a landing that ran
    // out would leave the shape emptied and the memory full of dead rows.
    const bytes = texts.reduce((n, t) => n + t.length, 0);
    if (!roomIn(this.#local, bytes)) {
      throw new FennecError(
        `the seed of \`${s.collection}\` is ${(bytes / 2 ** 20).toFixed(1)} MiB of rows, past what the module's memory can grow to hold: the replica is kept as it was`,
      );
    }
    const whole = s.collated && texts.length === 1;
    if (s.collated && !whole) await this.#local.collation('all');
    for (;;) {
      // What a block changes in memory -- the temporary rows, the undo of
      // each write waiting (`#heard`) -- kept to put back with it: the
      // queue itself is not read again, which holds each write's promise.
      const temps = this.#temps;
      const were = whole ? this.#queue.map((op) => [op, { undo: op.undo, touched: op.touched && new Map([...op.touched].map(([c, ids]) => [c, new Set(ids)])) }]) : [];
      if (whole) for (const a of this.#batch ?? []) were.push([a, { ...a }]);
      const back = () => {
        this.#temps = temps;
        for (const [x, was] of were) Object.assign(x, was);
      };
      let unlisted;
      if (whole) block(this.#local, 0);
      try {
        unlisted = this.#landParts(s, seq, texts, last, whole);
        if (whole) block(this.#local, unlisted === null ? 1 : 2);
      } catch (e) {
        if (whole) {
          block(this.#local, 2);
          back();
        }
        // Without a block, a statement half way refused for collation data
        // left the shape emptied (`#landParts`), never half seeded: a module
        // built without the schema check cannot say which fields are
        // collated (`start`). The data fetched, the seed lands again.
        if (!e.collation || !(await this.#local.collation(...e.collation))) throw e;
        continue;
      }
      if (unlisted !== null) {
        back();
        return this.#refresh(s, unlisted);
      }
      break;
    }
    s.cursor = seq;
    s.history = seedHistory(last);
    s.seeded = true;
    s.unsure ||= !s.first;
    // A listing under way may be from before the seed.
    s.fresh = s.first = s.asked = false;
    this.#afterApply(s, true);
    if (s.merged && !s.toldMerged) {
      s.toldMerged = true;
      this.#told(new FennecError(`${s.merged} of the rows of \`${s.collection}\` are not in the replica: their ids, past 2^53, round to the number of another row's, and it finds its rows by numbers`));
    }
    return true;
  }

  /**
   * A seed landed, a part at a time, each parsed as it lands -- the `last`
   * as it came (`seedHead`) -- and its rows written in chunks (`PUT_ROWS`).
   * Every part is the rows of one statement of the server's, its columns
   * the same, so the first holding rows is the one that may name a field the
   * replica has not got: its name is answered then, nothing written, and
   * null once landed. A replica in a file (`openFile`) holds each statement as it
   * lands, so there the shape's row says a landing is under way (`LANDING`)
   * from the first write to the last, which writes its cursor: a page that
   * ended between them finds it as it opens again and empties the shape
   * before anything reads it (`start`), the rows of writes not yet answered
   * kept, to be seeded again. Elsewhere the writes reach storage after the
   * task, `persist`'s drain one chunk, and the mark would cost a seed of
   * 5 000 rows a write the module had not compiled yet, 1.2 ms of 28. A
   * statement refused half way empties the shape at once, but `inBlock`,
   * which `#landSeed` puts back.
   */
  #landParts(s, seq, texts, last, inBlock) {
    const c = s.collection;
    const held = (this.#local.run(`get ${c} select id`).rows ?? []).map((r) => r.id);
    const came = new Set();
    let sent = 0;
    const mark = !inBlock && kept.has(this.#local);
    let begun = false;
    try {
      for (const [i, text] of texts.entries()) {
        const rows = (i < texts.length - 1 ? JSON.parse(text) : last).rows ?? [];
        if (rows.length === 0) continue;
        const unlisted = this.#unlisted(s, rows);
        if (unlisted !== null) {
          if (!begun) return unlisted;
          throw new FennecError(`a part of the seed of \`${c}\` names a field the parts before it did not`);
        }
        if (!begun && mark) this.#local.run(PUT_SHAPE, [s.row, c, s.fingerprint, LANDING, false]);
        begun = true;
        sent += rows.length;
        for (const r of rows) came.add(r.id);
        this.#reconcile(s, rows);
        const exact = longIn(s.ints, rows);
        this.#writeRows(s, exact ? exactly(text) : rows, exact);
      }
      // The rows of the writes not answered stay, and of one answered after the
      // seed was taken, on the history it was answered on: a server back at an
      // older change has lost it, and numbers its next ones from there.
      const forked = s.seeded && seedHistory(last) !== s.history;
      const stays = (t) => t.op !== 0 || (t.until > seq && !forked);
      const keep = new Set(this.#temps.filter((t) => t.collection === c && stays(t)).map((t) => t.temp));
      for (const a of this.#batch ?? []) for (const [of, , temp] of a.temps) if (of === c) keep.add(temp);
      this.#deleteLocal(c, held.filter((id) => !came.has(id) && !keep.has(id)));
      const dropped = this.#temps.filter((t) => t.collection === c && !stays(t));
      this.#deleteLocal('_sync_temps', dropped.map((t) => t.temp));
      this.#temps = this.#temps.filter((t) => !dropped.includes(t));
      // Every id but the temporary rows kept: a row an unanswered write
      // deleted is not held, so a seed lacking it names it too.
      this.#heard(c, null, keep);
      s.merged = sent - came.size;
      if (!s.first) this.#local.run(PUT_SCHEMA, [s.row, c, s.text, false]);
      this.#local.run(PUT_SHAPE, [s.row, c, s.fingerprint, seq, true]);
      this.#local.run(PUT_HISTORY, [s.row, c, seedHistory(last) ?? '']);
      return null;
    } catch (e) {
      if (begun && !inBlock) this.#emptyShape(s);
      throw e;
    }
  }

  /**
   * The replica's collections as `describe()` tells them, collations named;
   * none from a module built without the schema check, which has no
   * description (`make wasm SCHEMA=0`).
   */
  #described() {
    try {
      return this.#local.describe().collections ?? [];
    } catch {
      return [];
    }
  }

  /**
   * The shape's rows but those of writes not yet answered deleted, and the
   * shape no longer seeded: what a landing cut short leaves to read, rather
   * than half a seed.
   */
  #emptyShape(s) {
    this.#local.run(`del ${s.collection} where id < $1 or id >= $2`, [TEMP_BASE, TEMP_END]);
    Object.assign(s, { cursor: 0, seeded: false });
    this.#local.run(PUT_SHAPE, [s.row, s.collection, s.fingerprint, 0, false]);
  }

  /** A change: the rows that changed as they are now, and the ids that left the shape; its text, `data`, where a number may round an int of theirs. */
  async #applyChange(s, msg) {
    const puts = msg.puts ?? [];
    const unlisted = this.#unlisted(s, puts);
    if (msg.schema || unlisted !== null) return this.#refresh(s, unlisted);
    const dels = msg.dels ?? [];
    const rows = msg.data ? exactly(msg.data) : puts;
    // In one task, so that no answer and no write comes between the rows and
    // their marks: an answer that counted fewer rows put an older one back over
    // the server's, and one the change deleted. The marks first, and again
    // where a row waited for its collation data, a write made meanwhile among
    // them.
    for (;;) {
      try {
        this.#reconcile(s, puts);
        this.#heard(s.collection, [...puts.map((r) => r.id), ...dels]);
        this.#deleteLocal(s.collection, dels);
        this.#writeRows(s, rows, !!msg.data);
        break;
      } catch (e) {
        if (!e.collation || !(await this.#local.collation(...e.collation))) throw e;
      }
    }
    const seq = msg.seq ?? s.cursor;
    this.#dropPassed(s.collection, seq);
    s.cursor = Math.max(seq, s.cursor);
    this.#afterApply(s);
    return true;
  }

  /**
   * The server sent ids of `c`, each as it is now or gone: a change's
   * `ids`, or, for a seed, every id but the temporary rows it `keep`s. What
   * a write it has not answered would put back of them stood before that:
   * refused, the write leaves them as the server sent them (its steps'
   * `kept`), else an insert refused for an id the server holds deleted the
   * server's row the stream had brought. The native core's rule
   * (`Sync::heard`). Each write's ids are read once (`touched`), so a
   * change reaching none of them rewrites nothing; it runs in the task the
   * rows go in, as the native core marks them in the change's own block. A row
   * a write the server took changed here waits for no word more (`#untold`).
   */
  #heard(c, ids, keep) {
    if (ids && this.#last && areRows(ids, this.#last.rows, c)) this.#last = null;
    const told = this.#untold().get(c);
    for (const id of ids ?? told?.keys() ?? []) if (!keep?.has(id)) told?.delete(id);
    for (const op of this.#queue) {
      op.touched ??= touchedIn(JSON.parse(op.undo));
      const mine = op.touched.get(c);
      if (!mine) continue;
      const hit = ids ? ids.filter((id) => mine.delete(id)) : [...mine].filter((id) => !keep.has(id));
      if (!ids) for (const id of hit) mine.delete(id);
      if (!hit.length) continue;
      op.undo = JSON.stringify(keptIn(JSON.parse(op.undo), c, hit));
      this.#keep(op);
    }
    // And a batch being made, whose function awaits something of its own.
    const sent = this.#batch && ids && new Set(ids);
    for (const a of this.#batch ?? []) {
      const steps = [a.undo].flat();
      if (steps[0].c !== c) continue;
      const hit = new Set([...a.ids].filter((id) => (sent ? sent.has(id) : !keep.has(id))));
      if (!hit.size) continue;
      const kept = keptIn(steps, c, [...hit]);
      Object.assign(a, { ids: [...a.ids].filter((id) => !hit.has(id)), undo: a.absent ? kept : kept[0] });
    }
  }

  /**
   * The rows of a write undone, its steps that were run `undone`, are put back
   * as the server holds them, but every write waiting over one of them read it
   * as the undone one left it, which the server never held: refused in turn,
   * it would write that back. So the undo of each gets a step of its own, run
   * last, putting back each such row as it is now, or deleting it where it is
   * gone. Told the next write alone, which then landed, the one after it
   * brought a refused insert's row back for good. A row put back as an earlier
   * undone write left it (`left`) went so to every write waiting then, and
   * the ones since read it so. The native core's rule (`Sync::rebase`).
   */
  #rebase(undone) {
    if (!this.#queue.length && !this.#batch) return;
    const rows = [...firstIn(undone)].map(([c, by]) => [c, [...by].filter(([, { step }]) => !step.left).map(([id]) => id)]).filter(([, ids]) => ids.length);
    if (!rows.length) return;
    const left = (touched) => {
      const steps = [];
      for (const [c, ids] of rows) {
        const both = ids.filter((id) => touched.get(c)?.has(id));
        if (!both.length) continue;
        const { rows: now, text } = this.#held(...from(c).where('id', 'in', both).toFennecQL());
        const here = new Set(now.map((r) => r.id));
        steps.push({ c, del: both.filter((id) => !here.has(id)), put: text, left: true });
      }
      return steps;
    };
    for (const op of this.#queue) {
      op.touched ??= touchedIn(JSON.parse(op.undo));
      const steps = left(op.touched);
      if (!steps.length) continue;
      op.undo = JSON.stringify([...steps, ...JSON.parse(op.undo)]);
      this.#keep(op);
    }
    // A batch being made is told by a statement of no line, before its own.
    this.#batch?.unshift(...left(touchedIn(this.#batch.flatMap((a) => a.undo))).map((undo) => ({ lines: [], undo, ids: idsOf(undo), temps: [], count: 0 })));
  }

  /**
   * When a row from the server carries the key of a pending optimistic row,
   * the one with the temporary id is dropped. The counterpart of TanStack
   * DB's `txid`; here the handle is a **business key**, because the id space
   * belongs to the server and the client cannot know it in advance.
   */
  #reconcile(s, rows) {
    if (!s.key || rows.length === 0) return;
    const c = s.collection;
    if (!this.#temps.some((t) => t.collection === c)) return;
    const drop = [];
    for (const r of rows) {
      const k = r[s.key];
      if (k == null) continue;
      const t = this.#temps.find((x) => x.collection === c && x.key === keyText(k));
      if (t && t.temp !== r.id) drop.push(t);
    }
    this.#dropTemps(c, drop);
  }

  /**
   * The server's rows of `s`'s collection written into the replica: `put`,
   * as the builder's `insert` sends, so a held id is written over -- a row
   * that stayed keeps its vector's node -- in chunks (`PUT_ROWS`). The rows
   * go as one parameter, which the module reads as a body's documents, each
   * value made its field's type as the builder's text has it made
   * (`Database::document_of`), so the same rows land: with no text built
   * and parsed again, a parameter a value, a seed of 100 000 rows of a
   * text, a float and a json field went from its event to `ready()` in
   * 192 ms against the text's 295, of points in 163 against 357. A
   * collection with a vector or bytes field keeps the builder's text,
   * which hands their lists apart as `f32`s (`APART`).
   */
  async #putRows(s, rows, exact) {
    for (const put of this.#puts(s, rows, exact)) await this.#local.query(...put);
  }

  /**
   * `#putRows` in this task, for a block: a statement refused for collation
   * data throws, for the block's owner to fetch it and run the block again.
   */
  #writeRows(s, rows, exact) {
    for (const put of this.#puts(s, rows, exact)) this.#local.run(...put);
  }

  /**
   * The statements that write them, each with its parameters and how they
   * go. `exact`, they are `exactly`'s, an id past 2^53 every digit of its
   * number, as a delete of it writes one.
   */
  *#puts(s, rows, exact) {
    const c = ident(s.collection, 'collection');
    for (let i = 0; i < rows.length; i += PUT_ROWS) {
      let chunk = rows.slice(i, i + PUT_ROWS);
      if (exact) chunk = chunk.map((r) => (r.id >= 2 ** 53 ? { ...r, id: `\ud800${writtenId(r.id)}` } : r));
      yield s.apart ? [...from(c).toInsert(chunk), exact ? EXACT : undefined] : [`put ${c} $1`, [chunk], exact ? EXACT : PARSED];
    }
  }

  /**
   * The cursor kept beside the rows it stands for: in their block where
   * `saved`, as `#create` left it where one made again awaits its seed.
   */
  #afterApply(s, saved = false) {
    if (!saved && !s.fresh) this.#local.run(PUT_SHAPE, [s.row, s.collection, s.fingerprint, s.cursor, s.seeded]);
    s.error = null;
    this.#touch();
    this.#persistSoon();
    if (this.#allSeeded) this.#resolveReady();
  }

  get #allSeeded() {
    return [...this.#shapes.values()].every((s) => s.seeded);
  }

  // -------------------------------------------------------------- live

  /**
   * Schedules the next tick; changes arriving back to back collapse into
   * a single run.
   *
   * Frame alignment is **not enough on its own**: `requestAnimationFrame`
   * never runs in a hidden tab. Tied to it alone, a backgrounded tab would
   * keep receiving data while its live queries silently stopped -- the
   * worst kind of silently wrong state. So the two **race**: in a visible
   * tab the frame arrives first and cancels the timer, in a hidden tab the
   * timer takes over.
   */
  #touch() {
    if (this.#scheduled) return;
    const raf = globalThis.requestAnimationFrame;
    const fire = () => {
      if (!this.#scheduled) return;
      clearTimeout(this.#scheduled.timer);
      if (this.#scheduled.frame !== undefined) {
        globalThis.cancelAnimationFrame?.(this.#scheduled.frame);
      }
      this.#scheduled = null;
      this.#pendingTick = this.#lives.tick().finally(() => {
        this.#pendingTick = null;
      });
      // Anyone waiting in `flush()`: the tick has *started*, so from here
      // on it can be awaited through `#pendingTick`.
      for (const f of this.#flushers.splice(0)) f();
    };
    this.#scheduled = {
      timer: setTimeout(fire, TICK_FALLBACK_MS),
      frame: raf ? raf.call(globalThis, fire) : undefined,
    };
    this.#scheduled.timer.unref?.();
  }

  // ------------------------------------------------------------ stream

  async start() {
    // From here its raw FennecQL (`local`) refuses a named statement in
    // the sync's words, as a native binding's `run` on a synced database
    // does; `close` gives the database back.
    replicas.add(this.#local);
    try {
      // A tab with no election takes its key's lock before it reads the
      // store, as it stands, and claims the store; one an election may make
      // leader does so then. With no lock manager each tab claims it, the
      // last one storing there, once those this page closed on it let go,
      // one closed as it waits too (`letGone`): claimed under their
      // persist, their writes were lost.
      if (this.#stores()) {
        if (!this.#locks) {
          await letGone(this.#persistKey);
          this.#holding = true;
          this.#storeAsk = new Promise((r) => (this.#releaseStore = r));
        } else if (this.#single()) await this.#tryStore();
        if (this.#holding) await this.#claimFirst();
      }
      await this.#loadPersist();
      // Whose the replica is, read before anything is written or sent:
      // started under another account's token it is refused as it stands,
      // its unsent writes kept for its own account's next start.
      const kept = keptAccount(this.#local);
      const named = accountOf(this.#token);
      if (kept && named && kept !== named) throw new FennecError(FOREIGN);
      this.#account = kept ?? named;
    } catch (e) {
      this.close();
      throw e;
    }
    for (const text of SYNC_STATE) this.#local.run(text);
    if (this.#account && !keptAccount(this.#local)) this.#local.run(PUT_ACCOUNT, [this.#account]);
    this.#load();
    // A seed of several parts the page ended in the middle of landing: what
    // it wrote of the shape goes before anything reads it -- reads answer
    // none rather than half a seed -- the rows of unanswered writes kept,
    // and the shape is seeded again whole.
    for (const s of this.#shapes.values()) {
      if (!s.cut) continue;
      s.cut = false;
      this.#emptyShape(s);
    }
    const schemas = this.#local.schemas();
    // `schemas` names no collation; the description does.
    const described = schemas.length ? this.#described() : [];
    for (const s of this.#shapes.values()) {
      const schema = schemas.find((x) => x.name === s.collection);
      s.made = !!schema;
      s.fields = new Set(schema?.fields.map((f) => f.name));
      s.apart = apartIn(schema);
      s.ints = intsIn(schema);
      s.collated = collatedIn(described.find((x) => x.name === s.collection));
    }
    this.#flushing = this.#queue.length > 0;
    if (this.#allSeeded) this.#resolveReady();
    // The replica as it was kept: a live query asked before it ran on the
    // empty one.
    this.#lives.stale();
    this.#touch();
    const on = globalThis.addEventListener;
    if (on) {
      this.#listeners = [['online', () => this.setOnline(true)], ['offline', () => this.setOnline(false)]];
      for (const [k, f] of this.#listeners) on.call(globalThis, k, f);
    }
    this.#elect();
    return this;
  }

  /** What the replica kept: each shape's cursor, the queue and the temporary rows. */
  #load() {
    let top = 0;
    for (const r of this.#local.run('get _sync_shapes').rows ?? []) {
      top = Math.max(top, r.id);
      const s = this.#shapes.get(r.collection);
      if (!s) continue;
      s.row = r.id;
      // Another server, filter or projection holds other rows: seeded again.
      if (r.shape === s.fingerprint) {
        s.cursor = r.cursor;
        s.seeded = r.seeded === true;
      }
      if (r.cursor === LANDING) s.cut = true;
    }
    // A row as the collection is made, before the shape has its own.
    for (const r of this.#local.run('get _sync_schema').rows ?? []) {
      top = Math.max(top, r.id);
      const s = this.#shapes.get(r.collection);
      if (s) Object.assign(s, { row: r.id, text: r.made, unsure: !r.sure });
    }
    for (const s of this.#shapes.values()) if (!s.row) s.row = ++top;
    // The history of each cursor kept: its shape's row, the same shape.
    for (const r of this.#local.run('get _sync_history').rows ?? []) {
      const s = [...this.#shapes.values()].find((x) => x.row === r.id);
      if (s) s.history = s.seeded && r.history ? r.history : null;
    }
    this.#queue = (this.#local.run('get _sync_queue').rows ?? []).sort((a, b) => a.id - b.id).map((r) => {
      const steps = JSON.parse(r.undo);
      return { n: r.id, path: r.path, body: r.body, key: r.key, undo: r.undo, counts: countsOf(steps), touched: touchedIn(steps), label: r.label, count: 0, done: null };
    });
    this.#nextN = (this.#queue.at(-1)?.n ?? 0) + 1;
    this.#temps = (this.#local.run('get _sync_temps').rows ?? []).map((r) => ({
      collection: r.collection,
      key: r.key,
      temp: r.id,
      op: r.op,
      until: r.until,
    }));
    this.#nextTemp = Math.max(TEMP_BASE, ...this.#temps.map((t) => t.temp + 1));
    this.#forgetGone();
  }

  /**
   * A temporary row the waiting writes would put back, which no record names
   * and the replica does not hold, is gone: 1.0.0-rc.1 took it away as the
   * server's copy came and told no write waiting over it. Marked as
   * `#dropTemps` marks one, or a write refused, or a row short, brought it back
   * for good. An id from `TEMP_END` on is a server's own. The native core's
   * `forget_gone`.
   */
  #forgetGone() {
    const named = new Set(this.#temps.map((t) => t.temp));
    const gone = new Map();
    for (const op of this.#queue) {
      for (const [c, ids] of op.touched) for (const id of ids) if (id >= TEMP_BASE && id < TEMP_END && !named.has(id)) under(gone, c).add(id);
    }
    for (const [c, ids] of gone) {
      // One a page that ended before it kept the record left here is there.
      const held = this.#local.schemas().some((x) => x.name === c) ? this.#local.run(...from(c).select('id').where('id', 'in', [...ids]).toFennecQL()).rows : [];
      for (const r of held) ids.delete(r.id);
      this.#heard(c, [...ids]);
    }
  }

  /**
   * Multiple tabs: each tab would have its own WASM instance and its own
   * subscription -- N copies, N connections. `navigator.locks` picks a
   * **single leader**; the others take the same batches over
   * `BroadcastChannel` and apply them to their own local copy.
   *
   * Only the leader sends writes. Every tab applies its own at once and
   * keeps it in its queue, as the leader does; a follower hands it to the
   * leader, which keeps it in its own queue -- persisted with its replica --
   * sends it under its key, and tells every tab the answer, which the tab
   * that made the write applies to its copy. A new leader is handed every
   * follower's queue again, and the queue its predecessor persisted; the
   * key makes a write sent twice land once.
   */
  #elect(leading = false) {
    // Tabs of one url, shapes and account share a leader, and no others:
    // another filter or projection holds other rows, and another account's
    // leader would send this tab's writes under its own token and feed it
    // the rows its rules let it read. No token is no one's, the tabs of one
    // `persist` key: they share one replica, which the first token handed
    // to any of them makes every one's account (`#move`).
    const shapes = [...this.#shapes.values()].sort((a, b) => (a.collection < b.collection ? -1 : 1));
    const who = this.#account ?? `\0${this.#persistKey ?? ''}`;
    const of = digestOf(`${shapes.map((s) => s.fingerprint).join('\n')}\n${who}`);
    const name = `fennecdb:${this.#url}:${shapes.map((s) => s.collection).join(',')}:${of}`;
    const gen = ++this.#electGen;
    if (this.#single()) {
      // A single tab (or Node): no leader election needed. One that found
      // its key's lock held takes the store over once it is let go of.
      this.#kick();
      if (this.#stores() && !this.#holding) {
        this.#awaitStore()
          .then(() => this.#unkept || this.#persistSoon())
          .catch((e) => this.#told(e));
      }
      return;
    }
    // A leader that moved leads on till it is elected here or another tab
    // is (`#stepDown`); any other tab follows till it is elected.
    if (!leading) this.#leader = false;
    this.#chan = new BroadcastChannel(name);
    this.#chan.onmessage = (e) => {
      this.#onRelay(e.data).catch((err) => this.#told(err));
    };
    // Ask an existing leader for a seed, so we can work without waiting
    // for our turn at the lock.
    this.#hello();
    this.#kick();
    // Granted to an election this tab has left since, the lock is let go.
    const gone = () => this.#closed || gen !== this.#electGen;
    this.#locks
      .request(name, { mode: 'exclusive' }, async () => {
        if (gone()) return;
        this.#elected = true;
        this.#theirs = null;
        // The store before the lead: the queue the tab before kept is taken
        // over first, its writes sent before this tab's, and one tab writes
        // the key at a time, whatever its shapes or url. A leader that moved
        // here holds it still.
        if (this.#stores() && !this.#releaseStore) {
          const held = await this.#tryStore();
          // Taken for an election left meanwhile: let go of for the next.
          let mine = held && this.#releaseStore;
          if (gone()) return this.#letGoOf(mine);
          if (held) await this.#takeStore();
          else if (await this.#awaitStore()) mine = this.#releaseStore;
          if (gone()) return this.#letGoOf(mine);
        }
        this.#lead();
        // The lock stays with us until the tab closes, or leaves.
        return new Promise((r) => {
          this.#release = r;
        });
      })
      .catch((e) => this.#told(e));
  }

  /**
   * A tab elected as no one's that a token made an account's moves to that
   * account's election, and every tab of its election with it: they share
   * one replica -- one leader sends their writes and feeds their rows, one
   * store keeps them -- which the first token handed to any of them binds,
   * as natively a replica started with none is the first token's
   * (`bound`, which binds a tab no token was handed to). The writes it
   * holds, its own and those other tabs handed it or the store kept, are
   * that account's and go under its token: a tab that handed one and lives
   * hands it to its new leader again, and the key lands it once. It lets go
   * of the lock or its ask for it (`#electGen`, counted again by `#elect`:
   * a lock granted to an election it left asks nothing). A leader leads on -- its streams, its
   * sends, its store -- till it is elected in its account's election, or
   * steps down for a tab elected there before it (`#stepDown`); any other
   * tab follows from here, seeded again by its new leader.
   */
  #move(told) {
    const chan = this.#chan;
    if (!told) chan.postMessage({ t: 'bound', a: this.#account });
    this.#chan = null;
    chan.close();
    this.#release?.();
    this.#release = null;
    this.#elected = false;
    this.#theirs = null;
    const leading = this.#leader;
    if (!leading) this.#follow();
    this.#elect(leading);
    // Asked of a tab elected there, which says so (`leader`, `unkept`); no rows.
    if (leading) this.#chan?.postMessage({ t: 'hello', c: [] });
  }

  /**
   * A leader that moved, told of a tab elected in its new election before
   * it: it stores what it holds, lets go of the store for that tab -- which
   * takes its queue over from it -- ends its streams, and follows.
   */
  #stepDown() {
    this.#persistSoon();
    this.#leader = false;
    for (const s of this.#shapes.values()) this.#cancel(s);
    this.#follow();
    this.#hello();
  }

  /**
   * A tab that follows a leader it did not before: its wait for the store
   * ends, the store it holds is let go of once stored (`#letGo`), its
   * leader's word is its `stored()`'s, and its rows are its leader's seed
   * (`#hello`), its own writes' kept.
   */
  #follow() {
    this.#storeWait?.abort();
    this.#letGo();
    this.#owner = null;
    this.#unkept = null;
    this.#unkeptAgain = false;
    for (const s of this.#shapes.values()) {
      s.moved = s.seeded;
      s.seeded = false;
    }
  }

  /** This tab leads now, the store taken over (`#takeStore`): the others are asked for their queues. */
  #lead() {
    this.#leader = true;
    // A tab that moved and leads before a seed came goes on from its own
    // rows: they and its cursor are the leader's it followed, as a tab
    // that leads after another does.
    for (const s of this.#shapes.values()) {
      if (s.moved) s.seeded = true;
      s.moved = false;
    }
    this.#flushing = this.#queue.length > 0;
    this.#chan.postMessage({ t: 'leader' });
    this.#kick();
    for (const [res, rej] of this.#storing.splice(0)) this.stored().then(res, rej);
  }

  /** Whether the replica is kept in IndexedDB (`persist`), not in a file. */
  #stores() {
    return !!this.#persistKey && !!globalThis.indexedDB && !kept.has(this.#local);
  }

  /** No election: `leader: false`, or no `BroadcastChannel` or lock manager to hold one with. */
  #single() {
    return this.#leaderMode === false || !globalThis.BroadcastChannel || !this.#locks;
  }

  /** The key's lock, held till `#letGo`: as it stands or (`wait`) once free; false where held or closed. */
  #lockStore(wait) {
    return new Promise((got, failed) => {
      // A wait the close ends, or the tab's leaving the election it waits
      // in (`#follow`), holding no place in the lock's queue.
      const stop = wait ? (this.#storeWait = new AbortController()) : null;
      stop?.signal.addEventListener('abort', () => got(false));
      const opts = wait ? { mode: 'exclusive', signal: stop.signal } : { mode: 'exclusive', ifAvailable: true };
      const asked = this.#locks.request(storeLock(this.#persistKey), opts, (lock) => {
        if (lock === null || this.#closed || stop?.signal.aborted) return got(false);
        this.#holding = true;
        // Let go of before by a leader that stepped down: it stores again.
        this.#fenced = false;
        got(true);
        return new Promise((r) => {
          this.#releaseStore = r;
        });
      });
      // Settled once the lock is free again: what `letting` waits on.
      this.#storeAsk = asked;
      asked.catch((e) => (this.#closed || stop?.signal.aborted ? got(false) : failed(e)));
    });
  }

  /** The key's lock as it stands, once every replica of this page that closed has let go of it. */
  async #tryStore() {
    if (letting.has(this.#persistKey)) {
      this.#unkeptBy(this.#elsewhere());
      await letGone(this.#persistKey);
    }
    const held = await this.#lockStore(false);
    if (held) this.#unkeptBy(null);
    return held;
  }

  /** Waits for the key's lock held elsewhere, `unkept` saying so, then takes the store over. */
  async #awaitStore() {
    this.#unkeptBy(this.#elsewhere());
    if (!(await this.#lockStore(true))) return false;
    await this.#takeStore();
    return true;
  }

  /** The key's lock this tab took (`mine`, its release), let go of where it holds it still. */
  #letGoOf(mine) {
    if (mine && mine === this.#releaseStore) this.#letGo();
  }

  /** Why this tab stores nothing, or null; told to the tabs it leads or will (`#theirs`). */
  #unkeptBy(e) {
    this.#unkept = e;
    // A closed tab's channel is closed: posted to, it throws.
    if (this.#elected && !this.#closed) this.#chan?.postMessage({ t: 'unkept', m: e?.message ?? null });
  }

  /** The store claimed before it is read (`claim`); refused, this tab stores nothing there, and tries again at its next persist. */
  async #claimFirst() {
    try {
      this.#owner = await claim(this.#persistKey);
    } catch (e) {
      this.#unkeptAgain = true;
      this.#unkeptBy(new FennecError(`${this.#persistKey} is kept as it is, and this tab stores nothing there: ${e.message}`, { cause: e }));
      this.#told(this.#unkept);
    }
  }

  #elsewhere() {
    return new FennecError(
      `${this.#persistKey} is stored by another replica, in another tab or this one, and this one stores nothing there until it lets go`,
    );
  }

  /**
   * This tab writes the store now, the queue kept there taken over. A store
   * another tab wrote since this one read it gets an image first: a chunk
   * went on from where this tab read it. One that does not restore is kept,
   * this tab storing nothing there (`#unkept`), read again at the next
   * persist where IndexedDB failed the read (`#retake`).
   */
  async #takeStore() {
    const other = sibling(this.#local);
    try {
      // Claimed first: a write of the replica before lands before the read, or not at all.
      this.#owner = await claim(this.#persistKey);
      if (await restore(other, this.#persistKey, { cryptoKey: this.#cryptoKey })) {
        // Another account's, or an account's to a tab no token was handed
        // to: its writes go under no other token, and nothing is stored
        // over them.
        const theirs = keptAccount(other);
        if (theirs && theirs !== this.#account) throw new FennecError(`it is another account's: ${FOREIGN}`);
        for (const r of other.run('get _sync_queue').rows ?? []) this.#adopt(r);
      }
      if (!sameStore(stored.get(other), stored.get(this.#local))) stored.delete(this.#local);
      this.#unkeptBy(null);
    } catch (e) {
      this.#unkeptAgain = unread.has(e);
      this.#unkeptBy(new FennecError(`${this.#persistKey} is kept as it is, and this tab stores nothing there: ${e.message}`, { cause: e }));
      this.#told(this.#unkept);
    } finally {
      other.close();
    }
  }

  /** Another tab's write, kept and sent here: nothing of it to put back in this replica. */
  #adopt(o) {
    if (this.#queue.some((q) => q.key === o.key)) return;
    const op = { n: this.#nextN++, path: o.path, body: o.body, key: o.key, undo: '[]', counts: [], label: o.label, count: 0, done: null, foreign: true };
    this.#keep(op);
    this.#queue.push(op);
    this.#persistSoon();
  }

  /**
   * Asks the leader for the rows of the shapes this tab has a collection for
   * and none of, every 400 ms until they came: it may be downloading them.
   * Nothing where there is none such (`#schemas` asks once there is): the
   * leader posts what is asked to every tab.
   */
  #hello() {
    clearTimeout(this.#asks);
    if (this.#closed || this.#leader) return;
    const c = [...this.#shapes.values()].filter((s) => s.made && (!s.seeded || s.fresh)).map((s) => s.collection);
    if (!c.length) return;
    this.#chan?.postMessage({ t: 'hello', c, at: Date.now() });
    this.#asks = setTimeout(() => this.#hello(), 400);
    this.#asks.unref?.();
  }

  /** Opens `s`'s stream, unless one is open or waits to be, or its collection is to be made first. */
  #connect(s) {
    if (s.stream || s.waiting || s.rebuild || !s.made || this.#paused || this.#offline || this.#closed) return;
    // Its rows were refused: the listing asked for first, answered or not.
    if (s.refused && this.#schemaBusy) return;
    const ctl = new AbortController();
    s.stream = ctl;
    this.#stream(s, ctl).catch((e) => this.#told(e));
  }

  /** Ends `s`'s stream from this side, and the parts of a seed it was sending: opened again, it seeds again. */
  #cancel(s) {
    s.stream?.abort();
    s.stream = null;
    s.connected = s.first = false;
    s.parts = null;
  }

  async #stream(s, ctl) {
    let reason = 'the server closed it';
    // A refusal to open: its status, and the tenant's quota and the wait it
    // names -- a 429 of the `streams` quota is waited out by its
    // `retry_after`, since asked again sooner it is only refused again.
    let refusal = { status: 0, quota: null, retryMs: 0 };
    let roomless = false;
    let rows = false;
    let failed = null;
    const carried = this.#carried();
    const ms = this.#bounds.stream;
    const c = bounded(ctl.signal, ms);
    try {
      const headers = this.#headers();
      if (s.seeded && !s.fresh && s.history) headers['fennec-history'] = s.history;
      const res = await this.#fetch(this.#streamUrl(s), { headers, signal: c.signal });
      if (s.stream !== ctl) return;
      this.#answered(res.status, carried);
      if (res.status === 401) {
        // Read for its code -- a token past its `exp` is refused at the open
        // too -- before the stream is cancelled: the abort throws the body
        // away, and a fetch read after it is told nothing. Past the figure
        // it is no answer, as the native core's: no token asked for it.
        const text = await textOf(res, c, ms, ANSWER_MOST).catch((e) => {
          if (e?.message === ANSWER_PAST) throw e;
          return '';
        });
        if (s.stream !== ctl) return;
        this.#cancel(s);
        // Opened with a token since replaced, it opens again with that one.
        return this.#tokenRefused(said(text).code, carried) || this.#kick();
      }
      if (!res.ok || !res.body) {
        // Past the figure, ended naming it as the native core's.
        const text = await textOf(res, c, ms, ANSWER_MOST).catch((e) => {
          if (e?.message === ANSWER_PAST) throw e;
          return '';
        });
        refusal = { status: res.status, ...said(text) };
        const e = new FennecError(`could not open the subscription to \`${s.collection}\`: ${why(res.status, text)}`);
        throw Object.assign(e, { status: refusal.status }, refusal.quota && { quota: refusal.quota });
      }
      s.connected = true;
      s.error = null;
      // The count starts again once the stream stays open, not at its
      // head: `PROVED_MS`, the native core's too.
      if (s.attempt) {
        const t = setTimeout(() => {
          if (s.stream === ctl) s.attempt = 0;
        }, PROVED_MS);
        t.unref?.();
      }
      this.#clearConnectionFault();
      for await (const ev of sseEvents(paced(res, c, ms))) {
        if (s.stream !== ctl) return;
        // The server ends a stream at its token's `exp` with a 401 and
        // `token_expired`: a fresh token is wanted before it opens again,
        // as for a request. One opened with a token since replaced opens
        // again with that one, the provider asked nothing.
        if (ev.name === 'error' && /"status":\s*401\b/.test(ev.data)) {
          this.#cancel(s);
          return this.#tokenRefused(said(ev.data).code, carried) || this.#kick();
        }
        // The wait an error names -- past a bucket home's lease, as the
        // 503 its open would meet does -- never sooner.
        if (ev.name === 'error') refusal = { ...refusal, retryMs: said(ev.data).retryMs };
        rows = ev.name !== 'error';
        await this.#onEvent(s, ev);
        rows = false;
      }
    } catch (e) {
      if (s.stream !== ctl) return;
      reason = String((c.late ?? e)?.message ?? e);
      roomless = pastMemory(e);
      // Of another schema than the listing's, maybe: refused at every
      // backoff for good, were it not asked for first.
      if (rows && !roomless) s.refused = s.unsure = true;
      s.error = e;
      failed = e;
    } finally {
      // The clock alone: `#cancel`'s abort still ends the request.
      c.end(true);
    }
    if (s.stream !== ctl) return;
    this.#cancel(s);
    this.#setFault(`the subscription to \`${s.collection}\` ended: ${reason}`, refusal.status, true, refusal.quota);
    // Waiting for a token, nothing is sent: the token opens it again, as it
    // does the stream a 401 ended, and a backoff begun now would hold it
    // back past the token (the native core's `retry_stream`). One past the
    // module's memory, refused however long it waited, opens again at
    // `setOnline(true)`.
    if (!this.#paused) {
      if (roomless) s.waiting = true;
      else this.#retry(s, refusal.retryMs);
    }
    // Told once cancelled and its retry asked for: a throwing `onError`
    // left the shape's stream set, never opened again.
    if (failed) this.#told(failed);
  }

  /** A stream's event; a name it does not know, a later server's, is passed by. */
  async #onEvent(s, ev) {
    if (ev.name === 'seed') {
      if (await this.#seedPart(s, ev.data)) this.#relay({ t: 'seed', c: s.collection, data: ev.data });
      if (this.#unsure) this.#kick();
    } else if (ev.name === 'change') {
      const msg = ev.data ? JSON.parse(ev.data) : {};
      if (longIn(s.ints, msg.puts)) msg.data = ev.data;
      if (s.seeded && (await this.#applyChange(s, msg))) this.#relay({ t: 'change', c: s.collection, ...msg });
    } else if (ev.name === 'error') {
      let msg = {};
      try {
        msg = JSON.parse(ev.data) ?? {};
      } catch {
        // an error that is not JSON
      }
      throw new FennecError(msg.error ?? 'subscription error');
    }
  }

  #streamUrl(s) {
    const p = new URLSearchParams();
    for (const [k, v] of s.params) p.append(k, v);
    if (s.select) p.set('select', s.select.join(','));
    // Seeded once, it goes on from where it stopped: the server seeds it
    // again itself when the cursor is past its ring, or on no history it
    // holds -- the one named in `#headers`, as the seed named it.
    if (s.seeded && !s.fresh) p.set('since', String(s.cursor));
    const qs = p.toString();
    return `${this.#url}/${encodeURIComponent(s.collection)}/changes${qs ? `?${qs}` : ''}`;
  }

  #headers() {
    const h = { accept: 'text/event-stream' };
    if (this.#token) h.authorization = `Bearer ${this.#token}`;
    return h;
  }

  // -------------------------------------------------------------- tabs

  /** The elected leader's alone: one that moved and is not elected yet feeds no tab, its answers given again. */
  #relay(msg) {
    if (this.#chan && this.#leader && this.#elected) this.#chan.postMessage(msg);
  }

  async #onRelay(msg) {
    // A tab of this no one's election was handed a token: this one is its account's too (`#move`).
    if (msg.t === 'bound') {
      if (!this.#account) this.#bind(msg.a, true);
      return;
    }
    // A leader that moved hears only of a tab elected here before it, for which it steps down.
    if (this.#leader && !this.#elected) {
      if (msg.t !== 'leader' && msg.t !== 'unkept') return;
      this.#stepDown();
    }
    // A tab that joined, or writes, learns why the one elected stores nothing, waiting to lead or leading.
    if ((msg.t === 'hello' || msg.t === 'op') && this.#elected && this.#unkept) this.#unkeptBy(this.#unkept);
    if (msg.t === 'unkept') {
      this.#theirs = msg.m && `the tab elected to lead stores nothing: ${msg.m}`;
      return;
    }
    if (this.#leader) {
      if (msg.t === 'op') {
        this.#adopt(msg.op);
        this.#kick();
      } else if (msg.t === 'stored') {
        // Posted after the asking tab's ops; tabs share a leader whatever they persist under.
        const tell = (m) => this.#closed || this.#chan?.postMessage({ t: 'kept', id: msg.id, m });
        const none = `the tab elected to lead stored nothing under ${msg.k}`;
        if (!this.#stores() || msg.k !== this.#persistKey) tell(none);
        else this.stored().then(() => tell(), (e) => tell(e?.message || none));
      } else if (msg.t === 'hello') {
        // Hand the new tab what we have, its own rows not among it: a
        // temporary id is this replica's alone. A server's go on past them
        // (`TEMP_END`): read up to them, a second tab over ids made by the
        // clock held none of the rows till each changed.
        // In parts as a stream's seed comes, read in this task so they are
        // one moment; then the parts of a seed it is being sent, which the
        // new tab takes the rest of as they come. Of the shapes it names,
        // where it does: a tab of an earlier release gets them all.
        const named = [...this.#shapes.values()].filter((s) => !msg.c || msg.c.includes(s.collection));
        // Asked before a shape's rows were last handed out, to every tab: they
        // are on their way. Each answered of the asks that came while the queue
        // was undone for the first, 1 000 writes of 200 rows stood this tab
        // still for 16 s. Not by a clock set back since.
        const told = (s) => msg.at < s.handed && s.handed <= Date.now();
        if (named.length && named.every(told)) return;
        const mine = named.filter((s) => s.seeded && !told(s));
        const send = () => {
          for (const s of mine) {
            const get = `get ${s.collection} where id > $1 and (id < $2 or id >= $3) limit $4`;
            for (let part = 0, after = -1; ; part++) {
              const { rows, text } = this.#held(get, [after, TEMP_BASE, TEMP_END, HELLO_ROWS]);
              const more = rows.length === HELLO_ROWS;
              const head = JSON.stringify({ seq: s.cursor, ...(part && { part }) }).slice(0, -1);
              const tail = more ? ',"more":true' : s.history ? `,"history":${JSON.stringify(s.history)}` : '';
              this.#chan.postMessage({ t: 'seed', c: s.collection, data: `${head},"rows":${text}${tail}}` });
              if (!more) break;
              after = rows.at(-1).id;
            }
            for (const data of s.parts?.texts ?? []) this.#chan.postMessage({ t: 'seed', c: s.collection, data });
          }
        };
        if (mine.length) this.#asSent(send);
        for (const s of mine) s.handed = Date.now();
        this.#chan.postMessage({ t: 'leader' });
      }
      return;
    }
    if (msg.t === 'leader') {
      for (const op of this.#queue) this.#chan.postMessage({ t: 'op', op: wire(op) });
      if (this.#storing.length) this.#chan.postMessage({ t: 'stored', id: this.#asked, k: this.#persistKey });
      return;
    }
    if (msg.t === 'kept') {
      if (msg.id === this.#asked) this.#kept(msg.m);
      return;
    }
    if (msg.t === 'ans') {
      const op = this.#queue.find((o) => o.key === msg.key);
      if (!op) return;
      if (msg.status < 300) this.#landed(op, msg.seq, msg.body);
      else this.#refused(op, msg.status, msg.message, msg.quota, msg.reason);
      return;
    }
    const s = this.#shapes.get(msg.c);
    if (!s) return;
    // One after another, as the leader's stream brought them: a change that
    // waited for its collation's data was taken in over a newer one of its row,
    // and one that came while a seed waited was lost.
    const taken = s.relayed.then(() => this.#take(s, msg));
    s.relayed = taken.catch(() => {});
    await taken;
  }

  /** What the leader relayed of `s`, taken in, unless this tab leads since: its own stream brings it. */
  async #take(s, msg) {
    if (this.#leader || this.#closed) return;
    if (msg.t === 'schema') {
      const news = [];
      await this.#remake(s, msg.s, news, true);
      return this.#news(news);
    }
    // Rows sent for another tab, before this one has a collection for them:
    // they told `onError` "not found". It asks once it has (`#schemas`).
    if (!s.made) return;
    if (msg.t === 'seed') await this.#seedPart(s, msg.data, true);
    // An incremental diff cannot be applied to an unseeded copy: we would
    // be left with the changed rows only, the rest missing.
    else if (msg.t === 'change' && s.seeded) await this.#applyChange(s, msg);
  }

  // ------------------------------------------------------- persistence

  /**
   * Stores the replica now -- its writes since the last time, a chunk --
   * with the sync's own collections in it: a write is kept the moment it
   * is made. One store at a time, the next gathering what came meanwhile.
   * The leader's alone: the other tabs' copies are fed by it.
   */
  #persistSoon() {
    if (!this.#stores() || !this.#leader || !this.#holding || this.#closed) return;
    if (this.#unkept) {
      this.#retake();
      return;
    }
    if (!this.#owner) return;
    if (this.#persisting) {
      this.#persistAgain = true;
      return;
    }
    const local = this.#local;
    const key = this.#persistKey;
    const owner = this.#owner;
    // Set before the loop runs: one ending at once (`inTurn` throws before
    // it awaits where a restore failed) clears it after, never before.
    let ended;
    this.#persisting = new Promise((r) => (ended = r));
    (async () => {
      let failed = null;
      try {
        // A write made while one is out, the close's among them, is stored
        // after it: closed, until the key's lock is let go of (`#letGo`).
        do {
          this.#persistAgain = false;
          // `persist`, its write refused where another replica claimed the store.
          await inTurn(local, () => persistNow(local, key, this.#cryptoKey, owner), 'persist');
        } while (this.#persistAgain && !this.#fenced);
        if (this.#persistAgain) {
          failed = new FennecError(
            `${key}: what was written since the last persist is not stored: ` +
              `the replica was closed, and let go of the store after ${LET_GO_MS / 1000} s waiting for it`,
          );
        }
      } catch (e) {
        failed = e;
      }
      // Over in the step that last looked for a write waiting: one made
      // after finds none out and starts the next. Cleared a few microtasks
      // on, in a `finally`, a write between was left to a loop that had
      // ended, and a close let go of the store without it, telling nothing
      // (the third review).
      this.#persisting = null;
      ended((this.#unstored = failed));
      if (!failed) return;
      // Claimed by another since, or deleted: this tab stores nothing there.
      if (taken.has(failed) && this.#owner === owner) {
        this.#owner = null;
        this.#unkeptAgain = false;
        this.#unkeptBy(failed);
      }
      this.#told(failed);
    })();
  }

  /**
   * Lets go of the key's lock once the persist out has settled -- it stores
   * what was written before the close -- as one landing after the next tab
   * read the store replaced a record that tab's chunks were sealed after,
   * and it never restored again. Past `LET_GO_MS` it is let go of all the
   * same: that persist's write stores nothing once the next replica claimed
   * the store, and none is started after it.
   */
  #letGo() {
    const release = this.#releaseStore;
    if (!release) return;
    this.#releaseStore = null;
    const key = this.#persistKey;
    const mine = this.#storeAsk.then(
      () => {},
      () => {},
    );
    // And those before it: with no lock manager several hold the key.
    const free = Promise.all([letting.get(key), mine]).then(() => {});
    letting.set(key, free);
    free.then(() => letting.get(key) === free && letting.delete(key));
    let t = null;
    const go = () => {
      if (this.#fenced) return;
      clearTimeout(t);
      this.#fenced = true;
      this.#holding = false;
      release();
    };
    const out = this.#persisting;
    if (!out) return go();
    t = setTimeout(go, LET_GO_MS);
    t.unref?.();
    out.then(go);
  }

  /** The store read again at a persist, where IndexedDB failed the take-over's read. */
  #retake() {
    if (!this.#unkeptAgain || this.#taking) return;
    this.#taking = this.#takeStore().then(() => {
      this.#taking = null;
      if (!this.#unkept) this.#persistSoon();
    });
  }

  /**
   * Restores the previous session's image: the replica, its cursors and the
   * writes it had not sent, which go first. Only a key holding nothing is
   * seeded: a store there that does not restore -- another key or none, a
   * later client's, refused by the module -- stops the start, kept as it
   * stands with its unsent writes, which a seed's first `persist` stored
   * over (js-client.md#sealed-chunks-in-a-chain).
   */
  async #loadPersist() {
    if (!this.#persistKey || !globalThis.indexedDB || kept.has(this.#local)) return;
    try {
      await restore(this.#local, this.#persistKey, { cryptoKey: this.#cryptoKey });
    } catch (e) {
      throw new FennecError(
        `the replica stored under ${this.#persistKey} does not restore (${e.message}): it is kept as it stands, ` +
          'with the writes it has not sent; start again with the cryptoKey it was sealed with, or delete it ' +
          `with unpersist(${JSON.stringify(this.#persistKey)}), those writes with it, to seed anew`,
        { cause: e },
      );
    }
  }
}

/** Whether two databases' `stored` read one store as it stood (`#takeStore`). */
function sameStore(a, b) {
  if (!a || !b) return false;
  if (a.key !== b.key || a.ck !== b.ck || a.gen !== b.gen || a.next !== b.next || a.image !== b.image || a.chunks !== b.chunks) return false;
  if (!a.tag || !b.tag) return a.tag === b.tag;
  return a.tag.length === b.tag.length && a.tag.every((x, i) => x === b.tag[i]);
}

/** A refusal's words: the server's `{"error": ..}`, or what the transport said. */
function why(status, body) {
  try {
    const e = JSON.parse(body)?.error;
    if (e) return e;
  } catch {
    /* not JSON */
  }
  if (status === 0) return body || 'the server could not be reached';
  return `HTTP ${status}: ${String(body).slice(0, 200)}`;
}

/** The ids a step of an undo would delete or write back. */
const idsOf = (step) => [...step.del, ...JSON.parse(step.put).map((r) => r.id)];

/**
 * `steps` with `hit`, ids of `c` the server sent, among the `kept` of those over
 * it. Of several each its own: an insert `if absent` is a step a document, and
 * every id in each ran a page out of memory at 5 000.
 */
function keptIn(steps, c, hit) {
  const sent = steps.filter((s) => s.c === c).length > 1 && new Set(hit);
  return steps.map((s) => {
    const own = s.c !== c ? [] : sent ? idsOf(s).filter((id) => sent.has(id)) : hit;
    return own.length ? { ...s, kept: [...(s.kept ?? []), ...own] } : s;
  });
}

/** What `by` keeps under `c`, an empty `Of` where it kept nothing. */
const under = (by, c, Of = Set) => by.get(c) ?? by.set(c, new Of()).get(c);

/**
 * The rows the steps of an undo would delete or write back, but the `kept`, by
 * collection and id: the first `step` over each, which is run last, and
 * whether it deletes the row, one it `made`.
 */
function firstIn(steps) {
  const by = new Map();
  for (const step of steps) {
    const kept = new Set(step.kept);
    const rows = under(by, step.c, Map);
    idsOf(step).forEach((id, i) => {
      if (!kept.has(id) && !rows.has(id)) rows.set(id, { step, made: i < step.del.length });
    });
  }
  return by;
}

/** The ids of `firstIn`, by collection. */
const touchedIn = (steps) => new Map([...firstIn(steps)].map(([c, rows]) => [c, new Set(rows.keys())]));

/** `s`, a step of an undo, for the rows `run` takes alone: the others it holds are `kept`, as those the server sent since are. */
const stepFor = (s, run) => ({ ...s, kept: [...(s.kept ?? []), ...idsOf(s).filter((id) => !run(id))] });

/** What another tab needs of a write to send it. */
function wire(op) {
  return { path: op.path, body: op.body, key: op.key, label: op.label };
}

/**
 * Puts `row` among its collection's `told` ones (`#untold`), from their `next`
 * to their `last`, where its stream passes its `until`: behind them all, but
 * one whose answer named no change and those of a server since back at an
 * older change.
 */
function lineUp(told, row) {
  row.at = row.until;
  let to = told.next ? told.last : told;
  if (to.at > row.at) for (to = told; to.next.at <= row.at; ) to = to.next;
  row.next = to.next;
  to.next = row;
  if (!row.next) told.last = row;
  return row;
}

/** Whether `ids` are a landed write's `rows`, all of `c`, as it had them. */
function areRows(ids, rows, c) {
  let at = 0;
  for (const [of, its] of rows) for (const id of its) if (of !== c || id !== ids[at++]) return false;
  return at === ids.length;
}

/** The `count` of each step of an undo that keeps one (`#enqueue`). */
function countsOf(steps) {
  return steps.flatMap((s) => (s.count ? [s.count] : []));
}

/** A batch line: each line is exactly a `POST /query` body. */
function ndjson([sql, params], wide) {
  return jsonOf({ query: sql, params }, wide);
}

function normalizeShape(spec, url) {
  // What a shape leaves out lands on the device: a query was read for its
  // collection alone, a `were` passed over, and each synced every row.
  if (isSpec(spec) && !(spec instanceof Query)) only(spec, 'a shape', ['collection', 'where', 'select', 'key']);
  // A table declared in code (`fennecTable`) names its collection too, as
  // the docs write a shape: `{ collection: todos, key: 'key' }`.
  if (!isSpec(spec) || typeof nameOf(spec.collection) !== 'string' || spec instanceof Query) {
    throw new FennecError(`a shape must be \`{ collection, where?, select?, key? }\`${spec instanceof Query ? ', not a query' : ''}`);
  }
  if (spec.select != null && !(Array.isArray(spec.select) && spec.select.length)) {
    throw new FennecError("a shape's `select` is a list of the fields it takes, one at least");
  }
  const collection = ident(nameOf(spec.collection), 'collection');
  if (collection.startsWith('_sync_')) throw new FennecError(`\`${collection}\` is the sync's own collection`);
  const select = spec.select ? [...new Set(['id', ...spec.select.map((c) => ident(c))])] : null;
  const params = shapeParams(spec.where);
  return {
    collection,
    key: spec.key != null ? ident(spec.key) : null,
    select,
    params,
    // The server, the filter and the projection, as the native core writes
    // them: a replica opened with another holds rows it should not.
    fingerprint: `${url}|${params.map(([k, v]) => `${k}=${v}&`).join('')}${select ? `|${select.join(',')}` : ''}`,
    row: 0,
    cursor: 0,
    // The history `cursor` is of, as the last seed named it (`PUT_HISTORY`).
    history: null,
    seeded: false,
    connected: false,
    error: null,
    stream: null,
    waiting: false,
    attempt: 0,
    made: false,
    fields: new Set(),
    // Whether its rows go by the builder's text (`#puts`).
    apart: false,
    // The fields a number may round an int of (`longIn`).
    ints: [],
    // Whether a field compares by a collation, whose data the module may
    // lack (`#landSeed`).
    collated: false,
    rebuild: false,
    fresh: false,
    // What its collection was made of (`PUT_SCHEMA`), '' where an older client made it.
    text: '',
    // Its collection was just made, its stream not dropped since.
    first: false,
    // A seed landed since the listing was looked at (`#unsure`).
    unsure: false,
    // Its stream ended at rows the replica refused, for anything but memory.
    refused: false,
    // It wanted the listing under way as that was asked for.
    asked: false,
    // The comparisons in a row that differed, each second one a wait (`#remake`).
    differed: 0,
    // Why the listing did not make its collection, until one does; the wait
    // of its own it sits out after it, and how many in a row (`#make`).
    unmade: null,
    held: false,
    tries: 0,
    // What its collection was made without, as the app is told it, until it is made whole.
    lacks: null,
    // The rows of its last seed under a number another's id rounds to, and
    // whether the app was told (`#landSeed`).
    merged: 0,
    toldMerged: false,
    // A seed in parts under way: its change and its parts' texts (`#seedPart`).
    parts: null,
    // The last message of its leader's taken in, or on its turn (`#onRelay`).
    relayed: Promise.resolve(),
    // When this tab, leading, last handed its rows to those that asked.
    handed: 0,
    // A landing of parts the page ended half way, found as it opened (`start`).
    cut: false,
  };
}

/**
 * Opens the local replica and starts the subscriptions.
 *
 * - `url`      server root (`fennec-server --http`)
 * - `shapes`   `[{ collection, where?, select?, key? }]`
 * - `local`    an existing `Fennec`; otherwise opened from `wasm`, its
 *              collation data from `collation` (`Fennec.open`). One kept
 *              in a file (`openFile`) keeps the replica, its cursors and
 *              its unsent writes there.
 * - `wasm`     the module the replica is opened with: a URL, its bytes or
 *              a compiled module, `./fennec.wasm` unless given.
 * - `token`    `Authorization: Bearer`; `tokenProvider` an async function
 *              asked for a new one when the server answers 401
 * - `persist`  IndexedDB key: the replica, its cursors and its unsent writes,
 *              one account's -- the key names it, and a replica is never
 *              opened for another: it keeps the account of the first
 *              token it is handed, and refuses another's start or token. A store there that does not restore --
 *              another `cryptoKey`, or none -- refuses the sync, kept as it
 *              stands with its unsent writes; only none stored is seeded
 *              (`unpersist` deletes one). One replica stores a key at a
 *              time, holding its lock; another stores nothing there till
 *              it lets go (`status()`'s `unkept`)
 * - `cryptoKey` an AES-GCM `CryptoKey` the image and its chunks are sealed
 *              with (`persist`)
 * - `onRefused` told of each write the server refused, which was put back
 * - `leader`   `false` turns off multi-tab leader election: each tab sends
 *              its own writes, and one stores `persist`'s key at a time
 * - `locks`    lock manager (defaults to `navigator.locks`; `ifAvailable`
 *              among its options)
 */
export async function sync(opts = {}) {
  if (!opts.url) throw new FennecError('sync(): `url` is required');
  // An app may hand its whole configuration, so other names pass; this one
  // misspelt kept the replica in IndexedDB in the clear.
  const k = !opts.cryptoKey && Object.keys(opts).find((n) => opts[n] && alike(n, 'cryptoKey'));
  if (k) throw new FennecError(`sync takes \`cryptoKey\`, not \`${k}\``);
  const local = opts.local ?? (await Fennec.open(opts.wasm ?? './fennec.wasm', { collation: opts.collation }));
  try {
    const replica = new FennecSync(local, opts);
    // The server owns the schema: the code's is compared with it, never applied.
    await checked(replica.remote, opts, 'follow');
    if (opts.schema) declared.set(replica, opts);
    return await replica.start();
  } catch (e) {
    // Opened here, the database is no one's once the sync is refused.
    if (!opts.local) local.close();
    throw e;
  }
}
