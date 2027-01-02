// fennecdb's query builder, its error and the schema check: what every
// way of reaching a database shares -- the database in the page
// (`fennec.js`), a server over HTTP (`http.js`, and `client.js`, the entry
// that leaves the engine out) and a synced replica.
//
// No dependencies, no build step. `@fennecdb/web` and `@fennecdb/web/client`
// export what a page uses of it; the rest of its exports are for the
// modules beside it.

// How many `lookup` levels one query may chain. The engine refuses a deeper
// one; failing here never sends the query.
const MAX_LOOKUP_DEPTH = 8;

export class FennecError extends Error {}

/**
 * What each database, endpoint and replica was opened with when its code
 * declares its schema (`@fennecdb/web/schema`): the tables, the relations
 * `lookup` names, the migrations.
 */
export const declared = new WeakMap();

/** What stands where an object was meant, in a refusal's words: never the value, which may be a key or a token. */
export function kindOf(v) {
  if (v === undefined || v === null) return String(v);
  const k = typeof v !== 'object' ? typeof v : Array.isArray(v) ? 'list' : v.constructor?.name ?? 'object';
  return `${/^[AEIO]/i.test(k) ? 'an' : 'a'} ${k}`;
}

/** A literal, `Object.create(null)` or what JSON made, of any realm: no class's instance. */
export function plain(v) {
  const proto = Object.getPrototypeOf(v);
  return proto === Object.prototype || proto === null || Object.getPrototypeOf(proto) === null;
}

/** Whether one name is the other with a letter or two left out, whatever their case. */
export function alike(a, b) {
  if (a.length > b.length) [a, b] = [b, a];
  let i = 0;
  for (const c of b.toLowerCase()) if (c === a[i]?.toLowerCase()) i++;
  return i === a.length && b.length - i < 3;
}

/**
 * The options of `what`, held to those it `takes`. JavaScript passes over a
 * name nobody reads, and these decide which rows are written, shown or
 * sealed: `{ ifabsent: true }` wrote over the row it was to keep, `{
 * cryptokey: key }` stored the image in the clear. Refused before anything
 * is read or written, naming what is taken and the one that looks meant, or
 * else where that one is written (`hints`, by name). An option that is
 * `undefined` is not given; what is no object of options holds none that
 * could be read.
 */
export function only(opts, what, takes, hints = {}) {
  if (opts === undefined || opts === null) return {};
  let k;
  if (typeof opts === 'object') {
    // One loop and no array: `FennecHttp.run` asks it of every write.
    for (const n in opts) {
      if (!takes.includes(n) && opts[n] !== undefined && Object.hasOwn(opts, n)) {
        k = n;
        break;
      }
    }
    // A class's instance is one where it holds names of its own: a
    // `CryptoKey` and an `AbortSignal` hold none.
    if (k === undefined && (plain(opts) || Object.keys(opts).length)) return opts;
  }
  if (k === undefined || Array.isArray(opts)) {
    const how = takes.length ? `its options as an object, { ${takes.join(', ')} }` : 'no options';
    throw new FennecError(`${what} takes ${how}, not ${kindOf(opts)}`);
  }
  const meant = takes.find((n) => alike(n, k));
  const list = !takes.length ? 'no options' : `\`${takes.join('`, `').replace(/, (`[^,]*)$/, ' and $1')}\`${takes.length > 1 ? '' : ' alone'}`;
  const hint = Object.hasOwn(hints, k) ? hints[k] : '';
  throw new FennecError(`${what} takes ${list}, not \`${k}\`${meant ? ` -- did you mean \`${meant}\`?` : hint}`);
}

/** An option that is true or false: the text `'false'`, as an environment gives it, is true to JavaScript. */
export function flag(v, what) {
  if (v !== undefined && v !== null && typeof v !== 'boolean') {
    throw new FennecError(`${what} is true or false: ${JSON.stringify(v)}`);
  }
  return v === true;
}

/**
 * The entries of an object of fields: a condition, a shape's filter. One
 * with none of its own is no filter only where it is a plain `{}`. A
 * promise not awaited, a Map and a URLSearchParams show their fields to no
 * one who asks for keys, and read as `{}` they answered every row.
 */
export function fieldsOf(v, what) {
  notText(v);
  const fields = Object.entries(v);
  if (typeof v !== 'object' || Array.isArray(v) || (!fields.length && !plain(v))) {
    throw new FennecError(`expected an object of fields as ${what}, not ${kindOf(v)}${typeof v.then === 'function' ? ': await it first' : ''}`);
  }
  return fields;
}

/**
 * A name an object shows by a symbol, as Sequelize writes `{ [Op.or]: [..]
 * }`, undefined for none: no walk of its fields meets it, and a filter read
 * without it holds for more rows. One its owner hides, as MobX does its own,
 * is not shown.
 */
export function symbolOf(v) {
  for (const k of Object.getOwnPropertySymbols(v)) if (Object.prototype.propertyIsEnumerable.call(v, k)) return k;
}

/**
 * `fieldsOf` a filter, or of a call's arguments, none of them named by a
 * symbol. A document's are not asked: a library marks its own objects so
 * (Immer's `immerable`), and JSON leaves a symbol out.
 */
export function namedIn(v, what) {
  const fields = fieldsOf(v, what);
  const k = symbolOf(v);
  if (k) throw new FennecError(`expected an object of fields as ${what}: ${String(k)} is no field's name`);
  return fields;
}

/** The schema `opts` names; without one, `migrations` and `migrate` are refused, which were handed over and never run. */
export function schemaOf(opts) {
  const k = opts?.migrations?.length ? 'migrations' : opts?.migrate ? 'migrate' : null;
  if (k && !opts.schema) throw new FennecError(`{ ${k} } goes with a schema: { schema, ${k} }`);
  return opts?.schema;
}

/**
 * The code's schema checked against `to` -- the database in the page or
 * the server's -- and applied where `how` says (`apply`; `follow` compares a
 * schema another owns). The schema is FennecQL text, or tables declared in
 * code (`@fennecdb/web/schema`), which write themselves as it: this module
 * imports none of that one. The engine decides; a refusal throws, naming
 * every difference and how to resolve it (`refusals`).
 */
export async function checked(to, opts, how) {
  const s = schemaOf(opts);
  if (!s) return to;
  declared.set(to, opts);
  const fennecql = typeof s === 'string' ? s : Object.values(s).map((t) => t.toFennecQL()).join('\n');
  const description = { format: 1, fennecql, migrations: opts.migrations ?? [] };
  for (;;) {
    let out;
    try {
      out = await to.checkSchema(description, how);
    } catch (e) {
      // A migration comparing text in a collation the module has not been
      // handed: fetched, and the whole run again, none of which landed.
      if (e.collation && (await to.collation?.(...e.collation))) continue;
      throw e;
    }
    if (!out.refusals.length) return to;
    const head =
      how === 'follow'
        ? "the code's schema is not the one the server holds, and the server's is the one that counts"
        : "the database's schema differs from the code's, and nothing was applied";
    // The engine writes a rebuild as a description holds it; here, as the helper that makes one.
    const fix = (f) => f.replace(/\{"rebuild": \{"collection": "([^"]+)", "field": "([^"]+)"\}\} \(rebuild in the SDKs\)/, "rebuild('$1', '$2')");
    const lines = out.refusals.map((r) => `  - ${r.message}\n    ${fix(r.fix)}`);
    throw Object.assign(new FennecError(`${head}:\n${lines.join('\n')}`), { refusals: out.refusals });
  }
}

/** A collection's name, or a table's (`fennecTable`). */
export const nameOf = (n) => (n && typeof n === 'object' ? n.$name : n);

/**
 * A response's rows, with what `facet` counted beside them as `facets`
 * when the query asked for any: the array a page renders and its sidebar,
 * through `rows()`, a live query and `useLiveQuery` alike.
 */
export function rowsOf(res) {
  const rows = res?.rows ?? [];
  if (res?.facets) rows.facets = res.facets;
  return rows;
}

/**
 * A `batch` item as `[text, params]`: a builder query or call, a FennecQL
 * text, or `[text, params]` -- what `FennecHttp.batch` and `Fennec.batch` take.
 */
export function statementOf(item, i) {
  if (item instanceof Query) return item.toFennecQL();
  if (item instanceof Call) return item.toCall();
  if (typeof item === 'string') return [item, []];
  // Two and no more: options given a statement (`{ require: 1 }`) were passed over.
  if (Array.isArray(item) && item.length < 4 && item[2] === undefined && typeof item[0] === 'string' && (item[1] === undefined || Array.isArray(item[1]))) {
    return [item[0], item[1] ?? []];
  }
  throw new FennecError(`batch statement ${i}: a query, a FennecQL text or [text, params]`);
}

// ----------------------------------------------------------- query builder
//
// Why it exists: every interface with conditional filters forced manual
// string concatenation and manual `$n` bookkeeping. The builder produces
// the same FennecQL -- but every leaf value is bound to a parameter, the only
// injection boundary is name validation, and the generated text can be
// inspected with `toFennecQL()`.
//
// The builder is transport independent: `from('docs')` works on its own and
// `bind()` attaches it to any executor (wasm, HTTP, fennec-server).

/**
 * Operator names -- both symbols and words are accepted. No prototype: a
 * name looked up in an object literal found `constructor`, and
 * `where('a', 'constructor', 1)` wrote `Object`'s source into the text.
 */
const OPS = {
  __proto__: null,
  '=': '=', eq: '=',
  '!=': '!=', ne: '!=', neq: '!=',
  '<': '<', lt: '<',
  '<=': '<=', lte: '<=', le: '<=',
  '>': '>', gt: '>',
  '>=': '>=', gte: '>=', ge: '>=',
  // `like` is SQL's pattern, `%` and `_`, as FennecQL reads the word;
  // `contains` finds the text anywhere, whatever the case.
  '~': '~', contains: '~', like: 'like',
  has: 'has',
  in: 'in',
};

// FennecQL identifier: the same rule as the lexer (starts with a Unicode
// letter or `_`, then letters/digits/`_`). Names cannot be parameterised,
// so this is exactly where the injection boundary sits.
const IDENT = /^[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*$/u;
// A field, or a path into a json field: names joined by dots, as the lexer
// reads `meta.source.rank` -- where a query reads, orders or writes a field.
const PATH = /^[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*(\.[\p{Alphabetic}_][\p{Alphabetic}\p{N}_]*)*$/u;

/**
 * The `order` spec of a `lookup`: `'created'`, or `[['created','desc'], ...]`,
 * a pair taking `{ collate }` third as `order()` does. A bare string is one
 * ascending key; anything else is a list of pairs, so there is no reading
 * under which `['a','desc']` could mean two fields.
 */
function orderKeys(spec, columns = false) {
  if (spec === undefined || spec === null) return [];
  const name = (f) => (columns ? column(f).text ?? path(f) : path(f));
  if (typeof spec === 'string') return [{ field: name(spec), asc: true, collate: null }];
  return spec.map((k) => {
    const [field, dir = 'asc', opts = {}] = [k].flat();
    return { field: name(field), asc: direction(dir), collate: collation(opts.collate) };
  });
}

function direction(dir) {
  const d = String(dir).toLowerCase();
  if (d !== 'asc' && d !== 'desc') {
    throw new FennecError(`order direction must be 'asc' or 'desc': ${dir}`);
  }
  return d === 'asc';
}

// The collations the engine knows. The name is spliced into the query text,
// so it is checked against the list rather than against the name pattern.
const COLLATIONS = ['und', 'tr'];

export function collation(name) {
  if (name === undefined || name === null) return null;
  if (!COLLATIONS.includes(name)) {
    throw new FennecError(`unknown collation: ${JSON.stringify(name)}; there are 'und' and 'tr'`);
  }
  return name;
}

// `name collate tr desc`: one key of an `order`, an expression's values
// bound where its text stands.
function sortKey(o, bind) {
  const key = o.node ? value('order', o.node, bind, null) : o.field;
  return `${key}${o.collate ? ` collate ${o.collate}` : ''} ${o.asc ? 'asc' : 'desc'}`;
}

export function ident(name, what = 'field') {
  if (typeof name !== 'string' || !IDENT.test(name)) {
    throw new FennecError(`invalid ${what} name: ${JSON.stringify(name)}`);
  }
  return name;
}

/** A field's name, or a path into a json field: `'meta.lang'`. */
export function path(name) {
  if (typeof name !== 'string' || !PATH.test(name)) {
    throw new FennecError(`invalid field name: ${JSON.stringify(name)}`);
  }
  return name;
}

/**
 * A select-list item: a field, or an aggregate of one spelled as FennecQL
 * spells it -- `count(*)`, `count(distinct user)`, `sum(total)`, `avg(f)`,
 * `min(f)`, `max(f)`, `first(f)`, `last(f)`, a path where a field goes --
 * which answers under that same name.
 */
const NAMES = '[A-Za-z_][A-Za-z0-9_]*(?:\\.[A-Za-z_][A-Za-z0-9_]*)*';
const AGGREGATE = new RegExp(
  `^(count)\\(\\*?\\)$|^count\\(\\s*distinct\\s+(${NAMES})\\s*\\)$|^(sum|avg|min|max|first|last)\\((${NAMES})\\)$`,
  'i',
);
// What makes an expression an aggregate's: a call of one, any the engine has
// (`AGGREGATES`, which fennec.test.js holds this to). Without the last three,
// `first()` over `approx_count_distinct(user)` added the `limit 1` that picks
// the rows folded, and answered 1; and a `group` over one was refused.
const AGGREGATE_CALL = /\b(count|sum|avg|min|max|first|last|approx_count_distinct|hll_accumulate|hll_combine)\s*\(/i;

function column(name) {
  if (name !== null && typeof name === 'object' && name[TEXT] === 'an expr()') {
    return { node: name, aggregate: AGGREGATE_CALL.test(name.sql) };
  }
  const m = typeof name === 'string' ? AGGREGATE.exec(name.trim()) : null;
  if (!m) return { text: path(name), aggregate: false };
  const text = m[1]
    ? 'count(*)'
    : m[2]
      ? `count(distinct ${m[2]})`
      : `${m[3].toLowerCase()}(${m[4]})`;
  return { text, aggregate: true };
}

/** `group`'s keys: a field or a path, a name the list gives, or an expression. */
function keysOf(flat) {
  if (flat.length === 0) throw new FennecError('group takes at least one key');
  return flat.map((k) => (k !== null && typeof k === 'object' && k[TEXT] === 'an expr()'
    ? { node: k }
    : { text: path(k) }));
}

/** A select item or a group key as text, an expression's values bound. */
function columnText(c, bind) {
  if (c.text !== undefined) return c.text;
  const text = value('select', c.node, bind, null);
  return c.node.name ? `${text} as ${c.node.name}` : text;
}

/**
 * A count, a whole number from 0, refused here before anything is sent.
 * `limit`, `offset` and a facet's `top` go as parameters, so a page of any
 * size or place is one text -- one statement a server parses and keeps;
 * `ef`, `candidates`, `k` and a snippet's words are written in, as
 * FennecQL takes them.
 */
export function whole(n, what) {
  if (!Number.isSafeInteger(n) || n < 0) {
    throw new FennecError(`${what} must be a non-negative integer: ${n}`);
  }
  return n;
}

/**
 * `v`, no object, as JSON carries it. `JSON.stringify` writes `null` for a
 * NaN, an infinity, a function and a symbol, or leaves a member out: a null
 * nobody wrote, over the value it was stored on, and in a filter the rows
 * whose field is null -- `del docs where x != $1` was every row. `at` is its
 * place in the list `what` names, a vector's or a hole's, where no `null` is
 * meant.
 */
export function sent(v, what = 'value', at) {
  if (typeof v === 'number' ? v - v === 0 : typeof v === 'string' || typeof v === 'boolean' || v === null) return v;
  return unsent(v, what, at);
}

/**
 * What JSON has no text for: a BigInt, as an app that gave the type a `toJSON`
 * writes one, its rows holding what that wrote, else a number where one holds
 * it, else for `jsonOf`; the rest refused.
 */
function unsent(v, what, at) {
  const place = at === undefined ? '' : `[${at}]`;
  if (typeof v === 'bigint') {
    if (typeof v.toJSON === 'function') return itself(v, what);
    if (Number.isSafeInteger(Number(v))) return Number(v);
    if (BigInt.asIntN(64, v) === v) return v;
    throw new FennecError(`${what}${place} is ${v}, past a 64-bit int, the widest integer fennecdb holds`);
  }
  throw new FennecError(
    `${what}${place} is ${
      typeof v === 'function' ? 'a function -- did you mean to call it?'
        : typeof v === 'symbol' ? 'a symbol, which is no value'
          : `${v}${v === undefined ? '' : ', a number JSON cannot carry'}${place ? '' : " -- did you mean 'null'?"}`
    }`,
  );
}

/**
 * What an object that says how it is written (`toJSON`) writes: dinero.js's
 * money is a literal of functions and that one. Asked once, as
 * `JSON.stringify` asks, and never `null`, which an invalid day of dayjs's
 * writes itself as.
 */
export function itself(v, what = 'value') {
  const x = v.toJSON();
  if (x === null) throw new FennecError(`${what} writes itself as null (toJSON) -- did you mean 'null'?`);
  if (typeof x !== 'object') return sent(x, what);
  if (typeof x.toJSON !== 'function') return x;
  const { toJSON: _, ...rest } = x;
  return rest;
}

/**
 * Coerces a JS value into the shape fennecdb understands, before it reaches
 * JSON. `Float32Array` is the natural type for shipping embeddings, but
 * `JSON.stringify` turns it into an object -- which fennecdb would reject
 * with "a JSON object is not supported as a fennecdb value".
 */
export function normalize(v, what = 'value') {
  if (v === null || typeof v !== 'object') return sent(v, what);
  if (v instanceof Date) return v.toISOString();
  if (ArrayBuffer.isView(v) && !(v instanceof DataView)) {
    const list = Array.from(v);
    for (let i = 0; i < list.length; i++) if (list[i] - list[i] !== 0) list[i] = sent(list[i], what, i);
    return list;
  }
  if (Array.isArray(v)) {
    const out = new Array(v.length);
    for (let i = 0; i < v.length; i++) {
      // A vector's numbers, asked here rather than each by a call; by its
      // place, as `map` passes over a hole, which JSON writes `null`.
      const x = v[i];
      out[i] = typeof x === 'number' && x - x === 0 ? x : x !== null && typeof x === 'object' ? normalize(x, what) : sent(x, what, i);
    }
    return out;
  }
  // A plain object is a json field's value, each member as a value is.
  const proto = Object.getPrototypeOf(v);
  if ((proto === Object.prototype || proto === null) && !v[TEXT]) {
    if (typeof v.toJSON === 'function') return normalize(itself(v, what), what);
    const out = {};
    for (const [k, x] of Object.entries(v)) {
      if (x !== undefined) out[k] = normalize(x, what);
    }
    return out;
  }
  notText(v);
  throw new FennecError(`this object cannot be used as a fennecdb value (${what})`);
}

/**
 * Refuses, where a plain value goes, what is a part of the statement's
 * text: inside a json field `inc(1)` was stored as `{"by":1}`, a condition
 * as its nodes. A param is bound where a whole value stands, never from
 * inside a list or a json value, where it would go as its own object. Every
 * builder refuses each in these words (builder-golden.json).
 */
export function notText(v) {
  const is = v instanceof Param ? 'a param() inside a value' : v[TEXT] && `${v[TEXT]} where a plain value goes`;
  if (is) throw new FennecError(`this object cannot be used as a fennecdb value (${is})`);
}

/**
 * A `/query` body or a `/batch` line, its parameters normalized, each
 * `wide` number noted as they are made: `jsonOf` then walks no body holding
 * none (docs/design/indexes.md#sorted weighs the ways).
 */
export function bodyOf(sql, params) {
  if (!Array.isArray(params)) throw new FennecError(`the parameters are a list, $1 first, not ${kindOf(params)}`);
  const seen = { wide: false };
  const out = new Array(params.length);
  for (let i = 0; i < params.length; i++) out[i] = counted(params[i], seen);
  return jsonOf({ query: sql, params: out }, seen.wide);
}

/**
 * `normalize`'s value, a `wide` number noted in `seen`: a walk of its own,
 * as a note kept by `normalize` cost the module's builder.
 */
function counted(v, seen, what, at) {
  if (typeof v === 'number') {
    // Nearly every number passes on this one comparison, which a NaN and
    // an infinity fail as a `wide` one does.
    if (!(Math.abs(v) < 2 ** 53)) {
      sent(v, what, at);
      if (wide(v)) seen.wide = true;
    }
    return v;
  }
  if (typeof v === 'string') return v;
  if (v === null || typeof v !== 'object') {
    const x = sent(v, what, at);
    if (typeof x === 'bigint') seen.wide = true;
    return x;
  }
  if (Array.isArray(v)) {
    const out = new Array(v.length);
    for (let i = 0; i < v.length; i++) {
      const x = v[i];
      out[i] = typeof x === 'number' && Math.abs(x) < 2 ** 53 ? x : counted(x, seen, what, i);
    }
    return out;
  }
  const proto = Object.getPrototypeOf(v);
  if ((proto === Object.prototype || proto === null) && !v[TEXT]) {
    if (typeof v.toJSON === 'function') return counted(itself(v, what), seen, what);
    const out = {};
    for (const [k, x] of Object.entries(v)) {
      if (x !== undefined) out[k] = counted(x, seen, k);
    }
    return out;
  }
  const out = normalize(v, what);
  return Array.isArray(out) ? counted(out, seen, what) : out;
}

/** 2^53 <= |x| < 2^63, whole: a number whose shortest digits fennecdb reads as another int. */
const wide = (x) => (x = Math.abs(x)) >= 2 ** 53 && x < 2 ** 63;

/**
 * Whether `v`, an array or an object, holds a number from 2^53 on, a `wide`
 * one or one past it, or a BigInt: a loop each, as `some` cost a sync line
 * 12%.
 */
export function holdsWide(v) {
  if (Array.isArray(v)) {
    for (let i = 0; i < v.length; i++) {
      const x = v[i];
      if (typeof x === 'number' ? Math.abs(x) >= 2 ** 53 : typeof x === 'object' ? x !== null && holdsWide(x) : typeof x === 'bigint') return true;
    }
    return false;
  }
  for (const k in v) {
    const x = v[k];
    if (typeof x === 'number' ? Math.abs(x) >= 2 ** 53 : typeof x === 'object' ? x !== null && holdsWide(x) : typeof x === 'bigint') return true;
  }
  return false;
}

const MARK = '\u0000fennec-int:';
const MARKED = /"\\u0000fennec-int:(-?\d+)"/g;

/**
 * `v` as `JSON.stringify` writes it, but a `wide` number or a BigInt as every
 * digit of its int: what a server is sent. `holds` says whether `v` has one;
 * else it is walked, once `JSON.stringify` has refused a cycle. A replacer
 * cannot write a number's text, so it writes a mark the text then loses; a
 * text or a key starting with the mark keeps `JSON.stringify`'s text.
 */
export function jsonOf(v, holds) {
  if (!holds) {
    try {
      const text = JSON.stringify(v);
      if (holds === false || !holdsWide([v])) return text;
    } catch {
      // A BigInt; a cycle throws again.
    }
  }
  let clash = false;
  const marked = JSON.stringify(v, (k, x) => {
    if (k.startsWith(MARK) || (typeof x === 'string' && x.startsWith(MARK))) clash = true;
    return typeof x === 'bigint' || (typeof x === 'number' && wide(x)) ? MARK + BigInt(x) : x;
  });
  return clash ? JSON.stringify(v) : marked.replace(MARKED, '$1');
}

export function isSpec(v) {
  return (
    v !== null &&
    typeof v === 'object' &&
    !Array.isArray(v) &&
    !(v instanceof Date) &&
    !(v instanceof Param) &&
    !ArrayBuffer.isView(v)
  );
}

// ------------------------------------------------- one value in two places

/**
 * What `param()` makes: a value bound once, whichever places it is used in.
 * Each use writes the same `$n`, where the same value given twice is two
 * parameters -- `balance - $1 ... balance >= $1`, the amount taken and the
 * amount checked one value, never two a caller could let drift apart.
 */
export class Param {
  constructor(value) {
    if (value === undefined) throw new FennecError("param() takes a value -- did you mean 'null'?");
    if (value instanceof Param) throw new FennecError('param() takes a value, not another param()');
    this.value = value;
    Object.freeze(this);
  }
}

/**
 * `param(value)`: one parameter, used wherever a value goes -- a filter, a
 * document, `expr()`, `raw()`, `distance()`, `near`, `match` -- and bound
 * once, at its first place in the text:
 *
 *   const amount = param(300);
 *   from('accounts').where({ name: 'ada', balance: { gte: amount } })
 *     .toUpdate({ balance: expr('balance - ?', amount) }, { require: 1 })
 *   // ['set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1',
 *   //  [300, 'ada']]
 */
export function param(value) {
  return new Param(value);
}

// A value as the builder checks it: a param's own.
const valueOf = (v) => (v instanceof Param ? v.value : v);

// ---------------------------------------------------------- condition tree

// What `or`, `and`, `not` and `raw` make carries this mark, as what `inc` and
// `expr` make does, which no object written by hand can: told apart by its `t`
// alone, `where({ t: 'or' })` -- a field called `t` -- was taken for a node
// and failed with a TypeError. It says what the object is, in `notText`'s words.
const TEXT = Symbol('fennec.text');

function marked(node) {
  node[TEXT] = 'a condition';
  return node;
}

/** `or(a, b)` / `or([a, b])` -- joins conditions with `or`. */
export function or(...conds) {
  const items = conds.flat().map(toCond);
  // Of nothing, `or` is false: left out as an empty condition is, the list
  // of teams of a user who has none answered every row.
  if (!items.length) throw new FennecError('`or` takes at least one condition');
  return marked({ t: 'or', items });
}

/** `and(a, b)` -- `where` already ands; this is only needed inside `or`. */
export function and(...conds) {
  return marked({ t: 'and', items: conds.flat().map(toCond) });
}

/** `not(condition)`: one, since `not(a, b)` read as `not(a)` took b's rows. `conds.map(not)` hands it a place beside. */
export function not(cond, other) {
  if (other !== undefined && typeof other !== 'number') {
    throw new FennecError('`not` takes one condition: not(or(a, b)), or not(and(a, b))');
  }
  return marked({ t: 'not', item: toCond(cond) });
}

/**
 * Escape hatch: everything the builder cannot express (function calls).
 * `?` placeholders are bound to parameters in order.
 *
 *   .where(raw('cosine(embed, ?) > ?', vec, 0.5))
 *
 * Every `?` in the fragment counts as a placeholder: if you need a literal
 * one, bind it as a parameter too (`raw('title ~ ?', "?")`), do not quote it.
 * It is one condition, in parentheses beside another, and never a clause.
 * The text is trusted FennecQL, as `expr`'s is: never a value from a user.
 */
export function raw(sql, ...params) {
  if (typeof sql !== 'string') throw new FennecError('raw() expects text');
  return marked({ t: 'raw', sql, params });
}

// A `raw`'s or an `expr`'s text, a comment at its end closed with its line:
// over what the builder writes after it, it took an update's `require`, and
// the parenthesis a `raw` stands in.
const ended = (text) => (/--|#/.test(text) ? `${text}\n` : text);

// ------------------------------------------------------- values that compute

// What `inc` and `expr` make: a value worked out over the row a `set`
// writes, rendered as FennecQL with its values as parameters. Marked as a
// condition node is, so a json field's object value is never taken for one.

/**
 * What `expr()`, `bucket()`, `countDistinct()`, `first()` and `last()`
 * make: an expression, which `as` names as a column of a select list --
 * `bucket('at', '1m').as('minute')`, `expr('px * qty').as('notional')`.
 */
class Computed {
  constructor(sql, params, name) {
    this[TEXT] = 'an expr()';
    this.sql = sql;
    this.params = params;
    if (name !== undefined) this.name = name;
  }

  /** The name the column answers under: `select ... as <name>`. */
  as(name) {
    return new Computed(this.sql, this.params, ident(name, 'column'));
  }
}

/**
 * `{ n: inc(1) }` in an update: the field plus `by`, counting from 0 where
 * it is null -- `n: coalesce(n, 0) + $1` -- worked out under the server's
 * write lock, so increments from many clients all land.
 */
export function inc(by = 1) {
  if (typeof by !== 'bigint' && !Number.isFinite(by)) {
    throw new FennecError(`inc() takes a number: ${JSON.stringify(by)}`);
  }
  return { [TEXT]: 'an inc()', by };
}

/**
 * A value as a FennecQL expression over the row it is written into, `?`s
 * bound to the parameters in order: `{ at: expr('now()') }`,
 * `{ total: expr('price * ?', 1.2) }`, `{ entry: expr('? + ":dr"', ref) }`
 * (`+` joins two texts, and only two texts).
 *
 * The text is trusted FennecQL, written into the statement as it is: the
 * code's own, never a value from a user, which goes in as a `?`'s
 * parameter. Names and this text are where an injection would get through.
 */
export function expr(sql, ...params) {
  if (typeof sql !== 'string') throw new FennecError('expr() expects text');
  return new Computed(sql, params);
}

// `15m`, `1h`, `1d`, `1w`, `3mo`, `1y`: what `bucket` takes, written into
// the text as a literal, since it is a part of the statement's shape.
const INTERVAL = /^[1-9][0-9]*(ms|s|m|h|d|w|mo|y)$/;

/**
 * `bucket(field, interval [, zone])`: the start of the interval a timestamp
 * falls in -- `'15m'`, `'1h'`, `'1d'`, `'1w'` (from a Monday), `'1mo'`,
 * `'1y'`, in UTC -- for a select list or a group:
 *
 *   from('ticks').select(bucket('at', '1m').as('minute'), 'count(*)').group('minute')
 *
 * Given a zone -- an IANA name, `'Europe/Istanbul'`, or an offset,
 * `'+03:00'` -- by its clock: a day from local midnight, 23 or 25 hours
 * where it changes to or from daylight time. It goes as a parameter, so a
 * page passes its own: `Intl.DateTimeFormat().resolvedOptions().timeZone`.
 */
export function bucket(field, interval, zone) {
  if (typeof interval !== 'string' || !INTERVAL.test(interval)) {
    throw new FennecError(
      `bucket() takes an interval such as '15m', '1h', '1d', '1w' or '1mo': ${JSON.stringify(interval)}`,
    );
  }
  if (zone === undefined) return new Computed(`bucket(${path(field)}, ${interval})`, []);
  if (typeof zone !== 'string' || zone === '') {
    throw new FennecError(`bucket() takes a zone's name, such as 'Europe/Istanbul', or an offset, such as '+03:00': ${JSON.stringify(zone)}`);
  }
  return new Computed(`bucket(${path(field)}, ${interval}, ?)`, [zone]);
}

/**
 * `distance(field, point)`: the metres from a point to the row's, for a
 * select list -- `distance('loc', [13.4, 52.5]).as('m')`, what Redis's
 * `GEOSEARCH ... WITHDIST` answers with.
 */
export function distance(field, point) {
  return new Computed(`distance(${path(field)}, ?)`, [point]);
}

/** `count(distinct field)`: how many distinct values the rows hold. */
export function countDistinct(field) {
  return new Computed(`count(distinct ${path(field)})`, []);
}

/**
 * `first(field)`, or `first(field by key)`: the value of the row least by
 * `key` -- by the order the rows were written without one -- that has a
 * value; a bar's open is `first('px', 'at')`.
 */
export function first(field, by) {
  return pick('first', field, by);
}

/** `last(field [by key])`: as `first`, the row greatest by `key`. */
export function last(field, by) {
  return pick('last', field, by);
}

function pick(fn, field, by) {
  return new Computed(`${fn}(${path(field)}${by === undefined ? '' : ` by ${path(by)}`})`, []);
}

/** A document's value: `inc`'s and `expr`'s text, or a parameter. */
function value(k, v, bind, write) {
  const is = v !== null && typeof v === 'object' && v[TEXT];
  if (!is || is === 'a condition') return bind(v, k);
  if (is === 'an inc()') {
    if (write === 'insert') {
      throw new FennecError(`inc() reads the row it changes: use it in update (field: ${k})`);
    }
    return `coalesce(${k}, 0) + ${bind(v.by, k)}`;
  }
  let i = 0;
  const out = v.sql.replace(/\?/g, () => {
    if (i >= v.params.length) {
      throw new FennecError('expr(): more `?` placeholders than parameters');
    }
    return bind(v.params[i++], k);
  });
  if (i !== v.params.length) throw new FennecError('expr(): too many parameters given');
  return ended(out);
}

function toCond(x) {
  if (isSpec(x) && x[TEXT] === 'a condition') return x;
  if (isSpec(x)) return objectCond(x);
  throw new FennecError(`expected an object as a condition: ${JSON.stringify(x)}`);
}

/** `{ year: {gte: 2024}, tags: {has: 'rust'} }` -> an `and` tree */
function objectCond(obj) {
  const items = namedIn(obj, 'a condition').map(([field, spec]) =>
    fieldCond(path(field), spec),
  );
  if (items.length === 0) return { t: 'and', items: [] };
  return items.length === 1 ? items[0] : { t: 'and', items };
}

/** One field's condition: a raw value is equality, an object an operator map. */
function fieldCond(field, spec) {
  if (spec === null) return { t: 'null', field, negated: false };
  if (!isSpec(spec)) return cmp(field, '=', spec);

  const items = [];
  for (const [k, v] of Object.entries(spec)) {
    if (k === 'not') {
      items.push(v === null
        ? { t: 'null', field, negated: true }
        : { t: 'not', item: fieldCond(field, v) });
      continue;
    }
    // A point's: `{ loc: { within: [w, s, e, n] } }` and `{ loc: {
    // distance: { from: [lon, lat], lte: 500 } } }`.
    if (k === 'within') {
      items.push({ t: 'within', field, box: v });
      continue;
    }
    if (k === 'distance') {
      items.push(distanceCond(field, v));
      continue;
    }
    const op = OPS[k];
    if (!op) {
      throw new FennecError(`unknown operator \`${k}\` (field: ${field})`);
    }
    items.push(op === 'in' ? inCond(field, v) : cmp(field, op, v));
  }
  const k = symbolOf(spec);
  if (k) throw new FennecError(`unknown operator \`${String(k)}\` (field: ${field})`);
  if (items.length === 0) {
    throw new FennecError(`empty condition object (field: ${field})`);
  }
  return items.length === 1 ? items[0] : { t: 'and', items };
}

/**
 * `{ distance: { from: [lon, lat], lte: 500 } }`: the metres from a point,
 * compared -- `distance(loc, $1) <= $2`, each comparison given its own.
 */
function distanceCond(field, spec) {
  if (!isSpec(spec) || !Array.isArray(valueOf(spec.from))) {
    throw new FennecError(`distance takes { from: [lon, lat], <op>: metres } (field: ${field})`);
  }
  const items = [];
  for (const [k, v] of Object.entries(spec)) {
    if (k === 'from') continue;
    const op = OPS[k];
    if (!op || ['in', 'has', '~', 'like'].includes(op) || typeof valueOf(v) !== 'number') {
      throw new FennecError(`distance compares metres with lt, lte, gt, gte, eq or ne: ${k} (field: ${field})`);
    }
    items.push({ t: 'dist', field, from: spec.from, op, value: v });
  }
  if (items.length === 0) {
    throw new FennecError(`distance needs a comparison, as lte: metres (field: ${field})`);
  }
  return items.length === 1 ? items[0] : { t: 'and', items };
}

function inCond(field, values) {
  // `{ customer: { in: from('customers').select('id').where(...) } }`: the
  // inner query runs once, before the outer one, and its one column is the
  // list -- `customer in (get customers select id where ...)`.
  if (values instanceof Query) return { t: 'sub', field, query: values };
  if (!Array.isArray(values)) {
    throw new FennecError(`\`in\` expects an array (field: ${field})`);
  }
  if (values.length === 0) {
    throw new FennecError(`\`in\` does not accept an empty array (field: ${field})`);
  }
  return { t: 'in', field, values };
}

// `= null` and `is null` find the same rows in FennecQL; SQL's `= null` finds
// none, so the text says the one both read alike.
function cmp(field, op, value) {
  if (value === null) {
    if (op === '=') return { t: 'null', field, negated: false };
    if (op === '!=') return { t: 'null', field, negated: true };
    throw new FennecError(`\`${op}\` cannot be used with null (field: ${field})`);
  }
  return { t: 'cmp', field, op, value };
}

/**
 * Flattens empty and single-child junctions. The parenthesis decision looks
 * at the child count, so pruning has to happen before rendering: `bind` has
 * side effects, and rendering a node twice only to drop one copy would
 * corrupt the parameter list.
 */
function prune(c) {
  if (c.t === 'and' || c.t === 'or') {
    const items = c.items.map(prune).filter(Boolean);
    if (items.length === 0) return null;
    return items.length === 1 ? items[0] : { t: c.t, items };
  }
  if (c.t === 'not') {
    const item = prune(c.item);
    return item ? { t: 'not', item } : null;
  }
  return c;
}

/** Renders the condition tree as FennecQL text; values go through `bind`. */
export function render(c, bind, parent = null) {
  switch (c.t) {
    case 'and':
    case 'or': {
      const s = c.items.map((x) => render(x, bind, c.t)).join(` ${c.t} `);
      // `and` binds tighter than `or`: nesting different kinds needs parens.
      return parent && parent !== c.t ? `(${s})` : s;
    }
    case 'not':
      return `not (${render(c.item, bind, null)})`;
    case 'null':
      return `${c.field} is ${c.negated ? 'not ' : ''}null`;
    case 'in':
      return `${c.field} in [${c.values.map((v) => bind(v, c.field)).join(', ')}]`;
    case 'sub':
      // Its parameters numbered where its text stands, after the outer
      // query's before it.
      return `${c.field} in (${c.query[INNER](bind)})`;
    case 'cmp':
      return `${c.field} ${c.op} ${bind(c.value, c.field)}`;
    case 'within':
      return `within(${c.field}, ${bind(c.box, c.field)})`;
    case 'dist':
      return `distance(${c.field}, ${bind(c.from, c.field)}) ${c.op} ${bind(c.value, c.field)}`;
    case 'raw': {
      let i = 0;
      const out = ended(c.sql.replace(/\?/g, () => {
        if (i >= c.params.length) {
          throw new FennecError('raw(): more `?` placeholders than parameters');
        }
        return bind(c.params[i++], 'raw');
      }));
      if (i !== c.params.length) {
        throw new FennecError('raw(): too many parameters given');
      }
      // Beside another condition it is one of its own: an `or` in it, bare,
      // took the rows the other had left out -- `del docs where owner = $1
      // and x = $2 or x = $3` took anybody's whose x is $3 -- and a clause in
      // it is refused where the parenthesis closes.
      return parent ? `(${out})` : out;
    }
    default:
      throw new FennecError(`unknown condition node \`${c.t}\``);
  }
}

// ------------------------------------------------------------------- query

// What a `Query` renders its text through as the inner query of an `in`.
const INNER = Symbol('inner');

// Where what is handed to `near` or `match` goes: a filter dropped showed
// every owner's rows.
const WHERE = ': a filter is where(...)';
const LIMIT = ': how many rows it answers is limit(n)';
const BESIDE = { filter: WHERE, where: WHERE, k: LIMIT, limit: LIMIT };
const NO_FIELD = "select names the fields it answers, one at least: '*' is every one";

// What a `lookup` and each write take (`only`): an option one gains goes in
// its list here, in `fennec.d.ts` and on its page.
const LOOKUP = ['on', 'parentKey', 'select', 'group', 'where', 'required', 'order', 'limit', 'offset'];
const MADE = ['require', 'reason', 'returning', 'idempotencyKey', 'signal'];
const PUT = ['ifAbsent', ...MADE];
const PICKED = ['all', ...MADE, 'wait'];

/**
 * Immutable query builder: every call returns a new `Query`, so a query
 * body can be shared and branched from safely.
 */
export class Query {
  #s;

  constructor(state) {
    this.#s = { cond: [], order: [], offset: 0, lookups: [], marks: [], facets: [], ...state };
  }

  // Cloned through `this.constructor`: subclasses such as `FennecSync.from()`
  // keep their own behaviour along the chain (`.where(...).update(...)`
  // still goes through the optimistic write path).
  #with(patch) {
    return new this.constructor({ ...this.#s, ...patch });
  }

  /** The query's collection. */
  get collection() {
    return this.#s.collection;
  }

  /**
   * Every collection the query reads -- its own, each `lookup`'s and each
   * inner query's of an `in` -- or `null` when a `raw` fragment may read
   * one more (`in (get ...)` written by hand). A live query runs again
   * when one of them is written.
   */
  get reads() {
    const out = new Set();
    const read = (collection, cond) => {
      out.add(collection);
      return cond.every(function known(c) {
        switch (c.t) {
          case 'and':
          case 'or':
            return c.items.every(known);
          case 'not':
            return known(c.item);
          case 'sub': {
            const inner = c.query.reads;
            inner?.forEach((n) => out.add(n));
            return inner !== null;
          }
          case 'raw':
            return !/\bget\b/i.test(c.sql);
          default:
            return true;
        }
      });
    };
    const { collection, cond, lookups } = this.#s;
    const known = read(collection, cond) && lookups.every((l) => read(l.collection, l.cond));
    return known ? [...out] : null;
  }

  /**
   * Whether `order` or `limit` was given: an update or a delete then picks
   * the rows it writes, which a sync replica leaves to the server.
   */
  get picks() {
    return this.#s.order.length > 0 || this.#s.limit !== undefined;
  }

  /**
   * The opaque context passed in with `bind`. The builder never interprets
   * it, it only carries it along the chain; subclasses keep their state here.
   */
  get context() {
    return this.#s.context;
  }

  /**
   * The same body as a **plain** `Query`, for bypassing a subclass's write
   * behaviour: the optimistic layer has to run the same filter locally and
   * then on the server, and must not call back into itself while doing so.
   */
  plain() {
    return new Query({ ...this.#s });
  }

  /** Binds the query to an executor: a `Fennec` instance or a `(sql, params)` fn. */
  bind(exec) {
    // A read's mark and a write's `{ wait, signal }` go on, as from `from()`.
    const fn = typeof exec === 'function' ? exec : (s, p, o) => (o ? exec.run(s, p, o) : exec.run(s, p));
    return this.#with({ exec: fn });
  }

  /**
   * `select a, b` -- no arguments, or `'*'`, means every field. Aggregates
   * go in the same list, spelled as FennecQL spells them, and answer under
   * that name; an expression -- `expr()`, `bucket()`, `countDistinct()`,
   * `first()`, `last()` -- answers under the name its `as` gives it:
   *
   *   db.from('orders').select('status', 'count(*)', 'sum(total)').group('status')
   *   db.from('ticks').select('sym', expr('sum(px * qty) / sum(qty)').as('vwap')).group('sym')
   */
  select(...cols) {
    const flat = cols.flat();
    // The fields a user may see, none of them, were every one.
    if (cols.length && !flat.length) throw new FennecError(NO_FIELD);
    if (flat.length === 0 || flat.includes('*')) {
      return this.#with({ project: null, aggregate: false });
    }
    const list = flat.map((c) => column(c));
    return this.#with({ project: list, aggregate: list.some((c) => c.aggregate) });
  }

  /**
   * `highlight(field)` in the select list: where the terms `match` found
   * stand in the field's text -- `[start, end]` pairs of UTF-16 offsets, a
   * JavaScript string's own -- or, given `{ pre, post }`, the text with
   * each mark between them. The text is not escaped: a page that renders it
   * as HTML builds it from the offsets, or escapes it first. Answers under
   * `highlight(field)`, after the fields `select` named.
   *
   *   db.from('docs').select('title').highlight('body', { pre: '<mark>', post: '</mark>' })
   *     .match('body', text)
   */
  highlight(field, opts = {}) {
    return this.#mark({ field: ident(field), words: null, ...tags(opts, 'highlight') });
  }

  /**
   * `snippet(field, words)`: the window of `words` words around the densest
   * marks, `{ text, marks }` -- or the marked text, given `{ pre, post }` --
   * with `ellipsis` where it leaves text out. Answers under
   * `snippet(field)`.
   */
  snippet(field, words, opts = {}) {
    const mark = { field: ident(field), words: whole(words, 'snippet words'), ...tags(opts, 'snippet') };
    if (mark.words === 0) throw new FennecError('snippet shows at least one word');
    if (opts.ellipsis !== undefined) mark.ellipsis = text(opts.ellipsis, 'snippet ellipsis');
    return this.#mark(mark);
  }

  #mark(mark) {
    // Each answers under its label, and a row holds a name once.
    const kind = (m) => (m.words === null ? 'highlight' : 'snippet');
    if (this.#s.marks.some((m) => kind(m) === kind(mark) && m.field === mark.field)) {
      throw new FennecError(`${kind(mark)}(${mark.field}) is asked twice`);
    }
    return this.#with({ marks: [...this.#s.marks, mark] });
  }

  /**
   * `facet field [top N]`: each value the field holds over every row the
   * query matches -- not only the page -- and how many rows hold it, most
   * first; `top` keeps the commonest. A list counts once a row for each
   * value. The counts come back beside the rows: `run()`'s `facets`, and
   * `rows().facets`.
   *
   *   db.from('products').match('title', 'phone').where('price', '<', 500)
   *     .facet('brand', { top: 10 }).facet('color').limit(20)
   *
   * `{ ranges: [0, 2500, 5000] }` counts the rows whose number falls in
   * each range -- from a bound, included, to the next, excluded -- every
   * range in order, `value` its `[from, to]`. `{ disjunctive: true }`
   * counts over the rows the query selects with the filter's own
   * conditions on the field left out, so a brand chosen still lists the
   * other brands to add.
   */
  facet(field, opts = {}) {
    const f = { field: path(field), top: opts.top === undefined ? null : whole(opts.top, 'facet top') };
    if (f.top === 0) throw new FennecError(`facet ${f.field} top 0 answers nothing`);
    if (this.#s.facets.some((g) => g.field === f.field)) {
      throw new FennecError(`facet ${f.field} is asked twice`);
    }
    if (opts.ranges !== undefined) {
      const r = opts.ranges;
      // The engine's rule, refused before anything is sent.
      if (
        f.top !== null ||
        !Array.isArray(r) ||
        r.length < 2 ||
        r.some((b, i) => typeof b !== 'number' || !Number.isFinite(b) || (i > 0 && !(b > r[i - 1])))
      ) {
        throw new FennecError(
          `facet ${f.field} ranges takes 2 to 10 001 numbers, each above the one before, and no top: every range answers, in order`,
        );
      }
      f.ranges = r.map(String);
    }
    if (opts.disjunctive !== undefined && typeof opts.disjunctive !== 'boolean') {
      throw new FennecError(`facet ${f.field} disjunctive is true or false`);
    }
    f.disjunctive = opts.disjunctive === true;
    return this.#with({ facets: [...this.#s.facets, f] });
  }

  /**
   * `group a, b` -- one row per distinct set of the keys' values, for a
   * select list that aggregates. A key is a field or a path, a name the
   * list gives a column with `as`, or an expression: `bucket('at', '1h')`.
   */
  group(...keys) {
    return this.#with({ group: keysOf(keys.flat()) });
  }

  /**
   * `where(field, op, value)` | `where(field, value)` | `where(object)`
   * Successive calls are joined with `and`.
   */
  where(...args) {
    return this.#with({ cond: [...this.#s.cond, condOf(args)] });
  }

  /** Joins everything conditioned so far to a new condition with `or`. */
  orWhere(...args) {
    const right = condOf(args);
    const left = this.#s.cond;
    if (left.length === 0) return this.#with({ cond: [right] });
    return this.#with({
      cond: [{ t: 'or', items: [{ t: 'and', items: left }, right] }],
    });
  }

  /** `near field $n [ef N] [exact]` */
  near(field, vector, opts) {
    opts = only(opts, 'near', ['ef', 'exact'], BESIDE);
    return this.#with({
      // `fuse` writes its two searches in the order they were first
      // called: `match` first where it came while no `near` was there.
      matchFirst: this.#s.match === undefined ? false : this.#s.matchFirst,
      near: {
        field: ident(field),
        vector,
        ef: opts.ef === undefined ? null : whole(opts.ef, 'ef'),
        exact: flag(opts.exact, 'exact'),
      },
    });
  }

  /**
   * `match field $n [fuzzy [N]] [prefix]` -- BM25 over a `@text` index.
   * `fuzzy: true` (`fuzzy`, 2 edits) matches each word within the edits
   * its length allows (none under 5 characters, one up to 8, two from 9),
   * `fuzzy: 1` one at most; `prefix: true` matches the last word as the start of a
   * word too, as a search box is typed into.
   *
   *   db.from('products').match('title', input, { fuzzy: true, prefix: true }).limit(10)
   */
  match(field, query, opts) {
    const { fuzzy = false, prefix } = only(opts, 'match', ['fuzzy', 'prefix'], BESIDE);
    if (fuzzy !== true && fuzzy !== false && !(Number.isInteger(fuzzy) && fuzzy >= 0 && fuzzy <= 2)) {
      throw new FennecError(`fuzzy is true, false or 0 to 2 edits: ${fuzzy}`);
    }
    return this.#with({
      matchFirst: this.#s.near === undefined ? true : this.#s.matchFirst,
      match: { field: ident(field), query, fuzzy, prefix: flag(prefix, 'prefix') },
    });
  }

  /**
   * `fuse [k N] [candidates N]` -- with both `match` and `near`, ranks by
   * both: each side takes its own candidates and a document scores
   * `1 / (k + rank)` from each list it is on. The two are written in the
   * order they were called: `.match(...).near(...)` is `match ... near ...`.
   *
   *   db.from('docs').match('body', text).near('embed', vector).fuse().limit(10)
   */
  fuse(opts = {}) {
    return this.#with({
      fuse: {
        k: opts.k === undefined ? null : whole(opts.k, 'k'),
        candidates:
          opts.candidates === undefined ? null : whole(opts.candidates, 'candidates'),
      },
    });
  }

  /**
   * `rerank field $n [candidates N]` -- reorders what `match` found by exact
   * vector distance. Needs a `match`; it does not need an `@hnsw` index,
   * because the vectors are read straight out of the store.
   */
  rerank(field, vector, opts = {}) {
    return this.#with({
      rerank: {
        field: ident(field),
        vector,
        candidates:
          opts.candidates === undefined
            ? null
            : whole(opts.candidates, 'candidates'),
      },
    });
  }

  /**
   * `lookup name on child [= parent] ...` -- the children of each row,
   * attached to it.
   *
   * Everything in `opts` binds to the looked-up collection, which is what
   * the clause's position means in FennecQL. `limit` in particular counts
   * children **per parent**, not rows in the page: asking twenty products
   * for three reviews each is one query, and no join expresses it.
   *
   *   db.from('products').limit(20)
   *     .lookup('reviews', { on: 'product_id', limit: 3,
   *                          order: [['created', 'desc']] })
   *
   * `on` names the child's field; the parent's key is `id` unless
   * `parentKey` says otherwise. `order` takes `[field, dir]` pairs, or a
   * bare field name for one ascending key.
   *
   * A key over several fields names a field of each side for each part,
   * paired in order -- `on (org, order) = (org, id)`, a tenant's order's
   * lines -- which an index over several fields led by the child's answers:
   *
   *   db.from('orders')
   *     .lookup('lines', { on: ['org', 'order'], parentKey: ['org', 'id'],
   *                        order: [['line', 'desc']], limit: 5 })
   *
   * `required: true` drops a parent no child matches -- "products that have
   * a five-star review" rather than "products, with their five-star
   * reviews". It is tested before `limit`, so the page still comes back
   * full.
   *
   * `select` may aggregate, as a query's own list does: each parent's
   * children folded -- one row a parent, or with `group` one a group,
   * ordered and paged a parent at a time. Ungrouped, `order`, `limit` and
   * `offset` pick the children folded:
   *
   *   db.from('couriers')
   *     .lookup('orders', { on: 'courier', order: [['at', 'desc']], limit: 50,
   *                         select: ['count(*)', 'avg(distance)'] })
   *   db.from('shops')
   *     .lookup('lines', { on: 'shop', select: ['product', 'sum(qty)'], group: ['product'],
   *                        order: [['sum(qty)', 'desc']], limit: 3 })
   *
   * A query whose list aggregates hangs a lookup off its groups, keyed by
   * a column: `parentKey` names it.
   *
   *   db.from('orders').select('courier', 'count(*)').group('courier')
   *     .order('count', 'desc').limit(10)
   *     .lookup('couriers', { on: 'user', parentKey: 'courier', select: ['name'] })
   *
   * Call it again to chain: the second call binds to the collection the
   * first one named, the way position scopes it in FennecQL.
   *
   *   db.from('shops')
   *     .lookup('orders', { on: 'shop_id', limit: 3 })
   *     .lookup('lines',  { on: 'order_id', limit: 5 })
   *
   * -- three shops' worth of orders, each with its own lines, in one query
   * instead of one round trip per order. `required` keeps meaning what it
   * means at its own level: on `lines` it drops the *orders* that have
   * none, and the shops stay unless `orders` says `required` as well.
   */
  lookup(name, opts) {
    opts = only(opts, 'lookup', LOOKUP);
    // A relation of `defineRelations` names the key; given `on`, the call does.
    const at = this.#s.lookups.at(-1)?.collection ?? this.#s.collection;
    const rel = !opts.on && this.#s.rel?.[at]?.[name];
    if (rel) [name, opts] = [rel.collection, { ...rel, ...opts }];
    name = nameOf(name);
    if (!opts.on) {
      throw new FennecError('lookup needs `on`: the child field holding the key');
    }
    const select = opts.select === undefined ? null : [opts.select].flat();
    if (select && !select.length) throw new FennecError(NO_FIELD);
    const on = [opts.on].flat().map((f) => ident(f));
    const parent = opts.parentKey === undefined ? [] : [opts.parentKey].flat().map((f) => ident(f));
    if (!on.length) throw new FennecError('lookup needs `on`: the child field holding the key');
    // One child field alone pairs with `id` unless named; several, each
    // with its own.
    if ((on.length > 1 || parent.length) && parent.length !== on.length) {
      throw new FennecError(`lookup pairs ${on.length} child fields with ${parent.length} parent fields`);
    }
    const list = select === null || select.includes('*') ? null : select.map((c) => column(c));
    const aggregate = !!list?.some((c) => c.aggregate);
    const group = opts.group === undefined ? null : keysOf([opts.group].flat());
    // The engine refuses it too; failing here never sends a query.
    if (group && !aggregate) {
      const keys = group.map((k) => k.text ?? k.node.sql).join(', ');
      throw new FennecError(`group ${keys} needs an aggregate in select: 'count(*)'`);
    }
    const level = {
      collection: ident(name, 'collection'),
      on,
      parent,
      // A level selects its children's fields, or aggregates of them.
      project: aggregate ? list : list?.map((c) => {
        if (c.text === undefined) {
          throw new FennecError('a lookup selects its children\'s fields, or aggregates of them');
        }
        return c;
      }) ?? null,
      group,
      cond: opts.where === undefined ? [] : [condOf([opts.where])],
      required: flag(opts.required, 'required'),
      // Over groups a key may name an aggregate of the list.
      order: orderKeys(opts.order, true),
      limit: opts.limit === undefined ? undefined : whole(opts.limit, 'limit'),
      offset: opts.offset === undefined ? 0 : whole(opts.offset, 'offset'),
    };
    return this.#with({ lookups: [...this.#s.lookups, level] });
  }

  /**
   * `order field asc|desc`. Successive calls add keys: when the first key
   * ties, the second decides. A key may be an expression over the row --
   * `order(expr('n * 2'), 'desc')`, `order(distance('pickup', point))` --
   * ties going in id order. `{ collate: 'tr' }` puts text in Turkish order
   * rather than its bytes' -- `ç` after `c`, `ı` before `i`, `Çağla` before
   * `Zeynep` -- which is `collate tr`.
   */
  order(field, dir = 'asc', { collate } = {}) {
    // Over groups a key may be an aggregate of the list, by its name; any
    // key may be an expression over the row, `expr()` or `distance()`.
    const c = column(field);
    if (c.node?.name !== undefined) {
      throw new FennecError(`an order key is an expression or a name: order by ${c.node.name} itself, without as`);
    }
    const key = c.node ? { node: c.node } : { field: c.text ?? path(field) };
    return this.#with({
      order: [...this.#s.order, { ...key, asc: direction(dir), collate: collation(collate) }],
    });
  }

  limit(n) {
    return this.#with({ limit: whole(n, 'limit') });
  }

  offset(n) {
    return this.#with({ offset: whole(n, 'offset') });
  }

  /**
   * `require n`: the rows the query answers -- after `limit` -- must number
   * `n`, or it is refused (412, `unmet`) and the batch it is in put back,
   * as a write's `{ require: n }` is. A checkout's guard on a read:
   *
   *   from('products').where({ sku, price }).require(1)    // still that price
   *   from('coupons').where('code', c).limit(1).require(1)  // one exists
   *
   * `{ reason }` says why in the refusal, `require n else '<reason>'`: the
   * error's `reason`, which a caller tells one refusal from another by --
   * `.require(1, { reason: 'no such coupon' })`.
   */
  require(n, opts) {
    if (opts !== undefined && (opts === null || typeof opts !== 'object')) {
      throw new FennecError('require takes its reason as an option: require(n, { reason })');
    }
    return this.#with({ require: requireClause({ require: n, reason: opts?.reason }) });
  }

  /**
   * The generated FennecQL and its parameters: `[sql, params]`.
   * This is the builder's only output -- it can be inspected before running,
   * logged, or handed to another transport.
   */
  toFennecQL() {
    const params = [];
    return [this.#text(binder(params)), params];
  }

  /** The text as an inner query of `in`, its values bound by the outer `bind`. */
  [INNER](bind) {
    const { project, count, lookups, marks, facets } = this.#s;
    // One column is the list; the engine refuses the rest too.
    if (!project || project.length !== 1 || count || lookups.length || marks.length || facets.length) {
      throw new FennecError(
        `an inner query of \`in\` selects exactly one column: from('${this.#s.collection}').select('id')`,
      );
    }
    if (this.#s.require) {
      throw new FennecError('an inner query of `in` takes no require: the query around it does');
    }
    return this.#text(bind);
  }

  #text(bind) {
    const { collection, project, near, order, limit, offset, count } = this.#s;
    const { match, rerank, lookups, aggregate, group, fuse, marks, facets } = this.#s;
    // The engine refuses these too; failing here never sends a query.
    if (group && !aggregate) {
      const keys = group.map((k) => k.text ?? k.node.sql).join(', ');
      throw new FennecError(`group ${keys} needs an aggregate in select: 'count(*)'`);
    }
    if (aggregate) {
      // Ungrouped, `order`, `limit` and `offset` pick the rows folded; a
      // lookup hangs off the groups, keyed by a column. Beside them `match`
      // is a filter: the rows it finds are folded.
      const clash = near ? 'near' : count && !group ? 'count' : null;
      if (clash) throw new FennecError(`aggregates cannot be combined with ${clash}`);
      if (!group && this.#s.require) {
        throw new FennecError('require counts the rows a query answers, and an aggregate answers one');
      }
    }
    if (marks.length) {
      const what = marks[0].words === null ? 'highlight' : 'snippet';
      if (!match) throw new FennecError(`${what} needs match: it marks the terms match found`);
      if (aggregate) throw new FennecError(`${what} marks a row's text; aggregates answer groups`);
    }
    if (facets.length) {
      if (near) throw new FennecError('facet counts the rows a filter or match selects, and near ranks every row: ask the facets without near');
      if (aggregate) throw new FennecError('facet cannot be combined with aggregates: group counts by value');
    }
    // The engine refuses both of these too; failing here never sends a query.
    if (rerank && !match) {
      throw new FennecError('rerank needs match: it reorders what match found');
    }
    if (match && near && !fuse) {
      throw new FennecError(
        'match and near cannot be combined: both order the result; fuse() ranks by both',
      );
    }
    if (fuse && !(match && near)) {
      throw new FennecError('fuse combines match and near: the query needs both');
    }
    if (fuse && rerank) {
      throw new FennecError('fuse and rerank are two ways to use a vector with match: pick one');
    }
    // Refused in the engine too: a score spanning a parent and its children
    // has no meaning, and `count` collapses the rows they would hang from.
    if (lookups.length) {
      const clash = near ? 'near' : match ? 'match' : rerank ? 'rerank' : null;
      if (clash) throw new FennecError(`lookup cannot be combined with ${clash}`);
      // `count` collapses the rows children would hang from -- unless they
      // are only deciding who is counted.
      if (count && !lookups[0].required) {
        throw new FennecError(
          'count cannot be used with lookup unless it is required: there is ' +
            'nothing to attach children to',
        );
      }
      if (lookups.length > MAX_LOOKUP_DEPTH) {
        throw new FennecError(
          `lookup chained too deep: at most ${MAX_LOOKUP_DEPTH} levels`,
        );
      }
      // A collection may appear once in a query. Chained, that is a
      // whole-query rule and not a pairwise one: put the driving collection
      // back in scope two levels down and `on child = parent` reaches a
      // level that could be either of them.
      const seen = [collection];
      for (const l of lookups) {
        if (seen.includes(l.collection)) {
          throw new FennecError(
            `${l.collection} cannot look itself up: both sides would answer ` +
              'to the same name',
          );
        }
        seen.push(l.collection);
      }
    }
    if (count) this.#assertCountable();

    let sql = `get ${collection}`;
    // The marks after the fields `select` named, or after every field.
    const items = marks.map((m) => {
      let s = `${m.words === null ? 'highlight' : 'snippet'}(${m.field}`;
      if (m.words !== null) s += `, ${m.words}`;
      if (m.ellipsis !== undefined || (m.words !== null && m.pre !== undefined)) {
        s += `, ${bind(m.ellipsis ?? '', 'snippet')}`;
      }
      if (m.pre !== undefined) s += `, ${bind(m.pre, m.field)}, ${bind(m.post, m.field)}`;
      return `${s})`;
    });
    // The list's values are bound before the filter's, as they come before it
    // in the text (the marks' tags were bound above).
    const cols = project?.map((c) => columnText(c, bind));
    if (project || items.length) sql += ` select ${[...(cols ?? ['*']), ...items].join(', ')}`;
    const where = this.#where(bind);
    if (where) sql += ` where ${where}`;
    if (group) sql += ` group ${group.map((k) => columnText(k, bind)).join(', ')}`;
    const nearText = () => {
      sql += ` near ${near.field} ${bind(near.vector, near.field)}`;
      if (near.ef !== null) sql += ` ef ${near.ef}`;
      if (near.exact) sql += ' exact';
    };
    // Before `match` unless `match` was called first: a `fuse` reads both
    // ways, and the text keeps the chain's order.
    const matchFirst = match && this.#s.matchFirst;
    if (near && !matchFirst) nearText();
    if (match) {
      sql += ` match ${match.field} ${bind(match.query, match.field)}`;
      // `true` is the default, `fuzzy` alone (2 edits); a number is written.
      if (match.fuzzy === true) sql += ' fuzzy';
      else if (match.fuzzy !== false) sql += ` fuzzy ${match.fuzzy}`;
      if (match.prefix) sql += ' prefix';
    }
    if (near && matchFirst) nearText();
    if (rerank) {
      sql += ` rerank ${rerank.field} ${bind(rerank.vector, rerank.field)}`;
      if (rerank.candidates !== null) sql += ` candidates ${rerank.candidates}`;
    }
    if (fuse) {
      sql += ' fuse';
      if (fuse.k !== null) sql += ` k ${fuse.k}`;
      if (fuse.candidates !== null) sql += ` candidates ${fuse.candidates}`;
    }
    for (const [i, o] of order.entries()) {
      sql += `${i === 0 ? ' order ' : ', '}${sortKey(o, bind)}`;
    }
    if (limit !== undefined) sql += ` limit ${bind(limit, 'limit')}`;
    if (offset) sql += ` offset ${bind(offset, 'offset')}`;
    // Before a lookup, whose clauses are the children's.
    if (this.#s.require) sql += this.#s.require;
    if (count) sql += ' count';
    if (facets.length) {
      const one = (f) =>
        f.field +
        (f.top === null ? '' : ` top ${bind(f.top, 'top')}`) +
        (f.ranges ? ` ranges [${f.ranges.join(', ')}]` : '') +
        (f.disjunctive ? ' disjunctive' : '');
      sql += ` facet ${facets.map(one).join(', ')}`;
    }
    // Terminal, so every clause after it belongs to the child -- and being
    // emitted last, its parameters land after the parent's, which is the
    // order `bind` numbered them in.
    const side = (names) => (names.length > 1 ? `(${names.join(', ')})` : names[0]);
    for (const lookup of lookups) {
      sql += ` lookup ${lookup.collection} on ${side(lookup.on)}`;
      if (lookup.parent.length) sql += ` = ${side(lookup.parent)}`;
      // Early rather than trailing like `exact`: this one changes which rows
      // come back, so it should be read before the clauses that only shape
      // the children.
      if (lookup.required) sql += ' required';
      if (lookup.project) sql += ` select ${lookup.project.map((c) => columnText(c, bind)).join(', ')}`;
      const root = prune({ t: 'and', items: lookup.cond });
      if (root) sql += ` where ${render(root, bind, null)}`;
      if (lookup.group) sql += ` group ${lookup.group.map((k) => columnText(k, bind)).join(', ')}`;
      for (const [i, o] of lookup.order.entries()) {
        sql += `${i === 0 ? ' order ' : ', '}${sortKey(o, bind)}`;
      }
      if (lookup.limit !== undefined) sql += ` limit ${bind(lookup.limit, 'limit')}`;
      if (lookup.offset) sql += ` offset ${bind(lookup.offset, 'offset')}`;
    }
    return sql;
  }

  /** The raw response (`{columns, rows}`, and `facets` when asked). */
  async run() {
    const [sql, params] = this.toFennecQL();
    return this.#exec(sql, params, READ);
  }

  /**
   * Rows: an array of objects keyed by field name -- and, when the query
   * asked for facets, the counts as its `facets`.
   */
  async rows() {
    return rowsOf(await this.run());
  }

  /**
   * The first row, or `null`: `limit 1`, but over an ungrouped aggregate,
   * which answers one row as it is, and whose `limit` picks the rows folded
   * -- `select('count(*)').first()` counted one. An aggregate this builder
   * does not know, written through `expr()`, is read with `rows()`.
   */
  async first() {
    const r = await (this.#s.aggregate && !this.#s.group ? this : this.limit(1)).rows();
    return r.length ? r[0] : null;
  }

  /**
   * Number of matching rows (`get ... count`). Rows are not decoded, only
   * the filter runs.
   */
  async count() {
    const r = await this.#with({ count: true }).run();
    return r.rows?.[0]?.count ?? 0;
  }

  /**
   * The path the query took -- which index answered, how many rows each
   * stage read -- one line a step. The query runs to find out.
   */
  async explain() {
    const [sql, params] = this.toFennecQL();
    const r = await this.#exec(`explain ${sql}`, params, READ);
    return (r.rows ?? []).map((row) => row.plan);
  }

  // The text of the write statements, **without running them**. The write
  // side counterpart of `toFennecQL()`: inspectable, loggable, handable to
  // another transport -- and synchronous. The optimistic layer depends on
  // that: there must be no `await` between applying locally and sending to
  // the server, or the "visible immediately" promise would be a lie, even
  // if only by a microtask.

  /**
   * The `put` text. `{ ifAbsent: true }`: `put ... if absent`, which passes
   * over a document whose id or `@unique` value a row holds, and counts
   * only what it wrote -- a lock taken, or not, in one statement.
   * `{ require: n }` on any write: `... require n`, refused (412) and its
   * batch put back unless it wrote exactly `n` rows; `{ reason }` beside it
   * says why (`require n else '<reason>'`), the error's `reason`. `{ returning }`
   * answers the rows it wrote, ids and all, in the documents' order: `true`
   * every field, or the fields named.
   */
  toInsert(docs, opts, own) {
    return this.#put('put', docs, only(opts, 'insert', PUT), own);
  }

  /**
   * The `insert` text: a document naming an id a row holds is refused --
   * 409, `duplicate` -- and the statement, a block of one, put back whole,
   * where `toInsert`'s `put` writes over that row. `{ returning }` and `{
   * require, reason }` as `toInsert`'s.
   */
  toInsertNew(docs, opts) {
    // `if absent` passes over a held id, which is insert's: this one refuses it.
    if (opts?.ifAbsent !== undefined) {
      throw new FennecError('insertNew refuses a held id; to pass over one, insert(docs, { ifAbsent: true })');
    }
    return this.#put('insert', docs, only(opts, 'insertNew', MADE));
  }

  // `own`, a replica's: its rows go by the numbers it keeps their ids as.
  #put(verb, docs, opts, own) {
    this.#assertPlain('insert');
    const list = Array.isArray(docs) ? docs : [docs];
    if (list.length === 0) throw new FennecError('cannot write an empty document list');
    if (!own) for (const d of list) exactId(d?.id);
    const params = [];
    const bind = binder(params);
    const body = list.map((d) => renderDoc(d, bind, 'insert')).join(', ');
    const absent = flag(opts.ifAbsent, 'ifAbsent') ? ' if absent' : '';
    const tail = returningClause(opts) + requireClause(opts);
    return [`${verb} ${this.#s.collection} ${list.length === 1 ? body : `[${body}]`}${absent}${tail}`, params];
  }

  /**
   * The `set` text. A value may be `inc(n)` or `expr(text, ...params)`.
   * `order` and `limit` before it pick the rows it writes -- the page a
   * `get` with them would answer -- and `{ returning }` answers them as
   * written: `true` every field, or the fields named. A job queue's claim:
   *
   *   from('jobs').where(raw('run_at <= now()')).order('run_at').limit(10)
   *     .update({ owner, run_at: expr('now() + ?', 30000), attempts: inc(1) },
   *             { returning: true })
   */
  toUpdate(patch, opts) {
    opts = only(opts, 'update', PICKED);
    this.#assertPlain('update');
    const params = [];
    const bind = binder(params);
    const body = renderDoc(patch, bind, 'update');
    const where = this.#requireFilter('update', opts, bind);
    return [`set ${this.#s.collection} ${body}${where}${this.#pick(opts, bind)}${requireClause(opts)}`, params];
  }

  /**
   * The upsert's text, `put ... if absent else set {patch}`: a document
   * whose id or first `@unique` value a row holds sets that row by the
   * patch, every other one is inserted. The patch is an update's: a value
   * may be `inc(n)` or `expr(text, ...params)`, and in an expression
   * `new.f` reads the document's own `f` -- so a counter is one statement,
   * not a read, a choice and a write that two clients can interleave:
   *
   *   hits.upsert({ key, n: 1 }, { n: expr('n + new.n') })
   *   hits.upsert({ key, n: 1 }, { n: inc(1) })
   *
   * The documents' parameters are numbered first, then the patch's.
   */
  toUpsert(docs, patch, opts, own) {
    opts = only(opts, 'upsert', MADE);
    this.#assertPlain('upsert');
    const list = Array.isArray(docs) ? docs : [docs];
    if (list.length === 0) throw new FennecError('cannot write an empty document list');
    if (!own) for (const d of list) exactId(d?.id);
    const params = [];
    const bind = binder(params);
    const body = list.map((d) => renderDoc(d, bind, 'insert')).join(', ');
    const set = renderDoc(patch, bind, 'update');
    const tail = returningClause(opts) + requireClause(opts);
    return [`put ${this.#s.collection} ${list.length === 1 ? body : `[${body}]`} if absent else set ${set}${tail}`, params];
  }

  /**
   * The `del` text; `order`, `limit` and `{ returning }` as `toUpdate`'s,
   * the rows answered as they were: a pop.
   */
  toDelete(opts, own) {
    opts = only(opts, 'delete', PICKED);
    this.#assertPlain('delete');
    const params = [];
    const bind = binder(params);
    const where = this.#requireFilter('delete', opts, bind, own);
    return [`del ${this.#s.collection}${where}${this.#pick(opts, bind)}${requireClause(opts)}`, params];
  }

  /**
   * `put` -- a single document or an array. Returns: documents written,
   * which with `{ ifAbsent: true }` leaves out those already held, or with
   * `{ returning }` the rows written, ids and all, in the documents' order.
   */
  async insert(docs, opts) {
    const list = Array.isArray(docs) ? docs : [docs];
    if (list.length === 0) return opts?.returning ? [] : 0;
    const r = await this.#exec(...this.toInsert(list, opts), heldOf(opts));
    return opts?.returning ? rowsOf(r) : r.count ?? 0;
  }

  /**
   * `insert` -- a single document or an array, refused whole (409,
   * `duplicate`) where one names an id a row holds: a row made once, never
   * written over. Returns: documents written, or with `{ returning }` the
   * rows written, ids and all.
   */
  async insertNew(docs, opts) {
    const list = Array.isArray(docs) ? docs : [docs];
    if (list.length === 0) return opts?.returning ? [] : 0;
    const r = await this.#exec(...this.toInsertNew(list, opts), heldOf(opts));
    return opts?.returning ? rowsOf(r) : r.count ?? 0;
  }

  /**
   * `put ... if absent else set` -- a single document or an array, each
   * inserted or, where a row holds its id or `@unique` value, that row set
   * by the patch. Returns: rows set and made together, or with `{
   * returning }` those rows as written, in the documents' order.
   */
  async upsert(docs, patch, opts) {
    const list = Array.isArray(docs) ? docs : [docs];
    if (list.length === 0) return opts?.returning ? [] : 0;
    const r = await this.#exec(...this.toUpsert(list, patch, opts), heldOf(opts));
    return opts?.returning ? rowsOf(r) : r.count ?? 0;
  }

  /**
   * `set` -- updates the rows matching the filter. Returns: rows affected,
   * or with `{ returning }` the rows as written. Over a server, `{ wait:
   * ms }` holds one that writes nothing until it can, or that long -- a
   * claim waiting for a job -- and `{ signal }` gives it up.
   */
  async update(patch, opts) {
    const r = await this.#exec(...this.toUpdate(patch, opts), heldOf(opts));
    return opts?.returning ? rowsOf(r) : r.count ?? 0;
  }

  /**
   * `del` -- deletes the rows matching the filter. Returns: rows deleted,
   * or with `{ returning }` the rows as they were. `{ wait, signal }` as
   * `update`'s.
   */
  async delete(opts) {
    const r = await this.#exec(...this.toDelete(opts), heldOf(opts));
    return opts?.returning ? rowsOf(r) : r.count ?? 0;
  }

  // `near`, `offset` and `select` only mean something on the read path;
  // silently ignoring them in a write statement would invite the
  // "offset(1) deletes from the second row" misconception. `order` and
  // `limit` pick the rows an update or a delete writes; an insert writes
  // its documents, and takes neither.
  #assertPlain(verb) {
    if (this.#s.require) {
      throw new FennecError(`${verb} takes require as its option: ${verb}(..., { require: n })`);
    }
    const extra = this.#extraClause(verb === 'update' || verb === 'delete');
    if (extra) throw new FennecError(`${verb} cannot be used with \`${extra}\``);
    // Not among the read clauses `count` refuses, since a required lookup
    // decides what a count counts; a write has no use for one, and left
    // out, `.lookup(...).delete()` deleted every parent it filtered.
    if (this.#s.lookups.length) throw new FennecError(`${verb} cannot be used with \`lookup\``);
    if (this.#s.facets.length) throw new FennecError(`${verb} cannot be used with \`facet\``);
    if ((verb === 'insert' || verb === 'upsert') && this.#s.cond.length) {
      throw new FennecError(`${verb} cannot be used with \`where\``);
    }
  }

  // `count` does not combine with projection, ordering or pagination: they
  // are meaningless over a count, and `near` truncates to its own ceiling.
  // Beside it `match` is a filter: it counts the rows `match` finds.
  // The engine checks the same thing; failing here never sends the query.
  #assertCountable() {
    const extra = this.#extraClause(false, true) ?? (this.#s.require ? 'require' : null);
    if (extra) throw new FennecError(`count cannot be used with \`${extra}\``);
  }

  #extraClause(picks = false, counts = false) {
    const { near, match, rerank, order, limit, offset, project } = this.#s;
    return near ? 'near'
      : match && !counts ? 'match'
      : rerank ? 'rerank'
      : order.length && !picks ? 'order'
      : limit !== undefined && !picks ? 'limit'
      : offset ? 'offset'
      : project ? 'select'
      : null;
  }

  // An update's or a delete's ` order ... limit $n returning ...`: the rows
  // it picks, and whether it answers them.
  #pick(opts, bind) {
    let sql = '';
    for (const [i, o] of this.#s.order.entries()) {
      sql += `${i === 0 ? ' order ' : ', '}${sortKey(o, bind)}`;
    }
    if (this.#s.limit !== undefined) sql += ` limit ${bind(this.#s.limit, 'limit')}`;
    return sql + returningClause(opts);
  }

  // An unfiltered `update`/`delete` covers the whole collection. That is far
  // too easy to do by accident and impossible to undo: we want it spelled out.
  // A `limit` bounds it: `del jobs order id limit 10` pops ten.
  #requireFilter(verb, opts, bind, own) {
    if (!own) this.#s.cond.forEach(exactIds);
    const where = this.#where(bind);
    if (where) return ` where ${where}`;
    if (opts.all === true || this.#s.limit !== undefined) return '';
    throw new FennecError(
      `an unfiltered ${verb} covers the whole collection; if you mean it, ` +
        `${verb}({ all: true })`,
    );
  }

  /** Renders the condition list as one `where` body; `null` when empty. */
  #where(bind) {
    const root = prune({ t: 'and', items: this.#s.cond });
    return root ? render(root, bind, null) : null;
  }

  #exec(sql, params, held) {
    if (!this.#s.exec) {
      throw new FennecError(
        'query is not bound to a connection: use db.from(...) or q.bind(db) ' +
          '(toFennecQL() if you only want the text)',
      );
    }
    return held ? this.#s.exec(sql, params, held) : this.#s.exec(sql, params);
  }
}

/**
 * The mark of a read the builder made itself (`READ`, a batch of queries
 * alone): a `get` whatever the caller says, which `FennecHttp` may send
 * again after a reset. A caller's `{ read: true }` is a claim no one checks
 * at home, and grants no resend (docs/design/js-client.md#retries).
 */
export const BUILT = Symbol('built');

/**
 * What a query's reads hand `exec` beside their text: they only read, which
 * `FennecHttp.run` marks for a read replica near the client. A database in
 * the page, which has no other copy, passes it over.
 */
const READ = Object.freeze({ read: true, [BUILT]: true });

/** What of a write's options goes beside its text, for `FennecHttp.run`: null without any. */
function heldOf(opts) {
  const { idempotencyKey, signal, wait } = opts ?? {};
  if (idempotencyKey === undefined && signal === undefined && wait === undefined) return null;
  return { idempotencyKey, signal, wait };
}

/**
 * Refuses what a server alone does for a write, on a database in the page
 * and on a replica: passed over, a claim was not held and a key's second
 * write was made. One whose signal is aborted by then is not made, as no
 * request of it would be; after, there is none out to give up.
 */
export function servers(opts) {
  opts?.signal?.throwIfAborted?.();
  if (opts?.wait !== undefined && opts.wait !== null) {
    throw new FennecError('wait holds a write at a server: a database in the page has no other worker to wait for');
  }
  if (opts?.idempotencyKey !== undefined && opts.idempotencyKey !== null) {
    throw new FennecError(
      'an idempotency key is kept by a server: a database in the page keeps none, and a replica sends each write under one of its own',
    );
  }
}

/** A mark's tags, `{ pre, post }`: both or neither, each text. */
function tags(opts, what) {
  if (opts.pre === undefined && opts.post === undefined) return {};
  if (opts.pre === undefined || opts.post === undefined) {
    throw new FennecError(`${what} takes both pre and post, or neither`);
  }
  return { pre: text(opts.pre, `${what} pre`), post: text(opts.post, `${what} post`) };
}

function text(v, what) {
  if (typeof v !== 'string') throw new FennecError(`${what} must be text: ${JSON.stringify(v)}`);
  return v;
}

/** Turns the `where` arguments into a single condition. */
function condOf(args) {
  if (args.length === 1) return toCond(args[0]);
  if (args.length === 2) return fieldCond(path(args[0]), args[1]);
  if (args.length === 3) {
    const op = OPS[args[1]];
    if (!op) throw new FennecError(`unknown operator \`${args[1]}\``);
    const field = path(args[0]);
    return op === 'in' ? inCond(field, args[2]) : cmp(field, op, args[2]);
  }
  throw new FennecError('where(field, op, value) | where(field, value) | where(object)');
}

function binder(params) {
  // A `param()` takes its `$n` at its first use, and every use after
  // writes that one.
  const once = new Map();
  return (v, what) => {
    if (v instanceof Param) {
      let at = once.get(v);
      if (at === undefined) {
        params.push(normalize(v.value, what));
        at = `$${params.length}`;
        once.set(v, at);
      }
      return at;
    }
    params.push(normalize(v, what));
    return `$${params.length}`;
  };
}

// ` require n` for a write's `{ require: n }`: the rows it must write, a
// whole number from 0 written in -- FennecQL takes no parameter there: the
// count is what the statement guards, a constant of the code, where a
// page's `limit` and `offset` change with each request and go as
// parameters.
function requireClause(opts) {
  const n = opts?.require;
  const reason = opts?.reason;
  if (n === undefined || n === null) {
    if (reason !== undefined && reason !== null) {
      throw new FennecError('a reason says why a require refused, and goes with one');
    }
    return '';
  }
  if (typeof n !== 'number' || !Number.isSafeInteger(n) || n < 0) {
    throw new FennecError(`require takes a count of rows, a whole number from 0 (got ${String(n)})`);
  }
  return ` require ${n}${reasonClause(reason)}`;
}

// ` else '<reason>'` for a require's `reason`: written into the text, a
// quote doubled and a backslash escaped, as FennecQL takes it -- never a
// parameter, as the count is not: it is the statement's own words, which a
// caller tells one refusal from another by. 1 to 200 bytes of UTF-8, as the
// parser holds it, and no backtick: the refusal quotes its statement with
// them, and the reason is read back as its words up to the first "(`".
const encoder = new TextEncoder();
function reasonClause(reason) {
  if (reason === undefined || reason === null) return '';
  if (typeof reason !== 'string' || reason === '' || encoder.encode(reason).length > 200) {
    throw new FennecError("a require's reason is a text of 1 to 200 bytes");
  }
  if (reason.includes('`')) throw new FennecError("a require's reason holds no backtick");
  return ` else '${reason.replace(/\\/g, '\\\\').replace(/'/g, "''")}'`;
}

// ` returning ...` for a write's `{ returning }`: `true` or `['*']` every
// field, or the fields named, each a field or a path.
function returningClause(opts) {
  const r = opts?.returning;
  if (r === undefined || r === null || r === false) return '';
  if (r === true) return ' returning *';
  if (!Array.isArray(r) || r.length === 0) {
    throw new FennecError('returning names the fields it answers, or * for every one');
  }
  if (r.includes('*')) {
    if (r.length > 1) throw new FennecError('returning * answers every field: it takes no other');
    return ' returning *';
  }
  return ` returning ${r.map(path).join(', ')}`;
}

function renderDoc(doc, bind, write) {
  if (!isSpec(doc)) throw new FennecError('expected a document object');
  const pairs = Object.entries(doc)
    .filter(([, v]) => v !== undefined)
    .map(([k, v]) => `${path(k)}: ${value(k, v, bind, write)}`);
  if (pairs.length === 0) throw new FennecError('cannot write an empty document');
  return `{${pairs.join(', ')}}`;
}

/**
 * Refuses a write naming a row by a number from 2^53 on. A row shows there the
 * number its id rounds to, which stands for the ids beside it too: a delete by
 * it took another row, or none. A BigInt is the id it says.
 */
function exactId(v) {
  if (typeof v === 'number' && v >= 2 ** 53) {
    throw new FennecError(`id is ${v}, past 2^53, where a number stands for the ids beside it too: write by the id as a BigInt, or by another field`);
  }
}

/** `exactId` of each id the condition `c` names. */
function exactIds(c) {
  if (c.items) c.items.forEach(exactIds);
  else if (c.item) exactIds(c.item);
  else if (c.field === 'id') (c.values ?? [c.value]).forEach(exactId);
}

/**
 * Unbound query builder. For handing the generated text to another
 * transport, or comparing it in a test: `from('docs').where(...).toFennecQL()`.
 */
export function from(name) {
  return new Query({ collection: ident(nameOf(name), 'collection') });
}

// A named statement's name: ASCII letters, digits and `_`, starting with a
// letter, at most 59 bytes -- the engine's rule (`named::valid_name`), a
// path segment with nothing to escape. The name is the one thing of a call
// written into its text, so this is its injection boundary.
const STATEMENT = /^[A-Za-z][A-Za-z0-9_]{0,58}$/;

/**
 * A call of a named statement: `call <name> $1`, its arguments the one
 * parameter -- an object, by name -- and `{ claims }` after them
 * `as $2`, the claims the server's token makes the call with (a scoped
 * token's own are its token's, and it may not say them). Not bound to a
 * collection, so `call(...)` stands beside `from(...)`:
 *
 *   call('transfer', { from: 1, to: 2, amount: 300 }).toCall()
 *   // ['call transfer $1', [{ from: 1, to: 2, amount: 300 }]]
 *
 * `db.call(name, args, opts)` runs it. No arguments is a statement of
 * none: `call stamp`. The values are parameters as a query's are -- a
 * `Date` its ISO text, a `Float32Array` its numbers -- and never the text.
 */
export class Call {
  #name;
  #args;
  #claims;

  constructor(name, args, opts) {
    if (typeof name !== 'string' || !STATEMENT.test(name)) {
      throw new FennecError(`invalid statement name: ${JSON.stringify(name)}`);
    }
    this.#name = name;
    this.#args = given(args, 'arguments');
    this.#claims = given(opts?.claims, 'claims');
    Object.freeze(this);
  }

  /** The statement's name. */
  get name() {
    return this.#name;
  }

  /**
   * The call's FennecQL and its parameters: `[sql, params]`, what a
   * `batch` takes beside a query.
   */
  toCall() {
    const params = [];
    const bind = binder(params);
    let sql = `call ${this.#name}`;
    if (this.#args !== undefined) sql += ` ${bind(this.#args, 'argument')}`;
    if (this.#claims !== undefined) sql += ` as ${bind(this.#claims, 'claim')}`;
    return [sql, params];
  }
}

// A call's arguments or claims: an object of values by name, or none.
function given(v, what) {
  if (v === undefined || v === null) return undefined;
  if (!isSpec(v)) throw new FennecError(`a call's ${what} are an object of values by name`);
  // A copy, as every other SDK's builder takes: a frozen call is not
  // changed by the object it was given changing after.
  return Object.fromEntries(namedIn(v, `a call's ${what}`));
}

/**
 * Unbound call builder: `call('transfer', { from: 1, to: 2, amount: 300 })`,
 * its text from `toCall()`.
 */
export function call(name, args, opts) {
  return new Call(name, args, opts);
}
