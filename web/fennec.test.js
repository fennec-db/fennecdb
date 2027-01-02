// Generation tests for the query builder: `node --test web/` (no deps).
//
// No wasm runs here -- the builder is transport independent, so the FennecQL
// text it generates and its parameter array can be checked on their own.
// The engine side is tested in Rust (`crates/fennec-ql/tests/e2e.rs`).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { needs } from './ci-prereq.mjs';
import { from, call, Call, or, and, not, raw, inc, expr, distance, param, Query, FennecError } from './fennec.js';

const q = () => from('articles');

// ----------------------------------------------------------------- reading

test('bare get', () => {
  assert.deepEqual(q().toFennecQL(), ['get articles', []]);
});

test('select, limit, offset', () => {
  const [sql, p] = q().select('title', 'year').limit(10).offset(5).toFennecQL();
  assert.equal(sql, 'get articles select title, year limit $1 offset $2');
  assert.deepEqual(p, [10, 5]);
});

test('select with an array and with a star', () => {
  assert.equal(q().select(['a', 'b']).toFennecQL()[0], 'get articles select a, b');
  assert.equal(q().select('*').toFennecQL()[0], 'get articles');
});

test('three-argument where', () => {
  const [sql, p] = q().where('year', '>=', 2024).toFennecQL();
  assert.equal(sql, 'get articles where year >= $1');
  assert.deepEqual(p, [2024]);
});

test('two-argument where is equality', () => {
  const [sql, p] = q().where('category', 'book').toFennecQL();
  assert.equal(sql, 'get articles where category = $1');
  assert.deepEqual(p, ['book']);
});

test('word operators match the symbols', () => {
  assert.equal(q().where('year', 'gte', 1).toFennecQL()[0], q().where('year', '>=', 1).toFennecQL()[0]);
  assert.equal(q().where('b', 'contains', 'x').toFennecQL()[0], 'get articles where b ~ $1');
  // SQL's pattern and its case: `old%` is what begins with `old`, and was
  // sent as the text to find.
  assert.deepEqual(q().where('b', 'like', 'old%').toDelete(), ['del articles where b like $1', ['old%']]);
});

test('an object condition joins with and', () => {
  const [sql, p] = q().where({ year: { gte: 2024 }, tags: { has: 'rust' } }).toFennecQL();
  assert.equal(sql, 'get articles where year >= $1 and tags has $2');
  assert.deepEqual(p, [2024, 'rust']);
});

test('successive where calls join with and', () => {
  const [sql, p] = q().where('a', 1).where('b', 2).toFennecQL();
  assert.equal(sql, 'get articles where a = $1 and b = $2');
  assert.deepEqual(p, [1, 2]);
});

test('two bounds on the same field', () => {
  const [sql, p] = q().where({ year: { gte: 2020, lt: 2030 } }).toFennecQL();
  assert.equal(sql, 'get articles where year >= $1 and year < $2');
  assert.deepEqual(p, [2020, 2030]);
});

test('an and inside an or is parenthesised, and the other way round', () => {
  const [sql] = q().where(or({ a: 1, b: 2 }, { c: 3 })).toFennecQL();
  assert.equal(sql, 'get articles where (a = $1 and b = $2) or c = $3');
});

test('an or inside an and is parenthesised', () => {
  const [sql] = q().where('year', 2024).where(or({ a: 1 }, { b: 2 })).toFennecQL();
  assert.equal(sql, 'get articles where year = $1 and (a = $2 or b = $3)');
});

test('orWhere covers everything conditioned so far', () => {
  const [sql] = q().where('a', 1).where('b', 2).orWhere({ c: 3 }).toFennecQL();
  assert.equal(sql, 'get articles where (a = $1 and b = $2) or c = $3');
});

test('not', () => {
  assert.equal(q().where(not({ a: 1 })).toFennecQL()[0], 'get articles where not (a = $1)');
});

test('in', () => {
  const [sql, p] = q().where('year', 'in', [2023, 2024]).toFennecQL();
  assert.equal(sql, 'get articles where year in [$1, $2]');
  assert.deepEqual(p, [2023, 2024]);
});

test('in takes a query: its one column is the list, its values bound in place', () => {
  const inner = from('customers').select('id').where({ country: 'TR', tier: { gte: 2 } });
  const [sql, p] = q()
    .where('year', '>', 2000)
    .where({ author: { in: inner }, tags: { has: 'rust' } })
    .toFennecQL();
  assert.equal(
    sql,
    'get articles where year > $1 and author in (get customers select id where country = $2 ' +
      'and tier >= $3) and tags has $4',
  );
  assert.deepEqual(p, [2000, 'TR', 2, 'rust']);
  // Under `not`, and nested.
  const deeper = from('customers').select('id').where({ tier: { in: from('tiers').select('n') } });
  assert.equal(
    q().where({ author: { not: { in: deeper } } }).toFennecQL()[0],
    'get articles where not (author in (get customers select id where tier in (get tiers select n)))',
  );
  // One column, and nothing that counts or attaches in its place.
  for (const bad of [from('c'), from('c').select('a', 'b'), from('c').select('id').lookup('o', { on: 'c' })]) {
    assert.throws(() => q().where({ author: { in: bad } }).toFennecQL(), /exactly one column/);
  }
});

test('null becomes is null, not = null', () => {
  assert.equal(q().where({ summary: null }).toFennecQL()[0], 'get articles where summary is null');
  assert.equal(q().where('summary', '=', null).toFennecQL()[0], 'get articles where summary is null');
  assert.equal(q().where('summary', '!=', null).toFennecQL()[0], 'get articles where summary is not null');
  assert.equal(q().where({ summary: { not: null } }).toFennecQL()[0], 'get articles where summary is not null');
});

test('near with ef and exact', () => {
  const v = [0.1, 0.2];
  const [sql, p] = q().near('embed', v, { ef: 128 }).limit(5).toFennecQL();
  assert.equal(sql, 'get articles near embed $1 ef 128 limit $2');
  assert.deepEqual(p, [v, 5]);
  assert.equal(q().near('embed', v, { exact: true }).toFennecQL()[0], 'get articles near embed $1 exact');
});

test('order adds a key on each successive call', () => {
  const [sql] = q().order('year', 'desc').order('title').toFennecQL();
  assert.equal(sql, 'get articles order year desc, title asc');
});

test('order takes a collation, checked against the ones there are', () => {
  const [sql] = q().order('title', 'desc', { collate: 'tr' }).order('year').toFennecQL();
  assert.equal(sql, 'get articles order title collate tr desc, year asc');
  const [child] = q()
    .lookup('remarks', { on: 'article_id', order: [['body', 'asc', { collate: 'tr' }], 'id'] })
    .toFennecQL();
  assert.equal(child, 'get articles lookup remarks on article_id order body collate tr asc, id asc');
  // Spliced into the text, so only a name on the list gets through.
  assert.throws(() => q().order('title', 'asc', { collate: 'tr desc; del articles' }), FennecError);
  assert.throws(() => q().order('title', 'asc', { collate: 'de' }), FennecError);
});

test('count is generated as a clause', async () => {
  const seen = [];
  const exec = (sql, p) => (seen.push([sql, p]), { columns: ['count'], rows: [{ count: 7 }] });
  const n = await q().where('year', '>=', 2024).bind(exec).count();
  assert.deepEqual(seen[0], ['get articles where year >= $1 count', [2024]]);
  assert.equal(n, 7);
});

test('count does not combine with the other clauses', async () => {
  const exec = () => ({ rows: [{ count: 0 }] });
  for (const base of [
    q().limit(5),
    q().offset(1),
    q().select('title'),
    q().order('year'),
    q().near('embed', [1, 2]),
  ]) {
    await assert.rejects(() => base.bind(exec).count(), FennecError);
  }
});

test('fuse ranks by match and near together, written in the order called', () => {
  const [sql, p] = q()
    .match('body', 'rust wasm')
    .near('embed', [1, 0, 0])
    .fuse({ k: 20, candidates: 50 })
    .limit(10)
    .toFennecQL();
  assert.equal(sql, 'get articles match body $1 near embed $2 fuse k 20 candidates 50 limit $3');
  assert.deepEqual(p, ['rust wasm', [1, 0, 0], 10]);
  const [sql2, p2] = q().near('embed', [1, 0, 0]).match('body', 'rust wasm').fuse().toFennecQL();
  assert.equal(sql2, 'get articles near embed $1 match body $2 fuse');
  assert.deepEqual(p2, [[1, 0, 0], 'rust wasm']);
  assert.throws(() => q().match('body', 'x').near('embed', [1]).toFennecQL(), FennecError);
  assert.throws(() => q().match('body', 'x').fuse().toFennecQL(), FennecError);
});

test('aggregates go in the select list, grouped or whole', () => {
  const [sql] = from('orders')
    .select('status', 'count(*)', 'SUM(total)', 'avg(total)')
    .where('year', 2024)
    .group('status')
    .order('sum(total)', 'desc')
    .limit(3)
    .toFennecQL();
  assert.equal(
    sql,
    'get orders select status, count(*), sum(total), avg(total) where year = $1 ' +
      'group status order sum(total) desc limit $2',
  );
  assert.equal(
    from('orders').select('min(at)', 'max(at)').toFennecQL()[0],
    'get orders select min(at), max(at)',
  );
});

test('aggregates refuse what the engine would', () => {
  const agg = () => from('orders').select('count(*)');
  assert.throws(() => from('orders').select('status').group('status').toFennecQL(), FennecError);
  // Ungrouped, `limit` picks the rows folded.
  assert.deepEqual(agg().limit(3).toFennecQL(), ['get orders select count(*) limit $1', [3]]);
  assert.throws(() => agg().near('v', [1, 0]).toFennecQL(), FennecError);
  assert.throws(() => from('orders').select('median(total)'), FennecError);
  assert.throws(() => from('orders').select('sum(a b)'), FennecError);
});

test('match, on its own and with a filter', () => {
  const [sql, p] = q().match('body', 'business trip').limit(10).toFennecQL();
  assert.equal(sql, 'get articles match body $1 limit $2');
  assert.deepEqual(p, ['business trip', 10]);

  const [sql2, p2] = q()
    .select('title')
    .where('year', '>=', 2023)
    .match('body', 'rust')
    .toFennecQL();
  assert.equal(sql2, 'get articles select title where year >= $1 match body $2');
  assert.deepEqual(p2, [2023, 'rust']);
});

test('match reads its words loosely when asked', () => {
  assert.deepEqual(q().match('body', 'databse', { fuzzy: true }).toFennecQL(), [
    'get articles match body $1 fuzzy',
    ['databse'],
  ]);
  assert.equal(q().match('body', 'x', { fuzzy: 2 }).toFennecQL()[0], 'get articles match body $1 fuzzy 2');
  assert.equal(
    q().match('body', 'datab', { fuzzy: 1, prefix: true }).limit(5).toFennecQL()[0],
    'get articles match body $1 fuzzy 1 prefix limit $2',
  );
  assert.equal(q().match('body', 'x', { fuzzy: false }).toFennecQL()[0], 'get articles match body $1');
  assert.throws(() => q().match('body', 'x', { fuzzy: 3 }), /0 to 2 edits/);
  assert.throws(() => q().match('body', 'x', { prefix: 'yes' }), /prefix is true or false/);
});

test('a param is one parameter wherever it is used', () => {
  const amount = param(300);
  assert.deepEqual(
    from('accounts').where({ name: 'ada', balance: { gte: amount } })
      .toUpdate({ balance: expr('balance - ?', amount) }, { require: 1 }),
    ['set accounts {balance: balance - $1} where name = $2 and balance >= $1 require 1', [300, 'ada']],
  );
  // A query is a value: each text numbers its params afresh.
  const twice = q().where(or({ a: amount }, { b: amount }));
  assert.deepEqual(twice.toFennecQL(), ['get articles where a = $1 or b = $1', [300]]);
  assert.deepEqual(twice.toFennecQL(), ['get articles where a = $1 or b = $1', [300]]);
  assert.throws(() => param(undefined), /did you mean 'null'/);
  assert.throws(() => param(amount), /not another param/);
  // A param is a value, never an operator object.
  assert.deepEqual(q().where({ a: param({ x: 1 }) }).toFennecQL(), ['get articles where a = $1', [{ x: 1 }]]);
});

test('insertNew sends insert, which refuses a held id', async () => {
  assert.deepEqual(from('t').toInsertNew({ id: 1, a: 2 }), ['insert t {id: $1, a: $2}', [1, 2]]);
  assert.throws(() => from('t').toInsertNew({ a: 1 }, { ifAbsent: true }), /insert\(docs, \{ ifAbsent: true \}\)/);
  const sent = [];
  const n = await from('t').bind((s, p) => (sent.push([s, p]), { count: 1 })).insertNew({ a: 1 });
  assert.equal(n, 1);
  assert.deepEqual(sent, [['insert t {a: $1}', [1]]]);
  // `.insert()` keeps sending `put`.
  assert.deepEqual(from('t').toInsert({ a: 1 }), ['put t {a: $1}', [1]]);
});

test('an order key may be an expression', () => {
  assert.deepEqual(
    from('orders').order(expr('n * ?', 2), 'desc').order('item').limit(3).toFennecQL(),
    ['get orders order n * $1 desc, item asc limit $2', [2, 3]],
  );
  assert.deepEqual(
    from('places').order(distance('loc', [1, 2])).limit(1).toDelete(),
    ['del places order distance(loc, $1) asc limit $2', [[1, 2], 1]],
  );
  assert.throws(() => from('o').order(expr('n * 2').as('x')), /without as/);
});

test('rerank rides on match and takes a candidate budget', () => {
  const [sql, p] = q()
    .match('body', 'rust')
    .rerank('embed', [1, 0, 0], { candidates: 500 })
    .limit(5)
    .toFennecQL();
  assert.equal(
    sql,
    'get articles match body $1 rerank embed $2 candidates 500 limit $3',
  );
  assert.deepEqual(p, ['rust', [1, 0, 0], 5]);

  // Without a budget the engine's default applies and nothing is emitted.
  assert.equal(
    q().match('body', 'x').rerank('embed', [1, 0, 0]).toFennecQL()[0],
    'get articles match body $1 rerank embed $2',
  );
});

// The engine refuses these too; the builder fails before a query is sent.
test('match and rerank reject the combinations that contradict', async () => {
  assert.throws(() => q().rerank('embed', [1, 0, 0]).toFennecQL(), FennecError);
  assert.throws(
    () => q().match('body', 'x').near('embed', [1, 0, 0]).toFennecQL(),
    FennecError,
  );
  // `count` runs the query, so it rejects rather than throwing. Beside it
  // `match` is a filter, and `rerank` has no ranking to reorder.
  await assert.rejects(
    () => q().match('body', 'x').rerank('embed', [1, 0, 0]).count(),
    /count cannot be used with `rerank`/,
  );
  assert.throws(
    () => q().match('body', 'x').toInsert({ title: 'a' }),
    /insert cannot be used with `match`/,
  );
});

test('near together with where and order', () => {
  const [sql, p] = q()
    .select('title')
    .where('year', '>=', 2024)
    .near('embed', [1, 2], { ef: 64 })
    .order('year', 'desc')
    .limit(10)
    .toFennecQL();
  assert.equal(
    sql,
    'get articles select title where year >= $1 near embed $2 ef 64 order year desc limit $3',
  );
  assert.deepEqual(p, [2024, [1, 2], 10]);
});

test('a path into a json field goes where a field does', () => {
  const [sql, p] = q()
    .select('title', 'meta.source.site')
    .where('meta.lang', '=', 'tr')
    .where({ 'meta.source.rank': { gte: 2 } })
    .order('meta.source.rank', 'desc')
    .toFennecQL();
  assert.equal(
    sql,
    'get articles select title, meta.source.site where meta.lang = $1 and meta.source.rank >= $2 order meta.source.rank desc',
  );
  assert.deepEqual(p, ['tr', 2]);
  // A name is still a name: no dot at either end, none twice, no path as a
  // collection.
  for (const bad of ['meta.', '.meta', 'meta..lang', 'meta.1x', 'a b']) {
    assert.throws(() => q().where(bad, 1), FennecError, bad);
  }
  assert.throws(() => from('a.b'), FennecError);
  // An object is a json field's value, bound as a parameter.
  const [w, wp] = q().toInsert({ meta: { lang: 'tr', at: new Date(0), n: [1, 2] } });
  assert.equal(w, 'put articles {meta: $1}');
  assert.deepEqual(wp, [{ lang: 'tr', at: '1970-01-01T00:00:00.000Z', n: [1, 2] }]);
  const [u] = q().where('id', 1).toUpdate({ 'meta.lang': 'en' });
  assert.match(u, /^set articles \{meta\.lang: \$1\}/);
  assert.throws(() => q().toInsert({ meta: new Map() }), FennecError);
});

test('Float32Array becomes a plain array', () => {
  const [, p] = q().near('embed', new Float32Array([1, 2, 3])).toFennecQL();
  assert.deepEqual(p, [[1, 2, 3]]);
  assert.equal(JSON.stringify(p), '[[1,2,3]]');
});

test('Date becomes ISO text', () => {
  const d = new Date('2026-09-19T12:34:56.000Z');
  const [, p] = q().where('t', '>=', d).toFennecQL();
  assert.deepEqual(p, ['2026-09-19T12:34:56.000Z']);
});

test('raw escape hatch', () => {
  const [sql, p] = q().where(raw('cosine(embed, ?) > ?', [0.1], 0.5)).toFennecQL();
  assert.equal(sql, 'get articles where cosine(embed, $1) > $2');
  assert.deepEqual(p, [[0.1], 0.5]);
});

// ----------------------------------------------------------------- writing

test('insert a single document', async () => {
  const seen = [];
  const r = await q().bind((sql, p) => (seen.push([sql, p]), { kind: 'affected', count: 1 }))
    .insert({ title: 'a', year: 2024 });
  assert.deepEqual(seen[0], ['put articles {title: $1, year: $2}', ['a', 2024]]);
  assert.equal(r, 1);
});

test('insert in bulk', async () => {
  const seen = [];
  await q().bind((sql, p) => (seen.push([sql, p]), { count: 2 }))
    .insert([{ title: 'a' }, { title: 'b' }]);
  assert.deepEqual(seen[0], ['put articles [{title: $1}, {title: $2}]', ['a', 'b']]);
});

test('update with a filter', async () => {
  const seen = [];
  await q().where('id', 3).bind((sql, p) => (seen.push([sql, p]), { count: 1 }))
    .update({ title: 'new' });
  assert.deepEqual(seen[0], ['set articles {title: $1} where id = $2', ['new', 3]]);
});

test('delete with a filter', async () => {
  const seen = [];
  await q().where('year', '<', 2000).bind((sql, p) => (seen.push([sql, p]), { count: 7 }))
    .delete();
  assert.deepEqual(seen[0], ['del articles where year < $1', [2000]]);
});

test('an unfiltered delete is rejected, all: true lets it through', async () => {
  const exec = () => ({ count: 0 });
  await assert.rejects(() => q().bind(exec).delete(), FennecError);
  await assert.rejects(() => q().bind(exec).update({ a: 1 }), FennecError);
  const seen = [];
  await q().bind((sql) => (seen.push(sql), { count: 0 })).delete({ all: true });
  assert.equal(seen[0], 'del articles');
});

/** Refused in these words, by the client: never a raw TypeError. */
const refused = (f, words) => assert.throws(f, (e) => e instanceof FennecError && (assert.equal(e.message, words), true));

// A row's id past 2^53 reads as the number it rounds to, its neighbours' too: a
// delete by it took another row, and a `put` of the row read wrote over one.
test('a write names no row by a number past 2^53', () => {
  const said = 'id is 1152921504606847000, past 2^53, where a number stands for the ids beside it too: write by the id as a BigInt, or by another field';
  const wide = 2 ** 60;
  const wheres = [['id', wide], [{ id: wide }], [{ id: { in: [5, wide] } }], ['id', '!=', wide], [{ id: { gt: 1, lte: wide } }], [or({ year: 1 }, not({ id: wide }))]];
  for (const w of wheres) {
    refused(() => q().where(...w).toDelete(), said);
    refused(() => q().where('year', 1).where(...w).limit(1).toUpdate({ year: 1 }), said);
    refused(() => q().where('year', 1).orWhere(...w).toDelete(), said);
    assert.match(q().where(...w).toFennecQL()[0], /^get articles where /);
  }
  for (const write of ['toInsert', 'toInsertNew']) refused(() => q()[write]([{ year: 1 }, { id: wide, year: 1 }]), said);
  refused(() => q().toUpsert([{ id: 1 }, { id: wide }], { year: 1 }), said);
  // As a BigInt it is the id it says; one a number holds, and any other field's, go as they are.
  assert.deepEqual(q().where({ id: { in: [5, 2n ** 60n] } }).toDelete(), ['del articles where id in [$1, $2]', [5, 2n ** 60n]]);
  assert.deepEqual(q().toInsert({ id: 2n ** 53n + 1n }), ['put articles {id: $1}', [2n ** 53n + 1n]]);
  assert.deepEqual(q().where('id', 2 ** 53 - 1).where('year', wide).toUpdate({ n: wide }), ['set articles {n: $1} where id = $2 and year = $3', [wide, 2 ** 53 - 1, wide]]);
});

// A name a write does not read is a guard its caller believes in: `{ where }`
// beside `all` deleted every row, `{ ifabsent: true }` wrote over the row it
// was to keep. Refused before anything goes, naming the one meant.
test('a write is held to the options it takes', async () => {
  const sent = [];
  const bound = q().bind((sql, params, held) => (sent.push([sql, params, held]), { kind: 'affected', count: 1 }));
  const rest = '`require`, `reason`, `returning`, `idempotencyKey`';
  refused(() => q().toDelete({ where: { x: 9 }, all: true }), `delete takes \`all\`, ${rest}, \`signal\` and \`wait\`, not \`where\``);
  refused(() => q().toUpdate({ year: 1 }, { all: true, limit: 1 }), `update takes \`all\`, ${rest}, \`signal\` and \`wait\`, not \`limit\``);
  refused(() => q().toInsert({ id: 1 }, { ifabsent: true }), `insert takes \`ifAbsent\`, ${rest} and \`signal\`, not \`ifabsent\` -- did you mean \`ifAbsent\`?`);
  refused(() => q().toInsertNew({ id: 1 }, { requires: 1 }), `insertNew takes ${rest} and \`signal\`, not \`requires\` -- did you mean \`require\`?`);
  refused(() => q().toUpsert({ id: 1 }, { n: 1 }, { ifAbsent: true }), `upsert takes ${rest} and \`signal\`, not \`ifAbsent\``);
  // What a server holds is a `set` or a `del`, never a `put`.
  refused(() => q().toInsert({ id: 1 }, { wait: 1 }), `insert takes \`ifAbsent\`, ${rest} and \`signal\`, not \`wait\``);
  for (const v of [1, 'true', 'false']) refused(() => q().toInsert({ id: 1 }, { ifAbsent: v }), `ifAbsent is true or false: ${JSON.stringify(v)}`);
  // Something else where the options go.
  for (const [v, what] of [['all', 'a string'], [true, 'a boolean'], [['all'], 'a list'], [new Map([['all', true]]), 'a Map'], [new AbortController().signal, 'an AbortSignal']]) {
    refused(() => q().toDelete(v), `delete takes its options as an object, { all, require, reason, returning, idempotencyKey, signal, wait }, not ${what}`);
  }
  for (const write of [
    () => bound.insert({ id: 1 }, { ifabsent: true }),
    () => bound.insertNew({ id: 1 }, { returnin: true }),
    () => bound.upsert({ id: 1 }, { n: 1 }, { where: 1 }),
    () => bound.update({ n: 1 }, { where: 1, all: true }),
    () => bound.delete({ where: 1, all: true }),
  ]) await assert.rejects(write, FennecError);
  assert.deepEqual(sent, []);
  // None, `null`, and a name whose value is `undefined`: options not given.
  for (const none of [undefined, null, {}, { ifAbsent: undefined, wher: undefined }, Object.assign(Object.create(null), { ifAbsent: false })]) {
    assert.equal(q().toInsert({ id: 1 }, none)[0], 'put articles {id: $1}');
  }
  assert.equal(await bound.delete({ all: true, require: 1, reason: 'one' }), 1);
  assert.equal(sent.pop()[0], "del articles require 1 else 'one'");
});

// `near(field, vector, { filter })` and `match(.., { where })` showed every
// owner's rows, and a lookup's `filter` the children it was to hide.
test('near, match and lookup are held to the options they take', () => {
  refused(() => q().near('e', [1], { filter: { owner: 1 }, limit: 1 }), 'near takes `ef` and `exact`, not `filter`: a filter is where(...)');
  refused(() => q().near('e', [1], { exct: true }), 'near takes `ef` and `exact`, not `exct` -- did you mean `exact`?');
  refused(() => q().near('e', [1], 100), 'near takes its options as an object, { ef, exact }, not a number');
  // Each name is told where it is written, and no other's place.
  const many = ': how many rows it answers is limit(n)';
  refused(() => q().near('e', [1], { limit: 5 }), `near takes \`ef\` and \`exact\`, not \`limit\`${many}`);
  refused(() => q().near('e', [1], { k: 5 }), `near takes \`ef\` and \`exact\`, not \`k\`${many}`);
  refused(() => q().match('body', 'red', { limit: 5 }), `match takes \`fuzzy\` and \`prefix\`, not \`limit\`${many}`);
  refused(() => q().near('e', [1], { metric: 'cosine' }), 'near takes `ef` and `exact`, not `metric`');
  refused(() => q().near('e', [1], { constructor: 1 }), 'near takes `ef` and `exact`, not `constructor`');
  for (const v of ['false', 1]) refused(() => q().near('e', [1], { exact: v }), `exact is true or false: ${JSON.stringify(v)}`);
  refused(() => q().match('body', 'red', { where: { owner: 1 } }), 'match takes `fuzzy` and `prefix`, not `where`: a filter is where(...)');
  refused(() => q().match('body', 'red', 'fuzzy'), 'match takes its options as an object, { fuzzy, prefix }, not a string');
  const lookup = 'lookup takes `on`, `parentKey`, `select`, `group`, `where`, `required`, `order`, `limit` and `offset`, not';
  refused(() => q().lookup('reviews', { on: 'doc', filter: { ok: true } }), `${lookup} \`filter\``);
  refused(() => q().lookup('reviews', { on: 'doc', orderBy: 'stars' }), `${lookup} \`orderBy\` -- did you mean \`order\`?`);
  for (const v of ['false', 1]) refused(() => q().lookup('reviews', { on: 'doc', required: v }), `required is true or false: ${JSON.stringify(v)}`);
  assert.equal(q().near('e', [1], { ef: undefined, exact: true }).toFennecQL()[0], 'get articles near e $1 exact');
  for (const exact of [undefined, null, false]) assert.equal(q().near('e', [1], { exact }).toFennecQL()[0], 'get articles near e $1');
  assert.equal(
    q().lookup('reviews', { on: 'doc', where: { ok: true }, required: false, limit: undefined }).toFennecQL()[0],
    'get articles lookup reviews on doc where ok = $1',
  );
});

// What shows no fields of its own read as `{}`, no condition: a promise not
// awaited, a Map and a URLSearchParams each answered every row, and beside
// another condition an update or a delete reached the rows it was to spare.
test('a condition is an object of fields, never one that shows none', () => {
  const words = (what) => `expected an object of fields as a condition, not a ${what}`;
  class Filter {
    owner = 'ada';
  }
  for (const [v, what] of [
    [Promise.resolve({ owner: 'ada' }), 'Promise: await it first'],
    [new Map([['owner', 'ada']]), 'Map'],
    [new Set(['owner']), 'Set'],
    [new URLSearchParams('owner=ada'), 'URLSearchParams'],
    [/ada/, 'RegExp'],
    [from('others').where('owner', 'ada'), 'Query'],
  ]) {
    refused(() => q().where(v), words(what));
    refused(() => q().where('x', 1).where(v).toDelete(), words(what));
    refused(() => q().where(not(v)), words(what));
    refused(() => q().orWhere(v), words(what));
    refused(() => q().lookup('reviews', { on: 'doc', where: v }), words(what));
  }
  // A call's arguments and claims went out as `{}` the same way.
  const given = (what, not) => `expected an object of fields as a call's ${what}, not a ${not}`;
  for (const [v, what] of [[Promise.resolve({ id: 1 }), 'Promise: await it first'], [new Map([['id', 1]]), 'Map']]) {
    refused(() => call('stamp', v), given('arguments', what));
    refused(() => call('stamp', {}, { claims: v }), given('claims', what));
  }
  assert.deepEqual(call('stamp', {}, { claims: { sub: 'ada' } }).toCall(), ['call stamp $1 as $2', [{}, { sub: 'ada' }]]);
  // Sequelize names its operators by symbols, `{ [Op.or]: [..] }`, which no
  // walk of an object's keys meets: every row, and beside another condition
  // the rows it was to spare.
  const Op = { or: Symbol.for('or'), ne: Symbol.for('ne') };
  const by = (what) => `expected an object of fields as ${what}: Symbol(or) is no field's name`;
  const either = { [Op.or]: [{ owner: 'ada' }, { owner: 'bo' }] };
  for (const v of [either, { x: 1, ...either }]) {
    refused(() => q().where(v), by('a condition'));
    refused(() => q().where('x', 1).where(v).toDelete(), by('a condition'));
    refused(() => q().where(not(v)), by('a condition'));
    refused(() => q().where(or(v, { y: 1 })), by('a condition'));
    refused(() => q().lookup('reviews', { on: 'doc', where: v }), by('a condition'));
    refused(() => call('stamp', v), by("a call's arguments"));
    refused(() => call('stamp', {}, { claims: v }), by("a call's claims"));
  }
  for (const spec of [{ gte: 1, [Op.ne]: 5 }, { [Op.ne]: 5 }]) refused(() => q().where({ year: spec }), 'unknown operator `Symbol(ne)` (field: year)');
  // One its owner hides is not shown, and a document's is left out as JSON
  // leaves it out: a library marks its own objects so.
  const marked = Object.defineProperty({ owner: 'ada' }, Symbol('mobx'), { value: 1, enumerable: false });
  assert.deepEqual(q().where(marked).toFennecQL(), ['get articles where owner = $1', ['ada']]);
  assert.deepEqual(q().toInsert({ owner: 'ada', [Symbol('immer')]: true, meta: { [Symbol('immer')]: true } }), ['put articles {owner: $1, meta: $2}', ['ada', {}]]);
  // A plain `{}` is no condition, and an instance with fields its fields.
  for (const none of [{}, Object.create(null)]) assert.equal(q().where(none).toFennecQL()[0], 'get articles');
  assert.deepEqual(q().where(new Filter()).toFennecQL(), ['get articles where owner = $1', ['ada']]);
});

// Of a user in no team, `or(...teams.map(...))` was no condition: every row.
test('or takes at least one condition', () => {
  const words = '`or` takes at least one condition';
  const teams = [];
  refused(() => q().where(or(...teams.map((t) => ({ team: t })))), words);
  refused(() => q().where('owner', 'ada').where(or([])).toDelete(), words);
  refused(() => q().where(not(or())), words);
  // Those which plainly are none stay none, as a search form builds them.
  for (const none of [and(), or({}), {}]) assert.equal(q().where(none).toFennecQL()[0], 'get articles');
  assert.equal(q().where(or({ team: 1 })).toFennecQL()[0], 'get articles where team = $1');
});

// `not(a, b)` was `not(a)`: a delete of every owner's rows but two took the second's.
test('not takes one condition', () => {
  const [ada, bo] = [{ owner: 'ada' }, { owner: 'bo' }];
  for (const other of [bo, or(bo), [bo], null, 'bo']) {
    refused(() => q().where(not(ada, other)).toDelete(), '`not` takes one condition: not(or(a, b)), or not(and(a, b))');
  }
  assert.deepEqual(q().where(not(or(ada, bo))).toDelete(), ['del articles where not (owner = $1 or owner = $2)', ['ada', 'bo']]);
  // `map` hands it a place and the list beside, and an argument not given is none.
  assert.deepEqual(q().where(and(...[ada, bo].map(not))).toDelete(), ['del articles where not (owner = $1) and not (owner = $2)', ['ada', 'bo']]);
  assert.equal(q().where(not(ada, undefined)).toDelete()[0], 'del articles where not (owner = $1)');
});

// The list of the fields a user may see, empty, showed them all.
test('select of an empty list is refused, and of none is every field', () => {
  const words = "select names the fields it answers, one at least: '*' is every one";
  const seen = [];
  for (const cols of [[seen], [seen, seen]]) refused(() => q().where('id', 1).select(...cols), words);
  refused(() => q().lookup('reviews', { on: 'doc', select: seen }), words);
  for (const cols of [[], ['*'], [['*']]]) assert.equal(q().select('title').select(...cols).toFennecQL()[0], 'get articles');
  assert.equal(q().select([], 'title').toFennecQL()[0], 'get articles select title');
  assert.equal(q().lookup('reviews', { on: 'doc', select: undefined }).toFennecQL()[0], 'get articles lookup reviews on doc');
});

// `JSON.stringify` writes them `null`, or leaves a member out: an update put
// it over the value stored, and a filter by one found the rows of a null.
test('a NaN, an infinity, a function and a symbol are refused where a null was sent', () => {
  const num = (what, v) => `${what} is ${v}, a number JSON cannot carry -- did you mean 'null'?`;
  const now = Date.now;
  const each = [
    [NaN, num('x', 'NaN')],
    [Infinity, num('x', 'Infinity')],
    [-Infinity, num('x', '-Infinity')],
    [now, 'x is a function -- did you mean to call it?'],
    [Symbol('x'), 'x is a symbol, which is no value'],
  ];
  for (const [v, words] of each) {
    refused(() => q().where('id', 1).toUpdate({ x: v }), words);
    refused(() => q().toInsert({ x: v }), words);
    // In a list by its place, where no `null` is meant: a vector holds none.
    refused(() => q().toInsert({ x: [1, v] }), words.replace('x is', 'x[1] is').replace(" -- did you mean 'null'?", ''));
    refused(() => q().toInsert({ x: { a: { b: v } } }), words);
    refused(() => q().where('x', v).toDelete(), words);
    refused(() => q().where('x', '!=', v).toDelete(), words);
    refused(() => q().where({ x: { in: [v, 3] } }).toDelete(), words);
    refused(() => q().where({ x: param(v) }).toDelete(), words);
    refused(() => call('stamp', { x: v }).toCall(), words.replace('x is', 'argument is'));
  }
  refused(() => q().toInsert({ x: Float32Array.of(1, NaN) }), 'x[1] is NaN, a number JSON cannot carry');
  refused(() => q().near('e', [1, NaN, 2]).toFennecQL(), 'e[1] is NaN, a number JSON cannot carry');
  // A hole is no `null` either, which JSON writes it.
  refused(() => q().toInsert({ x: [1, , 2] }), 'x[1] is undefined');
  refused(() => q().toInsert({ x: new Array(3) }), 'x[0] is undefined');
  refused(() => q().where({ x: param([, 1]) }).toDelete(), 'x[0] is undefined');
  assert.deepEqual(q().toInsert({ x: null, y: 1e300, z: -0, w: undefined, v: [null, true, 'a', [1.5]] })[1], [null, 1e300, -0, [null, true, 'a', [1.5]]]);
});

// dinero.js's money is a literal of functions, one of them `toJSON`: refused
// as the functions it holds, over HTTP and by the builder alone.
test('a value that says how it is written goes as that', () => {
  const money = { getAmount: () => 500, toJSON: () => ({ amount: 500, currency: 'EUR' }) };
  const wrote = { amount: 500, currency: 'EUR' };
  assert.deepEqual(q().toInsert({ n: 1, price: money, all: [money, { a: money }] })[1], [1, wrote, [wrote, { a: wrote }]]);
  assert.deepEqual(call('pay', { price: money }).toCall()[1], [{ price: wrote }]);
  // Its answer is a value as any, and asked once, as JSON asks: what copies
  // itself with its `toJSON` never asks again.
  const copy = { amount: 1, toJSON() { return { ...this, amount: 2 }; } };
  assert.deepEqual(q().toInsert({ price: copy, day: { toJSON: () => '2026-12-25' }, list: { toJSON: () => [1, 2] } })[1], [{ amount: 2 }, '2026-12-25', [1, 2]]);
  refused(() => q().toInsert({ price: { toJSON: () => null } }), "price writes itself as null (toJSON) -- did you mean 'null'?");
  refused(() => q().toInsert({ price: { toJSON: () => NaN } }), "price is NaN, a number JSON cannot carry -- did you mean 'null'?");
  refused(() => q().toInsert({ price: { toJSON: () => ({ pay() {} }) } }), 'price is a function -- did you mean to call it?');
  // A class's instance stays none of a builder's values, whatever it says.
  refused(() => q().toInsert({ at: new (class { toJSON() { return 1; } })() }), 'this object cannot be used as a fennecdb value (at)');
});

// Each is a part of the statement's text: inside a json field `inc(1)` was
// stored as `{"by":1}` and an `or` as its nodes, and `where(inc(1))` read
// `by = 1`.
const NOT_TEXT = [
  [expr('now()'), 'an expr() where a plain value goes'],
  [distance('loc', [1, 2]).as('m'), 'an expr() where a plain value goes'],
  [inc(1), 'an inc() where a plain value goes'],
  [raw('a = 1'), 'a condition where a plain value goes'],
  [or({ a: 1 }), 'a condition where a plain value goes'],
  [param(1), 'a param() inside a value'],
].map(([v, what]) => [v, `this object cannot be used as a fennecdb value (${what})`]);

test('what is the statement\'s text is refused where a plain value goes', () => {
  for (const [v, words] of NOT_TEXT) {
    refused(() => q().toInsert({ meta: [v] }), words);
    refused(() => q().where('id', 1).toUpdate({ meta: { a: { b: v } } }), words);
    refused(() => q().where('tags', 'has', [v]).toFennecQL(), words);
    refused(() => q().where(raw('a = ?', [v])).toDelete(), words);
    refused(() => call('stamp', { at: [v] }).toCall(), words);
  }
  refused(() => q().where('at', '>=', expr('now()')).toDelete(), NOT_TEXT[0][1]);
  refused(() => q().where(inc(1)).toDelete(), NOT_TEXT[2][1]);
  // A condition is no expression either, its text a field's own value would be.
  refused(() => q().where('id', 1).toUpdate({ n: raw('n + 1') }), NOT_TEXT[3][1]);
  refused(() => call('stamp', or({ a: 1 })), NOT_TEXT[4][1]);
  // Where each goes, and what a caller's own object may hold.
  assert.deepEqual(q().where(raw('n < ?', 3)).toUpdate({ n: inc(1), at: expr('now()'), meta: { by: 1, t: 'or' } }), [
    'set articles {n: coalesce(n, 0) + $1, at: now(), meta: $2} where n < $3',
    [1, { by: 1, t: 'or' }, 3],
  ]);
});

// A comment is to its line's end, and the builder writes one line: it took
// the `require` after it, and a delete of one row was of every row's.
test('a comment at the end of a raw or an expr ends there', () => {
  assert.deepEqual(q().where(raw('n > ? -- the open ones', 3)).toDelete({ require: 1 }), [
    'del articles where n > $1 -- the open ones\n require 1',
    [3],
  ]);
  assert.equal(q().where('a', 1).where(raw('b = 2 # two')).limit(5).toFennecQL()[0], 'get articles where a = $1 and (b = 2 # two\n) limit $2');
  assert.equal(q().order(expr('n * 2 -- twice'), 'desc').toFennecQL()[0], 'get articles order n * 2 -- twice\n desc');
  assert.equal(q().where(raw('b = 2')).toFennecQL()[0], 'get articles where b = 2');
});

test('write statements do not accept near/offset; an update and a delete pick with order/limit', async () => {
  const exec = () => ({ count: 0 });
  await assert.rejects(() => q().near('embed', [1]).bind(exec).delete({ all: true }), FennecError);
  await assert.rejects(() => q().where('a', 1).offset(1).bind(exec).delete(), FennecError);
  await assert.rejects(() => q().where('a', 1).bind(exec).insert({ a: 1 }), FennecError);
  await assert.rejects(() => q().limit(1).bind(exec).insert({ a: 1 }), FennecError);
  const seen = [];
  const answered = { columns: ['id'], rows: [{ id: 4 }] };
  const db = (sql) => (seen.push(sql), sql.includes(' returning ') ? answered : { count: 1 });
  assert.equal(await q().order('year').limit(1).bind(db).delete(), 1);
  assert.deepEqual(await q().order('year', 'desc').limit(1).bind(db).delete({ returning: true }), [{ id: 4 }]);
  assert.deepEqual(await q().where('id', 4).bind(db).update({ a: 1 }, { returning: ['id'] }), [{ id: 4 }]);
  assert.deepEqual(seen, [
    'del articles order year asc limit $1',
    'del articles order year desc limit $1 returning *',
    'set articles {a: $1} where id = $2 returning id',
  ]);
});

// --------------------------------------------------------------- execution

test('rows, first, count', async () => {
  const data = { columns: ['id'], rows: [{ id: 1 }, { id: 2 }] };
  const db = { run: (sql) => (sql.endsWith(' count') ? { rows: [{ count: 2 }] } : data) };
  assert.deepEqual(await from('t').bind(db).rows(), data.rows);
  assert.deepEqual(await from('t').bind(db).first(), { id: 1 });
  assert.equal(await from('t').bind(db).count(), 2);
  assert.equal(await from('t').bind(() => ({ columns: [], rows: [] })).first(), null);
});

test('first adds limit 1', async () => {
  const seen = [];
  await from('t').bind((sql) => (seen.push(sql), { rows: [] })).first();
  assert.equal(seen[0], 'get t limit $1');
});

test('an unbound query cannot run but still generates text', async () => {
  assert.equal(from('t').toFennecQL()[0], 'get t');
  await assert.rejects(() => from('t').rows(), FennecError);
});

// ---------------------------------------------------------------- security

test('names are validated -- the injection boundary', () => {
  assert.throws(() => from('t; drop collection x'), FennecError);
  assert.throws(() => q().select('a, b'), FennecError);
  assert.throws(() => q().where('a or 1=1', 1), FennecError);
  assert.throws(() => q().order('a desc'), FennecError);
  assert.throws(() => q().near('a b', [1]), FennecError);
});

test('unicode identifiers are valid', () => {
  // The lexer accepts any Unicode letter, not just ASCII.
  assert.equal(from('páginas').where('año', 2024).toFennecQL()[0],
    'get páginas where año = $1');
  assert.equal(from('livres').select('résumé').toFennecQL()[0], 'get livres select résumé');
});

test('a text value is never embedded in the query text', () => {
  const [sql, p] = q().where('title', '"; del articles; --').toFennecQL();
  assert.equal(sql, 'get articles where title = $1');
  assert.deepEqual(p, ['"; del articles; --']);
});

test('limit must be a whole number', () => {
  assert.throws(() => q().limit(-1), FennecError);
  assert.throws(() => q().limit(1.5), FennecError);
  assert.throws(() => q().near('e', [1], { ef: -3 }), FennecError);
});

test('undefined does not silently become null', () => {
  assert.throws(() => q().where('a', undefined).toFennecQL(), FennecError);
});

test('an empty in is rejected', () => {
  assert.throws(() => q().where('a', 'in', []), FennecError);
});

// -------------------------------------------------------------- immutability

test('a query is immutable and can be branched', () => {
  const base = q().where('year', '>=', 2024);
  const a = base.where('tags', 'has', 'rust');
  const b = base.limit(3);
  assert.equal(base.toFennecQL()[0], 'get articles where year >= $1');
  assert.equal(a.toFennecQL()[0], 'get articles where year >= $1 and tags has $2');
  assert.equal(b.toFennecQL()[0], 'get articles where year >= $1 limit $2');
  assert.ok(a instanceof Query);
});

test('the conditional filter pattern', () => {
  const build = (f) => {
    let x = q().select('title');
    if (f.year) x = x.where('year', '>=', f.year);
    if (f.tag) x = x.where('tags', 'has', f.tag);
    return x.limit(20).toFennecQL();
  };
  assert.deepEqual(build({}), ['get articles select title limit $1', [20]]);
  assert.deepEqual(build({ year: 2024 }), [
    'get articles select title where year >= $1 limit $2', [2024, 20],
  ]);
  assert.deepEqual(build({ year: 2024, tag: 'rust' }), [
    'get articles select title where year >= $1 and tags has $2 limit $3',
    [2024, 'rust', 20],
  ]);
});

// ---------------------------------------------------------------- end to end
//
// Checks that the generated text really parses and gives the right answer.
// Skipped when `web/fennec.wasm` is missing (`make wasm` produces it).

import { readFile } from 'node:fs/promises';
import { spawnSync } from 'node:child_process';

const wasm = await readFile(new URL('./fennec.wasm', import.meta.url)).catch(() => null);
needs(['web/fennec.wasm', wasm, 'make wasm']);

// A Cloudflare Worker imports a `.wasm` file compiled, and cannot compile
// bytes at run time: `open` takes the module that way too, and the database
// it opens is the one the bytes open.
test('open takes a compiled module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const images = [];
  for (const src of [wasm, new WebAssembly.Module(wasm)]) {
    const db = await Fennec.open(src);
    db.run('create collection t (a int, e vector<2> @hnsw(cosine))');
    db.run('put t [{a: 1, e: [1, 0]}, {a: 2, e: [0, 1]}]');
    assert.equal(db.rows('get t select a near e [0.9, 0.1] limit 1')[0].a, 1);
    images.push(db.snapshot());
    db.close();
  }
  assert.deepEqual(images[0], images[1]);
});

test('an update works out its values over the row, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection hits (key text @hash, n int, at timestamp)');
  db.run('put hits [{key: "a"}, {key: "b", n: 5}]');
  const hits = db.from('hits');
  for (let i = 0; i < 3; i++) assert.equal(await hits.where('key', 'a').update({ n: inc(1) }), 1);
  assert.equal(await hits.where('key', 'b').update({ n: expr('n * ? - 1', 2) }), 1);
  assert.deepEqual(await hits.select('key', 'n').order('key').rows(), [{ key: 'a', n: 3 }, { key: 'b', n: 9 }]);
  // now() is the time the module is handed, which it has no clock of its own for.
  const before = Date.now();
  await hits.where('key', 'a').update({ at: expr('now() + ?', 1000) });
  const at = Date.parse((await hits.where('key', 'a').first()).at);
  assert.ok(at >= before + 1000 && at <= Date.now() + 1000, `${at}`);
  // Overflow is refused, and nothing written.
  db.run('set hits {n: 9223372036854775807} where key = "b"');
  await assert.rejects(hits.where('key', 'b').update({ n: inc(1) }), /overflows/);
  // A compare-and-set answers 1 when it matched, 0 when the value moved.
  assert.equal(db.run('set hits {n: 0} where key = $1 and n = $2', ['a', 3]).count, 1);
  assert.equal(db.run('set hits {n: 0} where key = $1 and n = $2', ['a', 3]).count, 0);
});

test('a number past an int\'s range is refused naming its field, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (n int, xs [int])');
  const past = (field, at) => {
    const element = at === undefined ? '' : `, element ${at}`;
    return new RegExp(`field \`${field}\`${element}: an int is from -9223372036854775808 to 9223372036854775807`);
  };
  // JavaScript writes 2 ** 63 as 9223372036854775808, past the range, and
  // -(2 ** 63) as -9223372036854776000: an int past 2 ** 53 goes as text.
  for (const n of [1e300, -1e300, 2 ** 63, -(2 ** 63)]) {
    assert.throws(() => db.run('put t {n: $1}', [n]), past('n'), `${n}`);
    await assert.rejects(db.from('t').insert({ n }), past('n'), `${n}`);
  }
  assert.throws(() => db.run('put t {n: -1e300}'), past('n'));
  assert.throws(() => db.run('put t {n: 9223372036854775808}'), /invalid integer/);
  // A list's elements are read as written and refused as a scalar is,
  // naming the element: JavaScript holds neither end, its -(2 ** 63) and
  // 2 ** 63 past them, where their f32s were once taken for the ends.
  assert.throws(() => db.run('put t {xs: $1}', [[1, 1e20]]), past('xs', 1));
  assert.throws(() => db.run('put t {xs: [-1e20]}'), past('xs', 0));
  await assert.rejects(db.from('t').insert({ xs: [1e20] }), past('xs', 0));
  assert.throws(() => db.run('put t {xs: $1}', [[-(2 ** 63), 2 ** 63]]), past('xs', 0));
  assert.throws(() => db.run('put t {xs: $1}', [[1, 2 ** 63]]), past('xs', 1));
  assert.equal(db.rows('get t count')[0].count, 0);
  db.run('put t {xs: [-9223372036854775808, 9223372036854775807]}');
  assert.deepEqual(db.rows('get t select xs')[0].xs, [-(2 ** 63), 2 ** 63]);
  db.run('put t [{n: 9223372036854775807}, {n: -9223372036854775808}]');
  assert.equal(db.rows('get t where n = 9223372036854775807 or n = -9223372036854775808 count')[0].count, 2);
  db.close();
});

// A page's parameters are doubles, so the module meets a number past a
// float's range in a statement's text: refused naming it, where it read as
// an infinity (written back as null) or 0; the ends of the range read.
test('a number past a float\'s range is refused naming it, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (x float, xs [float])');
  const large = 'is past a float\'s range: a float is at most 1.7976931348623157e308 either side of 0';
  const small = 'is past a float\'s range: a float is 0 or at least 5e-324 either side of 0';
  const refused = (text, says) => assert.throws(() => db.run(text), (e) => e.message.includes(says), text);
  refused('put t {x: 1e400}', `position 10: number \`1e400\` ${large}`);
  refused('put t {x: -1e-400}', `position 10: number \`-1e-400\` ${small}`);
  refused('put t {xs: [0.5, 2e999]}', `position 17: number \`2e999\` ${large}`);
  refused('get t where x > 1e309', `position 16: number \`1e309\` ${large}`);
  assert.equal(db.rows('get t count')[0].count, 0);
  db.run('put t [{x: 1.7976931348623157e308}, {x: -5e-324}, {x: 0e-999}]');
  assert.deepEqual(db.rows('get t select x').map((r) => r.x), [1.7976931348623157e308, -5e-324, 0]);
  db.close();
});

test('an [int] and a [float] keep their numbers as written, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection l (xs [int], fs [float], e vector<2>)');
  // Handed over as f32s, 16777217 was 16777216 and 0.1 0.10000000149011612:
  // the module asks for such a list as JSON, the vector stays apart.
  const put = 'put l {xs: $1, fs: $2, e: $3}';
  db.run(put, [[16777217, -16777217, 2 ** 53], [0.1, 19.99], [0.5, 0.25]]);
  db.run(put, [[1, 2], new Float64Array([0.1]), new Float32Array([0.5, 0.25])]);
  db.run('put l {xs: [16777217], fs: [0.1]}');
  await db.from('l').insert({ xs: [9007199254740991], fs: [0.2, 3] });
  assert.deepEqual(db.rows('get l select xs, fs, e order id'), [
    { xs: [16777217, -16777217, 2 ** 53], fs: [0.1, 19.99], e: [0.5, 0.25] },
    { xs: [1, 2], fs: [0.1], e: [0.5, 0.25] },
    { xs: [16777217], fs: [0.1], e: null },
    { xs: [9007199254740991], fs: [0.2, 3], e: null },
  ]);
  assert.deepEqual(db.rows('get l select id where xs = $1', [[16777217]]).map((r) => r.id), [3]);
  assert.deepEqual(db.rows('get l select id where fs = [0.1] order id').map((r) => r.id), [2, 3]);
  db.close();
});

test('an int and a float compare by their true values, through every index, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (n int, h int @hash, u int @unique, s int @sorted, a int, z int, m json, @sorted(a, z))');
  db.run('create index on t (m.h) @hash');
  // 2^60 - 1, 2^60, 2^60 + 1 and 2^60 + 128 each round to the float 2^60,
  // which equals only the second: written as text, as JavaScript cannot
  // hold them.
  for (const n of ['1152921504606846975', '1152921504606846976', '1152921504606846977', '1152921504606847104']) {
    db.run(`put t {n: ${n}, h: ${n}, u: ${n}, s: ${n}, a: ${n}, z: 0, m: {h: ${n}}}`);
  }
  const ids = (sql) => db.rows(sql).map((r) => r.id);
  for (const field of ['n', 'h', 'u', 's', 'a', 'm.h']) {
    assert.deepEqual(ids(`get t select id where ${field} = 1152921504606846976.0`), [2], field);
    assert.deepEqual(ids(`get t select id where ${field} > 1152921504606846976.0 order id`), [3, 4], field);
    assert.deepEqual(ids(`get t select id where ${field} in [1152921504606846976.0, 7.5] order id`), [2], field);
    // 2^63 is past every int, -2^63 the least of them.
    assert.equal(db.rows(`get t where ${field} >= 9223372036854775808.0 count`)[0].count, 0, field);
    assert.equal(db.rows(`get t where ${field} > -9223372036854775808.0 count`)[0].count, 4, field);
  }
  // A json field holding both kinds is put in their true order, and its
  // greatest is the int past the float.
  db.run('create collection o (v json)');
  db.run('put o [{v: 1152921504606846977}, {v: 1152921504606846976.0}, {v: 1152921504606846975}]');
  assert.deepEqual(ids('get o select id order v'), [3, 2, 1]);
  assert.equal(db.rows('get o where v > 1152921504606846976.0 count')[0].count, 1);
  db.close();
});

test('a NaN equals a NaN and is above every number, through every index, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (x float, xh float @hash, xs float @sorted, a float, z int, @sorted(a, z))');
  // JSON carries no NaN; a vector function over an infinity makes one:
  // `1e39` is past every f32, and inf * 0 is NaN.
  const nan = 'dot([1e39], [0])';
  for (const v of ['3.5', nan, '1e300', nan, '-2']) {
    db.run(`put t {x: ${v}, xh: ${v}, xs: ${v}, a: ${v}, z: 0}`);
  }
  const ids = (sql) => db.rows(sql).map((r) => r.id);
  for (const [field, rest] of [['x', ''], ['xh', ''], ['xs', ''], ['a', ', z']]) {
    assert.deepEqual(ids(`get t select id order ${field}${rest}`), [5, 1, 3, 2, 4], field);
    assert.deepEqual(ids(`get t select id order ${field} desc${rest}`), [2, 4, 3, 1, 5], field);
    assert.deepEqual(ids(`get t select id where ${field} > 5 order id`), [2, 3, 4], field);
    assert.deepEqual(ids(`get t select id where ${field} = ${nan} order id`), [2, 4], field);
    assert.deepEqual(ids(`get t select id where ${field} < ${nan} order id`), [1, 3, 5], field);
  }
  // Written out as JSON writes an infinity: null.
  assert.equal(db.rows('get t select x where id = 2')[0].x, null);
  assert.equal(db.rows('get t select xh, count(*) as n group xh').length, 4);
  assert.equal(db.rows('get t select count(distinct x) as d')[0].d, 4);
  db.run('create collection u (x float @unique)');
  db.run(`put u {x: ${nan}}`);
  assert.throws(() => db.run(`put u {x: ${nan}}`), /holds NaN already/);
  // A list's zero is one value as a float's is: one group, one distinct
  // value, one key of `@hash` and of `@unique`.
  db.run('create collection l (xs [float], xh [float] @hash, xu [float] @unique)');
  db.run('put l {xs: [-0.0, 1], xh: [-0.0, 1], xu: [-0.0, 1]}');
  assert.throws(() => db.run('put l {xu: [0.0, 1]}'), /unique/);
  db.run('put l {xs: [0.0, 1], xh: [0.0, 1]}');
  for (const f of ['xs', 'xh']) {
    assert.equal(db.rows(`get l select ${f}, count(*) as n group ${f}`).length, 1, f);
    assert.equal(db.rows(`get l select count(distinct ${f}) as d`)[0].d, 1, f);
  }
  db.close();
});

test('a number from 2^53 on is read by the module as the double it is, and finds its rows', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection f (x float, xh float @hash, xs float @sorted, m json)');
  db.run('create index on f (m.h) @hash');
  db.run('create index on f (m.s) @sorted');
  // The float 2^60, twice: written as a float, and through a parameter.
  db.run('put f {x: 1152921504606846976.0, xh: 1152921504606846976.0, xs: 1152921504606846976.0, m: {h: 1152921504606846976.0, s: 1152921504606846976.0}}');
  db.run('put f {x: $1, xh: $1, xs: $1, m: $2}', [2 ** 60, { h: 2 ** 60, s: 2 ** 60 }]);
  await db.from('f').insert({ x: -(2 ** 60), xh: -(2 ** 60), xs: -(2 ** 60), m: { h: -(2 ** 60), s: -(2 ** 60) } });
  for (const field of ['x', 'xh', 'xs', 'm.h', 'm.s']) {
    // `JSON.stringify(2 ** 60)` is `1152921504606847000`: read as that
    // int, it found neither row; the module reads it as the double.
    assert.equal(db.rows(`get f where ${field} = $1 count`, [2 ** 60])[0].count, 2, field);
    assert.equal(db.rows(`get f where ${field} = $1 count`, [-(2 ** 60)])[0].count, 1, field);
    assert.equal(await db.from('f').where(field, 2 ** 60).count(), 2, field);
    // A row read back finds itself.
    for (const row of db.rows(`get f select ${field} as v`)) {
      assert.ok(db.rows(`get f where ${field} = $1 count`, [row.v])[0].count >= 1, `${field} ${row.v}`);
    }
  }
  db.close();
});

// The page's `run` hands its parameters over by `JSON.stringify`, which
// throws at a BigInt; and the module reads an int no double holds as the
// double it rounds to, as a number's shortest digits are one, so the digits
// alone would have found 2^53's row by 2^53 + 1.
test('a BigInt is read by the module as every digit of its int', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async (t) => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  const big = 2n ** 53n + 1n;
  db.run('create collection t (k text, n int @hash, x float, j json, xs [int], v vector<2>)');
  const keys = (rows) => rows.map((r) => r.k).join();
  const all = async () => {
    db.run('del t where true');
    db.run('put t {k: $1, n: $2}', ['small', 5n]);
    db.run('put t {k: $1, n: $2}', ['even', 2 ** 53]);
    db.run('put t {k: $1, n: $2}', ['odd', big]);
    db.run('put t {k: $1, n: $2}', ['max', 2n ** 63n - 1n]);
    // Each number beside one is the int it is, never its shortest digits.
    db.run('put t {k: $1, j: $2, xs: $3}', ['deep', { a: [big, 2 ** 60, 0.5] }, [1n, big, 2 ** 60]]);
    db.run('put t {k: $1, v: $2, x: $3}', ['vector', [1n, 2.5], 3n]);
    await db.from('t').insert([{ k: 'built', n: big - 2n }, { k: 'typed', xs: new BigInt64Array([7n, -big]) }]);
    // Asked with the digits in the text, which no JavaScript number wrote.
    for (const [cond, want] of [
      ['n = 5', 'small'],
      ['n = 9007199254740992', 'even'],
      ['n = 9007199254740993', 'odd'],
      ['n = 9223372036854775807', 'max'],
      ['n = 9007199254740991', 'built'],
      ['xs has 9007199254740993', 'deep'],
      ['xs has 1152921504606846976', 'deep'],
      ['j.a has 9007199254740993', 'deep'],
      ['j.a has 1152921504606846976', 'deep'],
      ['xs has -9007199254740993', 'typed'],
      ['x = 3', 'vector'],
    ]) {
      assert.equal(keys(db.rows(`get t select k where ${cond}`)), want, cond);
    }
    assert.equal(keys(db.rows('get t select k where n = $1', [big])), 'odd');
    assert.equal(keys(db.rows('get t select k where n = $1', [2 ** 53])), 'even');
    assert.equal(keys(await db.from('t').select('k').where('n', big).rows()), 'odd');
    assert.equal(keys(await db.from('t').select('k').where('n', 'in', [5n, big]).order('n').rows()), 'small,odd');
    await db.from('t').where('k', 'small').update({ n: inc(big) });
    assert.equal(keys(db.rows('get t select k where n = 9007199254740998')), 'small');
    const { results } = await db.batch([['set t {n: $1} where k = "small"', [big + 2n]], ['get t select k where n = $1', [big + 2n]]]);
    assert.equal(keys(results[1].rows), 'small');
  };
  await all();

  const past = 2n ** 63n;
  assert.throws(() => db.run('put t {n: $1}', [past]), { message: `value is ${past}, past a 64-bit int, the widest integer fennecdb holds` });
  // What a run refuses beside it is refused as before.
  assert.throws(() => db.run('put t {n: $1, x: $2}', [5n, NaN]), { message: "value is NaN, a number JSON cannot carry -- did you mean 'null'?" });
  const loop = [5n];
  loop.push(loop);
  assert.throws(() => db.run('put t {j: $1}', [loop]), { name: 'TypeError', message: /circular/ });
  // A batch's lists told apart, one of them holding a value its text does not name.
  await assert.rejects(db.batch([['put t {k: $1}', ['a', big]], ['put t {k: $1}', ['a', big]]]), /batch line 1: 2 parameters were given and the text does not name `\$2`/);
  await db.batch([['put t {k: $1}', ['shared', big]], ['put t {n: $2}', ['shared', big]]]);

  // A typed array of them is a list of its ints, as the builder and a server
  // are sent it: no `f32`s, which a list is handed over as.
  db.run('put t {k: $1, xs: $2, v: $3}', ['list', BigInt64Array.of(7n, -big - 2n), BigUint64Array.of(3n, 4n)]);
  assert.equal(keys(db.rows('get t select k where xs has -9007199254740995 and v = [3, 4]')), 'list');
  assert.throws(() => db.run('put t {xs: $1}', [BigUint64Array.of(1n, past)]), { message: `value[1] is ${past}, past a 64-bit int, the widest integer fennecdb holds` });

  // An app that gave the type a `toJSON`, as MDN shows, has one go as that
  // writes it: its rows hold the text, and are found by it.
  t.after(() => delete BigInt.prototype.toJSON);
  BigInt.prototype.toJSON = function () {
    return this.toString();
  };
  db.run('create collection s (sid text @hash, j json, n int)');
  db.run('put s {sid: $1, j: $2}', [big, { a: [big] }]);
  await db.from('s').insert({ sid: big + 2n, j: { a: big } });
  assert.deepEqual(db.rows('get s select sid, j order sid'), [
    { sid: '9007199254740993', j: { a: ['9007199254740993'] } },
    { sid: '9007199254740995', j: { a: '9007199254740993' } },
  ]);
  assert.equal(db.rows('get s where sid = $1', [big]).length, 1);
  assert.equal(await db.from('s').where('sid', big).count(), 1);
  BigInt.prototype.toJSON = function () {
    return Number(this);
  };
  db.run('put s {n: $1}', [7n]);
  assert.equal(db.rows('get s where n = 7').length, 1);
  db.close();
});

test('an insert if absent says whether it wrote, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection locks (name text @unique, owner text, at timestamp @ttl(30s))');
  const locks = db.from('locks');
  const take = (owner) => locks.insert({ name: 'job', owner, at: expr('now()') }, { ifAbsent: true });
  assert.equal(await take('a'), 1);
  assert.equal(await take('b'), 0);
  assert.equal((await locks.first()).owner, 'a');
});

// A limit picks the rows an ungrouped aggregate folds, so the one `first`
// added counted one row of three.
test('first over an ungrouped aggregate is the one row it answers', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  try {
    db.run('create collection orders (km int, at int)');
    db.run('put orders [{km: 10, at: 1}, {km: 5, at: 2}, {km: 20, at: 3}]');
    const total = db.from('orders').select('count(*)', 'sum(km)');
    assert.deepEqual(await total.first(), { count: 3, 'sum(km)': 35 });
    // A limit the caller wrote stays the caller's.
    assert.deepEqual(await total.order('at', 'desc').limit(2).first(), { count: 2, 'sum(km)': 25 });
    // Grouped, and with no aggregate, the first row of several.
    assert.deepEqual(await db.from('orders').select('at', 'count(*)').group('at').order('at', 'desc').first(), { at: 3, count: 1 });
    assert.equal((await db.from('orders').order('km').first()).km, 5);
  } finally {
    db.close();
  }
});

// Bare, the `or` in it took the rows the other condition had left out: a
// delete of one owner's took everyone's.
test('a raw beside another condition narrows it, whatever it holds', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  try {
    db.run('create collection docs (owner text, x int)');
    db.run('put docs [{id: 1, owner: "ada", x: 2}, {id: 2, owner: "bo", x: 2}, {id: 3, owner: "bo", x: 3}, {id: 4, owner: "ada", x: 4}]');
    const ada = db.from('docs').where('owner', 'ada').where(raw('x = ? or x = ?', 2, 3));
    assert.deepEqual((await ada.select('id').rows()).map((r) => r.id), [1]);
    assert.equal(await ada.delete(), 1);
    assert.deepEqual(db.rows('get docs select id order id').map((r) => r.id), [2, 3, 4]);
    // A clause is no condition: refused where it ended the statement unread.
    await assert.rejects(() => db.from('docs').where('owner', 'bo').where(raw('x > 0 limit 1')).rows(), /expected `\)`/);
  } finally {
    db.close();
  }
});

// A number a statement writes is read as written or refused naming its
// range, here as natively: the module's `usize` is 32 bits, and `as usize`
// kept the low ones -- `fuse candidates 4294967297` was 1, past the 10 000 a
// native build refuses, and `vector<4294967297>` a `vector<1>` that took
// `[0.5]`.
test('a number past 32 bits is refused in the module, never cut to its low bits', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection d (body text @text, e vector<2> @hnsw(cosine, m=2, ef_construction=8))');
  db.run('put d [{body: "rust db", e: [1, 0]}, {body: "rust", e: [0, 1]}]');
  const fuse = 'get d match body "rust" near e [1, 0] fuse';
  for (const [sql, says] of [
    ['create collection v (e vector<4294967297>)', "a vector's dimension is 1 to 1000000000, not 4294967297"],
    ['create collection v (e vector<1000000001>)', "a vector's dimension is 1 to 1000000000, not 1000000001"],
    ['create collection v (s sparse<4294967297>)', "a vector's dimension is 1 to 1000000000, not 4294967297"],
    ['create table v (e vector(4294967297))', "`e`: a vector's dimension is 1 to 1000000000"],
    // A list of them too, as the module reads a file's schema back: taken, its
    // image was refused as damage at the next restore.
    ['create table v (e vector(1000000001)[])', "`e`: a vector's dimension is 1 to 1000000000, not 1000000001"],
    ['create collection v (e vector<2> @hnsw(m=4294967298))', '`m` is 2 to 32767, not 4294967298'],
    ['create collection v (e vector<2> @hnsw(ef_construction=4294967300))', '`ef_construction` is 4 to 4294967295, not 4294967300'],
    [`${fuse} candidates 4294967297`, '`candidates` is 1 to 10000, not 4294967297'],
    [`${fuse} candidates 4294967296`, '`candidates` is 1 to 10000, not 4294967296'],
    [`${fuse} candidates 20000`, '`candidates` is 1 to 10000, not 20000'],
    [`${fuse} k 99999999999`, '`k` is 0 to 1000000, not 99999999999'],
    ['get d match body "rust" rerank e [1, 0] candidates 4294967297', '`candidates` is 1 to 10000, not 4294967297'],
    ['get d select snippet(body, 4294967297) match body "rust"', "a snippet's length in words is 1 to 4294967295, not 4294967297"],
    ['get d near e [1, 0] ef 4294967297', '`ef` is 1 to 4294967295, not 4294967297'],
    ['select body from d order by 4294967297', 'the list holds 1'],
  ]) {
    assert.throws(() => db.run(sql), (e) => e.message.includes(says) || assert.fail(`${sql}: ${e.message}`));
  }
  // Nothing of the refused ones was made, and what was written is what is described.
  assert.deepEqual(db.schemas().map((s) => s.name), ['d']);
  assert.match(db.describe('fennecql').fennecql, /vector<2> @hnsw\(cosine, m=2, ef_construction=8, /);
  assert.equal(db.rows(`${fuse} k 1000000 candidates 10000 limit 2`).length, 2);
  assert.equal(db.rows('get d near e [1, 0] ef 4294967295 limit 1')[0].body, 'rust db');
  // SQL's `with (..)` at pgvector's floor is described as an `@hnsw(..)`
  // that reads back as it: one floor, 4, for both and a declaration.
  db.run('create table p (e vector(2))');
  db.run('create index on p using hnsw (e vector_l2_ops) with (m = 2, ef_construction = 4)');
  const described = db.describe('fennecql').fennecql;
  assert.match(described, /e vector<2> @hnsw\(l2, m=2, ef_construction=4, /);
  const again = await Fennec.open(wasm);
  for (const statement of described.split('\n').filter(Boolean)) again.run(statement);
  assert.equal(again.describe('fennecql').fennecql, described);
  const plan = again.checkSchema(db.describe('fennecql'));
  assert.deepEqual([plan.statements, plan.refusals], [[], []]);
});

test('a text index beside a unique one, in the module: both answer, the unique one refusing every write', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  // Kept as the last one written, `@unique @text` was a text index alone.
  db.run('create collection a (email text nocase @unique @text, tag text @text @hash)');
  db.run('insert a {email: "x@y.z", tag: "red fox"}');
  db.run('insert a {email: "p@q.r", tag: "blue"}');
  for (const sql of ['insert a {email: "X@y.z"}', 'put a {email: "x@y.z"}', 'put a {id: 2, email: "x@Y.z"}', 'set a {email: "x@y.z"} where id = 2']) {
    assert.throws(() => db.run(sql), /is unique/, sql);
  }
  assert.throws(() => db.run('put a $1', [[{ email: 'x@y.Z' }]]), /is unique/);
  await assert.rejects(db.from('a').insert({ email: 'X@Y.Z' }), /is unique/);
  const refused = await db.batch([['insert a {email: $1}', ['n@x.y']], ['insert a {email: $1}', ['N@x.y']]]).catch((e) => e);
  assert.equal(refused.at, 1);
  assert.equal(db.rows('get a count')[0].count, 2);
  // The upsert finds the row by its unique value.
  assert.equal(db.run('put a {email: "X@Y.Z", tag: "green"} if absent else set {tag: new.tag}').count, 1);
  assert.deepEqual(db.rows('get a select tag where id = 1'), [{ tag: 'green' }]);
  assert.deepEqual(db.rows('get a select id match email "p"').map((r) => r.id), [2]);
  assert.deepEqual(db.rows('get a select id match tag "green"').map((r) => r.id), [1]);
  // Both in every schema answer, and in the FennecQL that makes it.
  const text = 'text(k1=0.9, b=0.4)';
  assert.deepEqual(db.schemas()[0].fields.map((f) => [f.name, f.index, f.also]), [['email', 'unique', text], ['tag', 'hash', text]]);
  assert.equal(db.describe('fennecql').fennecql, `create collection a (email text nocase @unique @${text}, tag text @hash @${text})\n`);
  // Any other second index is refused where it is declared.
  assert.throws(() => db.run('create collection b (k text @unique @sorted)'), /`k` has two indexes it cannot keep together/);
  db.close();
});

test('points in the module: kept as written, a radius, a box and the nearest', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection places (name text, loc geo @geo)');
  const places = db.from('places');
  // A point handed as an array goes as JSON where a vector would go as
  // f32s: 179.999999999 is 180 as an f32.
  await places.insert([
    { name: 'brandenburg', loc: [13.377704, 52.516275] },
    { name: 'alex', loc: [13.413215, 52.521918] },
    { name: 'date line', loc: [179.999999999, -17.7] },
    { name: 'nowhere' },
  ]);
  db.run('put places {name: "text", loc: [-179.999999999, -17.7]}');
  assert.deepEqual((await places.where('name', 'date line').first()).loc, [179.999999999, -17.7]);
  assert.deepEqual(db.rows('get places select loc where name = "text"')[0].loc, [-179.999999999, -17.7]);
  const near = await places
    .select('name', distance('loc', [13.4, 52.52]).as('m'))
    .where({ loc: { distance: { from: [13.4, 52.52], lte: 2000 } } })
    .near('loc', [13.4, 52.52])
    .rows();
  assert.deepEqual(near.map((r) => r.name), ['alex', 'brandenburg']);
  // The score is the distance as an f32, written as the shortest text of one.
  for (const r of near) assert.equal(Math.fround(r._score), Math.fround(r.m));
  const crossing = await places.where({ loc: { within: [179.9, -18, -179.9, -17] } }).order('name').rows();
  assert.deepEqual(crossing.map((r) => r.name), ['date line', 'text']);
  // The two points either side of the antimeridian are 0.2 mm apart.
  const [{ m }] = db.rows('get places select distance(loc, [179.999999999, -17.7]) as m where name = "text"');
  assert.ok(m > 0 && m < 0.001, `${m}`);
  db.close();
});

test('in $1 takes a list parameter in the module, its numbers as written', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection products (sku text @hash, x float, name text)');
  db.run('put products {id: 16777216, sku: "s1", x: 0.1, name: "a"}');
  db.run('put products {id: 16777217, sku: "s2", x: 0.2, name: "b"}');
  db.run('put products {id: 3, sku: "s3", x: 0.3, name: "c"}');
  const names = (sql, params) => db.rows(sql, params).map((r) => r.name);
  // A list of numbers goes into the module as a vector's f32s
  // (`vectorsApart`), where 16777217 is 16777216 and 0.1 is 0.10000000149:
  // an `in` list is handed again as JSON, read as written.
  assert.deepEqual(names('get products select name where id in $1', [[16777217, 3]]), ['c', 'b']);
  assert.deepEqual(names('get products select name where id not in $1', [[16777216]]), ['c', 'b']);
  assert.deepEqual(names('get products select name where x in $1', [[0.1, 7]]), ['a']);
  assert.deepEqual(names('select name from products where id = any($1)', [[16777217]]), ['b']);
  assert.deepEqual(names('get products select name where sku in $1', [['s1', 's3']]), ['c', 'a']);
  assert.deepEqual(names('get products select name where id in $1', [[]]), []);
  assert.throws(() => db.rows('get products where id in $1', [5]), /`in \$1` takes a list, and \$1 is of type int/);
  db.close();
});

test('a text whose list the module asked for as JSON sends it so at once after', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  // The module's calls counted: each a statement's text and parameters read.
  let calls = 0;
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (src, imports) => {
    const made = await instantiate(src, imports);
    const real = (made instanceof WebAssembly.Instance ? made : made.instance).exports;
    const query = real.fennec_query;
    const exports = {
      ...real,
      fennec_query(a, b, c, d, e, f, g, h) {
        calls++;
        return query(a, b, c, d, e, f, g, h);
      },
    };
    return { instance: { exports } };
  };
  let db;
  try {
    db = await Fennec.open(wasm);
  } finally {
    WebAssembly.instantiate = instantiate;
  }
  db.run('create collection p (n int, meta json)');
  db.run('put p {id: 16777217, n: 1}');
  const ids = (sql, params) => db.rows(sql, params).map((r) => r.id);
  const sql = 'get p select id where id in $1';
  // The first run: sent apart as f32s, refused, sent again as JSON.
  calls = 0;
  assert.deepEqual(ids(sql, [[16777217]]), [16777217]);
  assert.equal(calls, 2);
  // After, the text sends its list as JSON at once, typed or not.
  for (const list of [[16777217, 5], new Float64Array([16777217])]) {
    calls = 0;
    assert.deepEqual(ids(sql, [list]), [16777217]);
    assert.equal(calls, 1);
  }
  // A place the module names beside those sent as JSON already is added.
  const two = 'get p select id where id in $1 and meta not in [$2]';
  ids(two, [[1], 'x']);
  calls = 0;
  ids(two, [[16777217], [3]]);
  assert.equal(calls, 2);
  calls = 0;
  ids(two, [[16777217], [3]]);
  assert.equal(calls, 1);
  // A run with no list asks once, as it did.
  calls = 0;
  assert.deepEqual(ids('get p select id where id = $1', [16777217]), [16777217]);
  assert.equal(calls, 1);
  db.close();
});

test('a list each of whose numbers an f32 holds goes over apart and is never asked for', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  let calls = 0;
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (src, imports) => {
    const made = await instantiate(src, imports);
    const real = (made instanceof WebAssembly.Instance ? made : made.instance).exports;
    const query = real.fennec_query;
    // Its arguments named: `run` hands vectors apart only to a
    // `fennec_query` of more than five.
    const exports = {
      ...real,
      fennec_query(a, b, c, d, e, f, g, h) {
        calls++;
        return query(a, b, c, d, e, f, g, h);
      },
    };
    return { instance: { exports } };
  };
  let db;
  try {
    db = await Fennec.open(wasm);
  } finally {
    WebAssembly.instantiate = instantiate;
  }
  db.run('create collection l (xs [int], fs [float], e vector<2>)');
  const put = 'put l {xs: $1, fs: $2, e: $3}';
  // Marked exact, its place's top bit set, and taken as it came: one call,
  // 2^24 an int all the same, and a vector of tenths beside it.
  calls = 0;
  db.run(put, [[1, -2, 16777216], new Float64Array([0.5, 0.25]), [0.1, 0.2]]);
  assert.equal(calls, 1);
  // One an f32 does not hold is asked for as JSON.
  calls = 0;
  db.run(put, [[3], [0.1], new Float32Array([1, 2])]);
  assert.equal(calls, 2);
  const rows = db.rows('get l select xs, fs order id');
  assert.deepEqual(rows.map((r) => r.xs), [[1, -2, 16777216], [3]]);
  assert.deepEqual(rows.map((r) => r.fs), [[0.5, 0.25], [0.1]]);
  db.close();
});

test('a write that misses its require puts its run back, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection accounts (name text @unique, balance int)');
  db.run('put accounts [{name: "a", balance: 100}, {name: "b", balance: 0}]');
  const [debit] = db.from('accounts').where('name', 'a').where('balance', { gte: 30 }).toUpdate({ balance: inc(-30) }, { require: 1 });
  assert.match(debit, / require 1$/);
  // A credit to an account that is not there: the debit before it goes back.
  assert.throws(
    () => db.run('set accounts {balance: balance - 30} where name = "a" require 1; set accounts {balance: balance + 30} where name = "ghost" require 1'),
    /unmet: `set accounts` wrote 0 rows, and requires 1/,
  );
  assert.deepEqual((await db.from('accounts').order('name').rows()).map((r) => r.balance), [100, 0]);
  // Through the builder, met and missed.
  assert.equal(await db.from('accounts').where('name', 'b').update({ balance: inc(30) }, { require: 1 }), 1);
  await assert.rejects(db.from('accounts').where('name', 'nobody').delete({ require: 1 }), /unmet/);
  assert.throws(() => db.from('accounts').where('name', 'a').toDelete({ require: -1 }), /whole number from 0/);
});

test('named statements are a server\'s: the module refuses a definition and a call in words of its own', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (a int)');
  const theirs = /named statements are a server's; this module is built without them/;
  for (const text of [
    'create statement s() as get t select a',
    'create or replace statement s($a int) as begin get t select a where a = $a; end',
    // A schedule too (F3's slice 1): the module runs none, and refuses it
    // before reading its schedule, a bad one among them.
    "create statement purge every 1h as del t where a = 1",
    "create statement reset at '0 0 1 * *' in 'Europe/Berlin' as set t {a: 0} where a > 0",
    "create statement never at '0 0 30 2 *' as del t where a = 1",
    // A webhook consumer too (F4's slice 1): the module takes no event,
    // and refuses it before reading its hook.
    "create statement paid on hook stripe where event.type = 'x' as set t {a: 1} where a = 0",
    'create statement paid($a int from event.data.a) on hook stripe as del t where a = $a',
    'call s',
    'call s {a: 1} as {sub: "x"}',
    'CALL s(1, b => 2)',
    'drop statement s',
    'statements',
  ]) {
    assert.throws(() => db.run(text), theirs, text);
  }
  // Refused as it is read, a write before it in one text never runs.
  assert.throws(() => db.run('put t {a: 1}; call s'), theirs);
  assert.equal(db.run('get t count').rows[0].count, 0);
  // A name after `$` is a definition's, refused in the same words; SQL's
  // routine and `describe statement x` are refused as before named
  // statements.
  assert.throws(() => db.run('get t where a = $a'), theirs);
  assert.throws(() => db.run('get t where a = $_'), /expected a number after `\$`/);
  assert.throws(() => db.run('CREATE FUNCTION f() RETURNS int'), (e) => !/named statement/.test(e.message));
  assert.throws(() => db.run('describe statement s'), (e) => !/named statement/.test(e.message));
  // The method sends the same text, and the module refuses it in the same
  // words; `wait` is a server's before that.
  await assert.rejects(db.call('s', { a: 1 }), theirs);
  await assert.rejects(db.call('s', null, { wait: 100 }), /wait holds a write at a server/);
  await assert.rejects(db.call('s; get t'), /invalid statement name/);
  // Their words reserve nothing: each is SQL's alias still.
  assert.deepEqual(db.run('select a from t call').rows, []);
  assert.deepEqual(db.run('select a statements from t').rows, []);
});

test('a file holding named statements opens in the module, which keeps them through its images', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { readFileSync } = await import('node:fs');
  const { Fennec } = await import('./fennec.js');
  // Written by a server's build (fennec-core's `stored::` tests): two
  // definitions in its image, a third after it, a statement bound to the
  // rows `entries` makes (op 3), one run by the clock (op 4) with the mark
  // of a slot it ran for (op 5), landed in the block of its write, and a
  // webhook consumer (op 6) with an event it took, its write and its key
  // one block.
  const file = readFileSync(new URL('../crates/fennec-core/tests/statements.fennec', import.meta.url));
  const db = await Fennec.open(wasm);
  db.load(new Uint8Array(file));
  const texts = [
    'create statement transfer(',
    'create statement like(',
    'create statement stale(',
    'create statement credit after insert entries',
    'create statement lapse every 15m',
    'create statement stripe_paid(',
  ];
  // The hook's record's body: op 6, then its text and the hook's name after
  // it -- the tail the module keeps unread and writes back as it came,
  // behind the op it came in. The record around it is the module's own,
  // with the checksum each record it writes carries (the fixture's has none).
  const hookBody = (() => {
    const name = Buffer.from([11, ...Buffer.from('stripe_paid')]);
    const tail = Buffer.from([6, ...Buffer.from('stripe')]);
    const nameAt = file.indexOf(name);
    const end = file.indexOf(tail, nameAt) + tail.length;
    for (let at = nameAt - 1; at > nameAt - 24; at--) {
      if (file[at] !== 13 || file[at + 1] !== 0) continue;
      let len = 0, shift = 0, p = at + 2;
      for (; file[p] >= 128; p++, shift += 7) len += (file[p] & 127) * 2 ** shift;
      len += file[p] * 2 ** shift;
      if (p + 1 + len === end && file[p + 1] === 6) return Buffer.from(file.subarray(p + 1, end));
    }
    throw new Error('no op-6 record in the fixture');
  })();
  // The mark's record: kind 13 of no collection, op 5, its statement's
  // name, then its slot -- 2026-03-28T13:00Z, as a zigzag varint.
  const zigzag = (ms) => {
    const out = [];
    for (let v = BigInt(ms) * 2n; ; v >>= 7n) {
      if (v < 128n) { out.push(Number(v)); break; }
      out.push(Number(v & 127n) | 128);
    }
    return out;
  };
  const mark = Buffer.from([5, 5, ...Buffer.from('lapse'), ...zigzag(Date.UTC(2026, 2, 28, 13))]);
  const keeps = (image) => texts.every((t) => Buffer.from(image).includes(t)) &&
    Buffer.from(image).includes(mark) && Buffer.from(image).includes(hookBody);
  assert.ok(Buffer.from(file).includes(mark), 'the fixture holds the mark');
  assert.ok(keeps(db.snapshot()), 'each text, the mark and the hook as they came');
  // The module reads a mark's name and version alone, and keeps its bytes:
  // a later slot's mark of the same definition, its outcome (9) one no
  // version writes, is taken as the last and written back as it came, for
  // the server that next opens the file to read, or refuse.
  const version = Buffer.from(file).indexOf(mark) + mark.length;
  let end = version;
  for (let n = 0; n < 2; end++) if (file[end] < 128) n++;
  const later = Buffer.from([
    5, 5, ...Buffer.from('lapse'), ...zigzag(Date.UTC(2026, 2, 28, 13, 15)),
    ...file.subarray(version, end), 9, 0, 0, 0,
  ]);
  const marked = await Fennec.open(wasm);
  marked.load(new Uint8Array(Buffer.concat([file, Buffer.from([13, 0, later.length]), later])));
  const laterImage = Buffer.from(marked.snapshot());
  assert.ok(laterImage.includes(later) && !laterImage.includes(mark), 'the later mark alone, as it came');
  // A schedule binds no write, and the module runs none: what it writes
  // writes as ever, and its call is refused, as every call is here.
  assert.equal(db.run('get holds count').rows[0].count, 1);
  db.run("set holds {state: 'held'} where state = 'lapsed'");
  assert.throws(() => db.run('call lapse'), /named statements are a server's/);
  // A hook binds no write, and the module takes no event: the event's
  // write and its key are rows as any, the key read until its own `until`
  // (thirty days past its taking, 2026-03-28T12:00Z), and the call refused.
  db.now = () => Date.UTC(2026, 2, 28, 12);
  assert.deepEqual(db.run('get _hook_events select taken').rows, [{ taken: 1 }]);
  assert.deepEqual(db.run("get orders select status where ref = 'o-1'").rows, [{ status: 'paid' }]);
  db.now = () => Date.UTC(2026, 3, 28);
  assert.equal(db.run('get _hook_events count').rows[0].count, 0, 'past its until');
  db.now = Date.now;
  db.run("set orders {status: 'open'} where ref = 'o-1'");
  assert.throws(() => db.run('call stripe_paid'), /named statements are a server's/);
  // The module runs no binding: a write that may make a row of `entries`
  // is refused before it changes anything, in its own words; what the
  // binding does not bind writes as ever.
  for (const write of ['insert entries {src: 1, dst: 1, amount: 5}', 'put entries {src: 1, amount: 5}']) {
    assert.throws(
      () => db.run(write),
      /`entries` has statements bound to its writes, which this module does not run: write it through a server/,
    );
  }
  assert.equal(db.run('get entries count').rows[0].count, 0);
  db.run('set entries {amount: 1} where src = 1');
  db.run('del entries where src = 1');
  db.run('put accounts {owner: "ann", balance: 1}');
  // A schema change taking away what one reads lands here: the module
  // marks it broken, for the server that opens the file again to refuse.
  db.run('alter collection accounts drop field balance');
  const image = db.snapshot();
  assert.ok(keeps(image));
  const again = await Fennec.open(wasm);
  again.load(image);
  assert.ok(keeps(again.snapshot()));
});

test('a claim picks the oldest ready rows and answers them, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  let now = 1_800_000_000_000;
  db.now = () => now;
  db.run('create collection jobs (run_at timestamp @sorted, owner text, attempts int)');
  for (let i = 0; i < 5; i++) db.run('put jobs {run_at: $1, attempts: 0}', [new Date(now - (5 - i) * 1000)]);
  const claim = (owner, n) =>
    db.from('jobs').where(raw('run_at <= now()')).order('run_at').limit(n)
      .update({ owner, run_at: expr('now() + ?', 30000), attempts: inc(1) }, { returning: ['id', 'owner', 'attempts'] });
  assert.deepEqual(await claim('w1', 2), [{ id: 1, owner: 'w1', attempts: 1 }, { id: 2, owner: 'w1', attempts: 1 }]);
  assert.deepEqual((await claim('w2', 10)).map((r) => r.id), [3, 4, 5]);
  assert.deepEqual(await claim('w3', 10), []);
  // An ack by a worker whose lease lapsed and whose job was claimed again.
  now += 30_001;
  assert.deepEqual((await claim('w3', 1)).map((r) => r.id), [1]);
  await assert.rejects(db.from('jobs').where('id', 1).where('owner', 'w1').delete({ require: 1 }), /unmet/);
  assert.equal(await db.from('jobs').where('id', 1).where('owner', 'w3').delete({ require: 1 }), 1);
  // A pop, the text as the module answers it.
  const popped = db.run('del jobs order run_at desc limit 1 returning id');
  assert.deepEqual(popped.columns, ['id']);
  assert.equal(popped.rows.length, 1);
});

test('a run of several says which statement stopped it, as a /batch does', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection accounts (name text @unique, balance int)');
  db.run('put accounts [{name: "a", balance: 100}, {name: "b", balance: 0}]');
  // The debit and the credit are both `set accounts`: only `at` tells them apart.
  const move = (from, to, n) =>
    db.run(
      'set accounts {balance: balance - $3} where name = $1 and balance >= $3 require 1; ' +
        'set accounts {balance: balance + $3} where name = $2 require 1',
      [from, to, n],
    );
  const stop = (f) => {
    try {
      f();
    } catch (e) {
      return e;
    }
    assert.fail('no error');
  };
  const funds = stop(() => move('a', 'b', 500));
  assert.equal(funds.at, 0);
  assert.match(funds.message, /unmet/);
  const ghost = stop(() => move('a', 'ghost', 5));
  assert.equal(ghost.at, 1);
  // A statement of its own names no place.
  assert.equal(stop(() => db.run('set accounts {balance: 1} where name = "ghost" require 1')).at, undefined);
  // A run holding a compact runs a statement at a time, and names it too.
  assert.equal(stop(() => db.run('compact accounts; set accounts {nope: 1} where name = "a"')).at, 1);
  assert.deepEqual((await db.from('accounts').order('name').rows()).map((r) => r.balance), [100, 0]);
});

test('a run is refused a parameter its text does not name, and a batch may share one list', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection accounts (name text @unique, balance int)');
  const docs = [{ name: 'a', balance: 100 }, { name: 'b', balance: 0 }];
  // Handed two documents for one `$1`, it wrote the first and said 1.
  assert.throws(() => db.run('insert accounts $1', docs), /2 parameters were given and the text does not name `\$2`: a list of documents is one parameter, `\[docs\]`/);
  assert.throws(() => db.run("del accounts where name != '$1'", ['a']), /1 parameter was given and the text does not name `\$1`: in quotes/);
  assert.throws(() => db.run("del accounts where name != '$1' and balance > $2", ['a', 0]), /2 parameters were given and the text does not name `\$1`/);
  // One missing was an answer where no row was asked it.
  assert.throws(() => db.run('del accounts where name = $1 and balance > $2', ['a']), /parameter \$2 is not bound/);
  assert.throws(() => db.run('compact', [1]), /does not name `\$1`/);
  assert.equal(db.rows('get accounts').length, 0);
  assert.equal(db.run('insert accounts $1', [docs]).count, 2);
  // Each statement of the batch names its part of the one list, as over HTTP.
  const list = ['a', 'b', 30];
  const { results } = await db.batch([
    ['set accounts {balance: balance - $3} where name = $1 require 1', list],
    ['set accounts {balance: balance + $3} where name = $2 require 1', list],
  ]);
  assert.deepEqual(results, [{ affected: 1 }, { affected: 1 }]);
  assert.deepEqual(db.rows('get accounts order name').map((r) => r.balance), [70, 30]);
  // So may one holding a compact, whose lines are all read and counted
  // before the first lands.
  const back = await db.batch([
    ['set accounts {balance: balance + $3} where name = $1 require 1', list],
    'compact',
    ['set accounts {balance: balance - $3} where name = $2 require 1', list],
  ]);
  assert.deepEqual([back.results.length, db.rows('get accounts order name').map((r) => r.balance)], [3, [100, 0]]);
  const more = ['set accounts {balance: balance + 1} where name = $1', ['a']];
  for (const [last, why] of [
    [['del accounts where name = $1 and balance > $2', ['b']], /parameter \$2 is not bound/],
    ['del accounts where', /./],
  ]) {
    const e = await db.batch([more, 'compact', last]).catch((x) => x);
    assert.match(e.message, why);
    assert.deepEqual([e.at, e.completed], [2, 0]);
  }
  assert.deepEqual(db.rows('get accounts order name').map((r) => r.balance), [100, 0]);
  // The batch over, a text's list is its own again.
  assert.throws(() => db.run('del accounts', [1]), /does not name `\$1`/);
  // An empty list is no value too many, wherever it stands in it.
  const set = 'set accounts {balance: balance + $3} where name = $2';
  for (const params of [[[], 'a', 5], [[], 'a', 5, [], []]]) assert.equal(db.run(set, params).count, 1);
  assert.throws(() => db.run(set, [[[]], 'a', 5]), /3 parameters were given and the text does not name `\$1`/);
  assert.throws(() => db.run(set, [[], 'a', 5, null]), /4 parameters were given and the text does not name `\$4`/);
  assert.deepEqual(db.rows('get accounts order name').map((r) => r.balance), [110, 0]);
});

test('a field beside a value of another kind is refused in the module, over no rows as over some', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.onError = () => {};
  db.run('create collection people (name text, age int, done bool, at timestamp, tags [text], meta json)');
  const age = (op, given) => new RegExp(`\`age\` is int, and ${given} is text: \`${op}\` between them holds for every row or for none`);
  const refused = [
    // An id as a URL gives it was no row and no word of why.
    ['get people where id = $1', ['1'], /`id` is int, and \$1 is text: `=` between them/],
    ['get people where age = $1', ['30'], age('=', '\\$1')],
    ["get people where age in ('30')", [], age('=', "'30'")],
    ['get people where age in $1', [['30', 'x']], age('=', "'30' in \\$1")],
    ['get people where done = 1', [], /`done` is bool, and 1 is int: `=` between them/],
    ["get people where at = 'soon'", [], /`soon` names no time: `at` is compared with an ISO time/],
    ["get people where tags = 'a'", [], /`tags` is \[text\], and 'a' is text: `=` between them/],
    ["get people where name has 'a'", [], /`name` is text, not a list: `has` finds nothing/],
    ["get people where age like '3%'", [], /`age` is int, not a text: `like` finds nothing/],
    ["get people select count(*) filter (where age = '30') as n", [], age('=', "'30'")],
    // As a form sends a number, every row.
    ['del people where age != $1', ['30'], age('!=', '\\$1')],
    ['del people where age < $1', ['30'], age('<', '\\$1')],
    ['del people where not age = $1', ['30'], age('=', '\\$1')],
    ['set people {done: true} where age not in $1', [[31, '30']], age('=', "'30' in \\$1")],
    ['del people where not id in (get people select name)', [], /`id` is int, and `people\.name` is text: `=` between them/],
    ['del people where not id in (get people select name as n group name)', [], /`id` is int, and `people\.name` is text: `=` between them/],
    // A filter left out goes on, and one handed what names no time does not.
    ["get people where $1 = '' or at >= $1", ['soon'], /`soon` names no time: `at` is compared with an ISO time/],
    // A number in one row and a text in the next, and the row with no time last.
    ["get people where coalesce(age, '0') != '5'", [], /`age` is int, and '0' is text: `coalesce\(\.\.\.\)` is the one or the other, .* write a number in place of '0'/],
    ["get people order coalesce(at, '1970-01-01') desc limit 1", [], /`order` goes by their kinds.* write `timestamp\('1970-01-01'\)`/],
    ['set people {age: least(age + 1, $1)}', ['10'], /`age \+ 1` is a number, and \$1 is text: `least` between them goes by their kinds/],
    // By the name the list gives it, a day that would be two groups, and a row's milliseconds.
    ["get people select name, coalesce(sum(age), '0') as age group name having age >= 5", [], /'0' is text: `age` is the one or the other, and `>=` goes by their kinds/],
    ["get people select coalesce(at, $1) as at, count(*) as n group at", ['2026-01-05'], /`group` goes by their kinds.* write `timestamp\(\$1\)`/],
    ["get people where coalesce(at, age) > '2026-01-01'", [], /`>` goes by their kinds.* write `timestamp\(age\)`/],
    // What the first row would refuse.
    ['get people where nope = 1', [], /not found: field `nope`/],
    ['get people where nope(age)', [], /unknown function `nope`/],
    ['get people where expired()', [], /this collection has no `@ttl`/],
  ];
  for (const rows of [0, 2]) {
    if (rows) db.run("put people [{id: 1, name: '30', age: 30, tags: ['a'], meta: {n: 1}}, {id: 2, name: 'b'}]");
    for (const [text, params, why] of refused) assert.throws(() => db.run(text, params), why, `${text} over ${rows} rows`);
    assert.equal(db.rows('get people').length, rows);
  }
  await assert.rejects(db.from('people').where({ id: '1' }).rows(), /`id` is int, and \$1 is text/);
  await assert.rejects(db.from('people').where('age', '!=', '30').delete(), age('!=', '\\$1'));
  // A batch names the line, its lines before it put back.
  const stopped = await db.batch([['set people {age: 31} where id = $1', [1]], ['del people where age != $1', ['31']]]).catch((e) => e);
  assert.deepEqual([stopped.at, stopped.completed], [1, 0]);
  assert.match(stopped.message, age('!=', '\\$1'));
  assert.equal(db.rows('get people where id = 1')[0].age, 30);
  // A live query is told of its own, and runs none.
  const told = [];
  const stop = db.live(['get people where age = $1', ['30']], () => assert.fail('no rows'), { onError: (e) => told.push(e.message) });
  await new Promise((r) => setTimeout(r));
  stop();
  assert.equal(told.length, 1);
  assert.match(told[0], age('=', '\\$1'));
  // What stays an answer: one box over two columns, a null, a json path, the numbers.
  const ids = (text, params) => db.rows(text, params).map((r) => r.id);
  const box = 'get people where age = $1 or name = $1 order id';
  assert.deepEqual([ids(box, [30]), ids(box, ['30']), ids(box, ['b']), ids(box, ['x'])], [[1], [1], [2], []]);
  assert.deepEqual(ids('get people where age in $1 or name in $1 order id', [['b', 30]]), [1, 2]);
  assert.deepEqual(ids('get people where age in $1', [[30, '30']]), [1]);
  const since = "get people where $1 = '' or at >= $1 order id";
  assert.deepEqual([ids(since, ['']), ids(since, ['2026-01-01'])], [[1, 2], []]);
  // A sync's first cursor, and a key and an aggregate of a field whose name the list has.
  const after = 'get people where coalesce(at, 0) > $1';
  assert.deepEqual([ids(after, [new Date(0).toISOString()]), ids(after, ['2026-01-01'])], [[], []]);
  assert.deepEqual(db.rows("get people select id, coalesce(age, '-') as age order coalesce(age, 0)"), [{ id: 2, age: '-' }, { id: 1, age: 30 }]);
  assert.deepEqual(db.rows("get people select name, coalesce(max(age), '-') as age group name having max(age) > 5"), [{ name: '30', age: 30 }]);
  // Json holds any, however deep: the row's own value finds it.
  db.run('set people {meta: $1} where id = 2', [{ n: [['x', 1], [true]] }]);
  assert.deepEqual(ids('get people where meta.n = $1', [[['x', 1], [true]]]), [2]);
  assert.deepEqual(ids('get people where age = $1', [null]), [2]);
  assert.deepEqual([ids('get people where meta.n = $1', ['1']), ids('get people where meta.n = 1'), ids('get people where age = 30.0')], [[], [1], [1]]);
});

test('a batch is refused a value no line of it names, and none of it is made', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection docs (name text @unique, n int, v vector<2> @hnsw(l2))');
  const nor = 'nor does another line handed an equal list';
  const first = ['insert docs {name: $1}', ['first']];
  const two = [{ name: 'a' }, { name: 'b' }];
  // The list one `[ ]` short: it wrote `a` and said nothing of `b`.
  for (const [items, at, why] of [
    [[first, ['insert docs $1', two]], 1, `query error: batch line 2: 2 parameters were given and the text does not name \`$2\`, ${nor}: a list of documents is one parameter, \`[docs]\``],
    [[["del docs where name != '$1'", ['a']], first], 0, `query error: batch line 1: 1 parameter was given and the text does not name \`$1\`, ${nor}: in quotes, \`'$1'\` is a text`],
    // Named by a line handed another list, and beside a compact, which opens no block.
    [[['set docs {n: $2} where name = $1', ['a', 1]], ['del docs where name = $1', ['a', 2]]], 1, null],
    [[first, 'compact', ['del docs where name = $1', ['a', 2]]], 2, null],
    // One place named twice is no second.
    [[first, 'compact', ['del docs where name = $1 or name = $1', ['a', 2]]], 2, null],
  ]) {
    const e = await db.batch(items).catch((x) => x);
    if (why) assert.equal(e.message, why);
    assert.match(e.message, /given and the text does not name `\$\d`, nor does another line/);
    assert.deepEqual([e.at, e.completed], [at, 0]);
  }
  assert.equal(db.rows('get docs').length, 0);
  // An equal list is one of equal values, a vector's however it is held, and
  // an empty list is what a `put` of no documents left out leaves behind.
  const near = [Float32Array.of(1, 0), 'a'];
  const { results } = await db.batch([
    ['insert docs {name: $2, v: $1}', near],
    ['get docs near v $1 limit 1 select name', [[1, 0], 'a']],
    ['set docs {n: $3} where name = $2', [[], 'a', 7]],
  ]);
  assert.deepEqual([results[1].rows[0].name, results[2]], ['a', { affected: 1 }]);
  assert.deepEqual(db.rows('get docs select name, n'), [{ name: 'a', n: 7 }]);
});

test('a batch takes what a run does, looked at whole or not', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection docs (name text, n int); create collection log (what text)');
  class Doc {
    constructor(name) {
      this.name = name;
    }
  }
  const page = { name: new URL('http://a/b') };
  const add = (...docs) => docs.map((doc) => ['insert docs $1', [doc]]);
  const log = ['insert log {what: $1}', ['added']];
  // Each list is written for the module, an object of a class as the fields it
  // holds: beside a compact, where the lists are looked at before the first
  // runs, once a text of it was looked at, and where two lines share one.
  await db.batch([...add(new Doc('a'), page), log, 'compact']);
  const shared = () => [new Doc('b'), 'added'];
  await db.batch([['insert docs $1', shared()], ['insert log {what: $2}', shared()]]);
  await db.batch([...add(new Doc('c'), page), log]);
  assert.deepEqual(db.rows('get docs select name order id').map((r) => r.name), ['a', 'http://a/b', 'b', 'c', 'http://a/b']);
  // What a run refuses is refused, and none of the batch made.
  const e = await db.batch([...add(new Doc('d'), new Set()), 'compact']).catch((x) => x);
  assert.deepEqual([e.message, e.at, e.completed], ['expected an object of fields as a value, not a Set', 1, 0]);
  assert.equal(db.rows('get docs count')[0].count, 5);
  db.close();
});

test('a batch is one block over a module of before, and one an older client begins may share its list', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const instantiate = WebAssembly.instantiate;
  const ops = [];
  /** `fennec.js` over a module whose `fennec_block` is `block(real, handle, op)`. */
  const over = async (block) => {
    WebAssembly.instantiate = async (src, imports) => {
      const { exports } = await instantiate(src, imports).then((made) => made.instance ?? made);
      const real = (handle, op) => ops.push(op) && exports.fennec_block(handle, op);
      return { instance: { exports: { ...exports, fennec_block: (handle, op) => block(real, handle, op) } } };
    };
    try {
      return await Fennec.open(wasm);
    } finally {
      WebAssembly.instantiate = instantiate;
    }
  };
  const list = ['a', 'b', 30];
  const transfer = [
    ['set accounts {balance: balance - $3} where name = $1 require 1', list],
    ['set accounts {balance: balance + $3} where name = $2 require 1', list],
  ];
  const nobody = ['set accounts {balance: 0} where name = $1 require 1', ['nobody']];
  // As 1.0.0-rc.1's module takes a number past 2, which puts back and says
  // nothing: the batch is begun with 0 then, as that release's client begins
  // one, and its lines may be handed what they do not name.
  const db = await over((real, handle, op) => real(handle, op > 2 ? 2 : op));
  db.run('create collection accounts (name text @unique, balance int)');
  db.run('put accounts [{name: "a", balance: 100}, {name: "b", balance: 0}]');
  ops.length = 0;
  const { results } = await db.batch(transfer);
  assert.deepEqual([ops.splice(0), results], [[2, 0, 1], [{ affected: 1 }, { affected: 1 }]]);
  // Whole or not at all.
  const e = await db.batch([...transfer, nobody]).catch((x) => x);
  assert.match(e.message, /wrote 0 rows, and requires 1/);
  assert.deepEqual([e.at, e.completed], [2, 0]);
  assert.deepEqual(db.rows('get accounts order name').map((r) => r.balance), [70, 30]);
  db.close();
  // Over its own, one number begins it.
  const own = await over((real, handle, op) => real(handle, op));
  own.run('create collection accounts (name text @unique, balance int)');
  ops.length = 0;
  await own.batch([['insert accounts {name: $1}', ['a']]]);
  assert.deepEqual(ops, [5, 1]);
  own.close();
});

test('a require that says why is refused with its reason, in the module and over HTTP', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection accounts (name text @unique, balance int)');
  db.run('put accounts [{name: "a", balance: 100}, {name: "b", balance: 0}]');
  const stop = (f) => {
    try {
      f();
    } catch (e) {
      return e;
    }
    assert.fail('no error');
  };
  // The debit and the credit each say why: the reason tells them apart
  // where `at` is only their place.
  const move = (from, to, n) =>
    db.run(
      "set accounts {balance: balance - $3} where name = $1 and balance >= $3 require 1 else 'insufficient funds'; " +
        "set accounts {balance: balance + $3} where name = $2 require 1 else 'no account to credit'",
      [from, to, n],
    );
  const funds = stop(() => move('a', 'b', 500));
  assert.deepEqual([funds.at, funds.reason], [0, 'insufficient funds']);
  assert.equal(funds.message, 'unmet: insufficient funds (`set accounts` wrote 0 rows, and requires 1)');
  assert.deepEqual([stop(() => move('a', 'ghost', 5)).at, stop(() => move('a', 'ghost', 5)).reason], [1, 'no account to credit']);
  assert.deepEqual((await db.from('accounts').order('name').rows()).map((r) => r.balance), [100, 0]);
  // Through the builder, a write's and a read's, a quote in it.
  const e = await db.from('accounts').where('name', 'nobody').delete({ require: 1, reason: "it's gone" }).catch((x) => x);
  assert.equal(e.reason, "it's gone");
  const r = await db.from('accounts').where('name', 'nobody').limit(1).require(1, { reason: 'no such account' }).rows().catch((x) => x);
  assert.equal(r.reason, 'no such account');
  // None given, none said.
  assert.equal(stop(() => db.run('del accounts where name = "x" require 1')).reason, undefined);
  assert.throws(() => db.from('accounts').require(1, 'why'), /require\(n, \{ reason \}\)/);
  assert.throws(() => db.from('accounts').where('name', 'a').toDelete({ require: 1, reason: 5 }), /a text of 1 to 200 bytes/);

  // Over HTTP, from the 412's body: a lone statement's and a batch's.
  const answers = [
    new Response(JSON.stringify({ error: 'insufficient funds (`set accounts` wrote 0 rows, and requires 1)', reason: 'insufficient funds' }), { status: 412 }),
    new Response(JSON.stringify({ error: 'unmet: no account to credit (...)', completed: 0, at: 1, reason: 'no account to credit' }), { status: 412 }),
    new Response(JSON.stringify({ error: '`del accounts` wrote 0 rows, and requires 1' }), { status: 412 }),
  ];
  const http = new FennecHttp('http://x', { fetch: async () => answers.shift() });
  const one = await http.run("set accounts {balance: 0} where name = 'a' require 1 else 'insufficient funds'").catch((x) => x);
  assert.deepEqual([one.status, one.reason], [412, 'insufficient funds']);
  const batch = await http.batch(['put accounts {name: "c"}', 'set accounts {balance: 1} where name = "ghost" require 1']).catch((x) => x);
  assert.deepEqual([batch.at, batch.reason], [1, 'no account to credit']);
  const none = await http.run('del accounts where name = "x" require 1').catch((x) => x);
  assert.equal(none.reason, undefined);
});

test('a batch in the page: each statement its parameters and its answer, one block', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection accounts (name text @unique, balance int, tags [text])');
  const seen = [];
  const stopLive = db.live('get accounts select name order name', (rows) => seen.push(rows.map((r) => r.name)), { collections: ['accounts'] });
  const before = db.changeSeq;
  // The same items FennecHttp.batch takes, answered as a server's /batch is.
  const got = await db.batch([
    ['insert accounts {name: $1, balance: $2}', ['a', 100]],
    db.from('accounts').toInsert({ name: 'b', balance: 0, tags: ['x'] }),
    'get accounts select name, balance order name',
    ['get accounts where balance > $1 limit 0 facet tags', [-1]],
  ]);
  assert.deepEqual(got.results.slice(0, 3), [
    { affected: 1 },
    { affected: 1 },
    { rows: [{ name: 'a', balance: 100 }, { name: 'b', balance: 0 }] },
  ]);
  assert.deepEqual(got.results[3].facets, { tags: [{ value: null, count: 1 }, { value: 'x', count: 1 }] });
  assert.equal(got.seq, before + 2);
  assert.equal(got.replayed, false);
  // One refused: the statement named, nothing of the batch landed.
  const refused = await db.batch([['set accounts {balance: 50} where name = $1', ['a']], ['insert accounts {name: $1}', ['b']]]).catch((e) => e);
  assert.equal(refused.at, 1);
  assert.equal(refused.completed, 0);
  assert.match(refused.message, /duplicate/);
  assert.deepEqual(db.rows('get accounts select balance where name = "a"'), [{ balance: 100 }]);
  // Nothing is left open: a write after it lands on its own.
  db.run('put accounts {name: "c"}');
  assert.equal(db.changeSeq, before + 3);
  // A compact runs each statement on its own: those before it stay.
  const compacted = await db.batch([['put accounts {name: $1}', ['d']], 'compact', 'get nope']).catch((e) => e);
  assert.equal(compacted.completed, 2);
  assert.equal(db.rows('get accounts where name = "d" count')[0].count, 1);
  // A live query looks once after a batch, as after any task that wrote.
  await new Promise((r) => setTimeout(r, 0));
  stopLive();
  assert.deepEqual(seen.at(-1), ['a', 'b', 'c', 'd']);
  // The schema as a server describes its own, and as the FennecQL that makes it.
  assert.deepEqual(db.describe().collections[0].fields.map((f) => [f.name, f.type, f.index?.kind ?? null]), [
    ['name', 'text', 'unique'],
    ['balance', 'int', null],
    ['tags', '[text]', null],
  ]);
  assert.equal(db.describe('fennecql').fennecql, 'create collection accounts (name text @unique, balance int, tags [text])\n');
});

// `JSON.stringify` writes them `null` or leaves a member out, and the page's
// `run` handed the module that: refused in the words of the way to a server.
test("the page's run refuses what would go to the module as a null nobody wrote", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  try {
    db.run('create collection docs (owner text, at timestamp, x float, xs [float], meta json, v vector<2>)');
    db.run('put docs [{id: 1, owner: "ada", x: 3}, {id: 2, x: 4}]');
    const kept = db.rows('get docs');
    const num = (v) => `value is ${v}, a number JSON cannot carry -- did you mean 'null'?`;
    const call = "is a function -- did you mean to call it?";
    const cases = [
      ['del docs where owner != $1', [() => 'ada'], `value ${call}`],
      ['del docs where owner != $1', [undefined], "value is undefined -- did you mean 'null'?"],
      ['set docs {x: $1} where id = 1', [NaN], num('NaN')],
      ['set docs {x: $1} where id = 1', [-Infinity], num('-Infinity')],
      ['set docs {xs: $1} where id = 1', [[1, NaN]], 'value[1] is NaN, a number JSON cannot carry'],
      ['set docs {v: $1} where id = 1', [[1, Infinity]], 'value[1] is Infinity, a number JSON cannot carry'],
      ['set docs {xs: $1} where id = 1', [[1, , 2]], 'value[1] is undefined'],
      ['put docs $1', [[{ id: 1, xs: [NaN] }]], 'xs[0] is NaN, a number JSON cannot carry'],
      ['set docs {owner: $1} where id = 1', [Symbol('ada')], 'value is a symbol, which is no value'],
      ['set docs {at: $1} where id = 1', [new Date('soon')], "value is an invalid Date -- did you mean 'null'?"],
      // As a library's day that is none writes itself, and a value that writes a NaN.
      ['put docs $1', [[{ id: 1, at: { toJSON: () => null } }]], "at writes itself as null (toJSON) -- did you mean 'null'?"],
      ['set docs {x: $1} where id = 1', [{ toJSON: () => NaN }], num('NaN')],
      ['set docs {meta: $1} where id = 1', [{ toJSON: () => ({ a: [Infinity] }) }], 'a[0] is Infinity, a number JSON cannot carry'],
      // In a document, by its member's name; the page wrote the row without it.
      ['put docs $1', [[{ id: 1, at: Date.now }]], `at ${call}`],
      ['put docs $1', [[{ id: 1, meta: { price: NaN } }]], num('NaN').replace('value', 'price')],
      ['set docs {meta: $1} where id = 1', [new Map([['a', 1]])], 'expected an object of fields as a value, not a Map'],
      ['set docs {meta: $1} where id = 1', [Promise.resolve({ a: 1 })], 'expected an object of fields as a value, not a Promise: await it first'],
      // A server is sent its numbers; here it was stored as `{"0":1,"1":2}`.
      ['put docs $1', [[{ id: 1, meta: { v: Float32Array.of(1, 2) } }]], 'v is a Float32Array, which JSON writes as an object -- did you mean Array.from(..)?'],
      // The builder's own, stored as the object each is.
      ...NOT_TEXT.flatMap(([v, words]) => [
        ['put docs $1', [[{ id: 1, meta: [v] }]], words],
        ['set docs {meta: $1} where id = 1', [v], words],
      ]),
    ];
    for (const [text, params, words] of cases) {
      refused(() => db.run(text, params), words);
      await assert.rejects(db.query(text, params), { message: words });
      await assert.rejects(db.batch([[text, params]]), { message: words });
    }
    // One holding itself is JSON's to refuse, before the walk meets it.
    const loop = {};
    loop.self = loop;
    assert.throws(() => db.run('set docs {meta: $1}', [loop]), TypeError);
    assert.deepEqual(db.rows('get docs'), kept);
    // What JSON carries, and what says itself how it is written, goes on:
    // an instance's own fields, never what its class gives every one.
    function Old() {
      this.a = 1;
    }
    Old.prototype.method = () => {};
    const at = new Date(0);
    db.run('put docs $1', [[{ id: 3, owner: null, at, x: -0, xs: [1, 2.5], meta: new Old(), v: [1, 0], gone: undefined }]]);
    db.run('set docs {meta: $1, at: $2} where id = 2', [{ toJSON: () => ({ b: [null, true] }), f() {} }, { toJSON: () => at.toJSON() }]);
    assert.deepEqual(db.rows('get docs select id, owner, xs, meta where at = $1', [at]), [
      { id: 2, owner: null, xs: null, meta: { b: [null, true] } },
      { id: 3, owner: null, xs: [1, 2.5], meta: { a: 1 } },
    ]);
  } finally {
    db.close();
  }
});

// One component runs over a server and over the page: a key or a wait the
// page dropped was a write made twice, and a claim that did not wait; and a
// `{ require: 5 }`, or a key misspelt, that a server's client refuses.
test('a database in the page refuses an idempotency key and a wait on every call', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  try {
    db.run('create collection docs (n int)');
    const put = ['put docs {n: $1}', [1]];
    const key = 'an idempotency key is kept by a server: a database in the page keeps none, and a replica sends each write under one of its own';
    const wait = 'wait holds a write at a server: a database in the page has no other worker to wait for';
    const docs = db.from('docs');
    const calls = [
      (o) => db.run(...put, o),
      (o) => db.query(...put, o),
      (o) => db.rows(...put, o),
      (o) => db.batch([put], o),
      (o) => db.call('stamp', {}, o),
      (o) => docs.where('n', 1).update({ n: 2 }, o),
      (o) => docs.where('n', 1).delete(o),
    ];
    const writes = [(o) => docs.insert({ n: 1 }, o), (o) => docs.insertNew({ n: 1 }, o), (o) => docs.upsert({ id: 1, n: 1 }, { n: 2 }, o)];
    for (const call of [...calls, ...writes]) await assert.rejects(async () => call({ idempotencyKey: 'k' }), { message: key });
    for (const call of calls) await assert.rejects(async () => call({ wait: 100 }), { message: wait });
    for (const call of writes) await assert.rejects(async () => call({ wait: 100 }), /not `wait`$/);
    const takes = '`idempotencyKey`, `signal`, `wait`, `read` and `after`';
    for (const [what, i] of [['run', 0], ['query', 1], ['run', 2], ['batch', 3]]) {
      const said = (o, tail) => assert.rejects(async () => calls[i](o), { message: `${what} takes ${takes}, not ${tail}` });
      await said({ require: 5 }, '`require`: the statement itself says it, `... require 1`');
      await said({ idempotencykey: 'k' }, '`idempotencykey` -- did you mean `idempotencyKey`?');
      await assert.rejects(async () => calls[i]('k'), { message: `${what} takes its options as an object, { idempotencyKey, signal, wait, read, after }, not a string` });
    }
    await assert.rejects(db.call('stamp', {}, { claim: {} }), /call takes .* and `claims`, not `claim` -- did you mean `claims`\?$/);
    // Aborted before the call, a request is never sent: nothing is run here.
    for (const call of [...calls, ...writes]) await assert.rejects(async () => call({ signal: AbortSignal.abort() }), { name: 'AbortError' });
    assert.equal(db.rows('get docs count')[0].count, 0);
    // None given, and what a caller hands over both ways.
    const both = { read: false, after: { seq: 1, history: null }, signal: new AbortController().signal };
    for (const o of [undefined, null, {}, { idempotencyKey: null, wait: null }, { idempotencyKey: undefined, wait: undefined, signal: undefined }, both]) db.run(...put, o);
    assert.equal(db.rows('get docs count')[0].count, 6);
  } finally {
    db.close();
  }
});

test('a statement of a batch is a text and its parameters, and nothing after', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec, FennecHttp } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  try {
    db.run('create collection docs (n int)');
    const item = ['put docs {n: $1}', [1], { require: 1 }];
    const words = 'batch statement 1: a query, a FennecQL text or [text, params]';
    await assert.rejects(db.batch([['get docs'], item]), { message: words });
    let sent = 0;
    const http = new FennecHttp('http://x', { fetch: async () => (sent++, new Response('{}')) });
    await assert.rejects(http.batch([['get docs'], item]), { message: words });
    assert.equal(sent, 0);
    assert.equal(db.rows('get docs count')[0].count, 0);
    // An option that is `undefined` is not given, here as elsewhere.
    assert.deepEqual((await db.batch([['put docs {n: $1}', [1], undefined]])).results, [{ affected: 1 }]);
    await assert.rejects(db.batch([['get docs', [], undefined, undefined]]), /batch statement 0/);
  } finally {
    db.close();
  }
});

// The recipe of fennecql-writing.html#transfers: one list of parameters
// beside each statement, as a `/batch` line takes it, whichever of them the
// statement names.
test("a batch's statements share one list of parameters in the page, as over HTTP", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  try {
    db.run('create collection accounts (name text @unique, balance int)');
    db.run('create collection journal (tx text @hash, account text @hash, amount int)');
    db.run('put accounts [{name: "ada", balance: 100}, {name: "bob", balance: 0}]');
    const transfer = (amount, tx) => {
      const params = ['ada', 'bob', amount, tx];
      return db.batch([
        ["set accounts {balance: balance - $3} where name = $1 and balance >= $3 require 1 else 'insufficient funds'", params],
        ["set accounts {balance: balance + $3} where name = $2 require 1 else 'no account to credit'", params],
        ['insert journal [{tx: $4, account: $1, amount: 0 - $3}, {tx: $4, account: $2, amount: $3}]', params],
      ]);
    };
    assert.deepEqual((await transfer(30, 't1')).results, [{ affected: 1 }, { affected: 1 }, { affected: 2 }]);
    await assert.rejects(transfer(300, 't2'), (e) => e.at === 0 && e.completed === 0 && e.reason === 'insufficient funds');
    assert.deepEqual(db.rows('get accounts select balance order name'), [{ balance: 70 }, { balance: 30 }]);
    assert.equal(db.rows('get journal count')[0].count, 2);
  } finally {
    db.close();
  }
});

test('migrations given with no schema are refused, never left unrun', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const { rename } = await import('./schema.js');
  const migrations = [rename('docs', 'n', 'm')];
  const words = '{ migrations } goes with a schema: { schema, migrations }';
  await assert.rejects(Fennec.open(wasm, { migrations }), { message: words });
  await assert.rejects(Fennec.open(wasm, { Schema: 'create collection docs (m int)', migrations }), { message: words });
  // None to run is nothing passed over.
  for (const opts of [{}, { migrations: [] }, { schema: 'create collection docs (m int)', migrations: [] }]) (await Fennec.open(wasm, opts)).close();
});

test('a read that misses its require puts its run back, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection products (sku text @unique, price int, stock int)');
  db.run('create collection orders (sku text, price int)');
  db.run('put products [{sku: "tee", price: 12, stock: 3}, {sku: "cap", price: 8, stock: 0}]');
  // A checkout whose price moved: the read stops the run, nothing written.
  const checkout = (price) =>
    db.run(
      'get products where sku = "tee" and price = $1 require 1; insert orders {sku: "tee", price: $1}; ' +
        'set products {stock: stock - 1} where sku = "tee" require 1',
      [price],
    );
  assert.throws(() => checkout(11), /unmet: `get products` answered 0 rows, and requires 1/);
  assert.equal(await db.from('orders').count(), 0);
  checkout(12);
  assert.equal(await db.from('orders').count(), 1);
  // Through the builder: the count after limit.
  assert.equal((await db.from('products').limit(1).require(1).rows()).length, 1);
  await assert.rejects(db.from('products').require(1).rows(), /unmet/);
  assert.equal((await db.from('products').where('sku', 'cap').require(1).first()).price, 8);
  assert.throws(() => db.from('orders').where('sku', 'in', db.from('products').select('sku').require(1)).toFennecQL(), /takes no require/);
});

// A record as an image frames one, to end the module's own image in: a
// checked `kind` (a claim of a byte, 0) of collection `cid`, its head the
// kind, the collection and the length as varints, its body, its claim, and
// the CRC32C of them all.
const varint = (n) => {
  const out = [];
  for (; n >= 0x80; n = Math.floor(n / 0x80)) out.push((n % 0x80) | 0x80);
  return [...out, n];
};
const crc32cTable = Array.from({ length: 256 }, (_, i) => {
  let c = i;
  for (let k = 0; k < 8; k++) c = (c >>> 1) ^ (0x82f63b78 & -(c & 1));
  return c >>> 0;
});
const crc32c = (bytes) => {
  let c = ~0;
  for (const b of bytes) c = (c >>> 8) ^ crc32cTable[(c ^ b) & 0xff];
  return ~c >>> 0;
};
const checkedRecord = (kind, cid, body) => {
  const head = Buffer.concat([Buffer.from([0x80 | kind, ...varint(cid), ...varint(body.length + 5)]), Buffer.from(body), Buffer.from([0])]);
  const sum = Buffer.alloc(4);
  sum.writeUInt32LE(crc32c(head));
  return Buffer.concat([head, sum]);
};

// The module's `usize` is 32 bits: a length read off the bytes is read
// whole there or the bytes are refused, as a 64-bit build refuses them
// (`codec::len_at!`), where `as usize` kept its low 32 bits -- a text
// claiming 2^32 + 3 bytes with three there read as "abc", and a frame
// claiming 2^32 + 9 as the 9 bytes after it. No native test builds that
// arm of the macro; this one runs it.
test('a length past 2^32 read off the bytes is refused in the module, as natively', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection c (t text)');
  const image = Buffer.from(db.snapshot());
  // A data record (kind 3) of collection 1 holding one frame.
  const read = async (frame) => {
    const back = await Fennec.open(wasm);
    back.load(new Uint8Array(Buffer.concat([image, checkedRecord(3, 1, frame)])));
    return back.rows('get c');
  };
  // A put (op 1) of document 1, whose field at place 0 is a text (tag 4).
  const text = [4, 7, ...Buffer.from('zqzqabc')];
  assert.deepEqual(await read([1, 1, text.length, ...text]), [{ id: 1, t: 'zqzqabc' }]);
  // 2^32, the last four of a varint's five bytes.
  const past = [0x80, 0x80, 0x80, 0x10];
  const refused = /corrupt|could not load image/;
  await assert.rejects(read([1, 1, 9, 4, 0x83, ...past, ...Buffer.from('abc')]), refused, 'the text');
  await assert.rejects(read([1, 1, 0x89, ...past, ...text]), refused, 'the frame');
});

// A varint's tenth byte holds its 64th bit alone, one above 1 refused
// (`codec::get_uvarint`), which leaves the loop's bound past 63 bits
// nothing to refuse: the module, whose loop stays a loop, is built without
// it, and the tenth's test is its one bound. Here the module's refusals are
// the native build's: a tenth byte of 1 reads, 2 is refused, and so is one
// going on to an eleventh byte.
test('a varint\'s tenth byte holds its 64th bit alone in the module, as natively', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection c (n int)');
  const image = Buffer.from(db.snapshot());
  // A put (op 1) of document 1 whose field at place 0 is an int (tag 2),
  // its zigzag the varint given, read back by a scan comparing it.
  const read = async (bytes) => {
    const back = await Fennec.open(wasm);
    const frame = [1, 1, bytes.length + 1, 2, ...bytes];
    back.load(new Uint8Array(Buffer.concat([image, checkedRecord(3, 1, frame)])));
    return back.rows('get c select id where n = 9223372036854775807');
  };
  // 2^64 - 2, the zigzag of the largest int: a tenth byte of 1.
  assert.deepEqual(await read([0xfe, ...Array(8).fill(0xff), 1]), [{ id: 1 }]);
  const refused = /corrupt|could not load image/;
  await assert.rejects(read([...Array(9).fill(0xff), 2]), refused, 'a tenth byte of 2');
  await assert.rejects(read([...Array(9).fill(0xff), 0x81, 0]), refused, 'an eleventh byte');
});

// A graph record the module cannot take room for is built again, not a
// trap (`Arena::try_reserve`). `bit_words` refuses its codes' words twice:
// past the `isize::MAX` bytes a 32-bit allocator gives, before it asks, and
// where the allocator gives none, by its null pointer. Reserved, either
// panicked, and the module trapped with the page's database in it.
//
// The image: a `vector<2^17> @hnsw(..., quant=bit)` field holding the
// three documents `bitVector` gives, ending in a graph record of the field
// claiming `count` nodes, as version 4 lays one out -- its name, the
// version, the dimension, cosine (0), m, ef_construction, ef_search, f32s
// (0), signs from a centre (3), one centre of zeros; the count, node 0 the
// entry, level 0 the top; and each node its document, live (0), one level,
// no links. Each node's codes are 2 049 words.
const bitDim = 2 ** 17;
const bitVector = (i) => Float32Array.from({ length: bitDim }, (_, j) => (j === i ? 1 : 0));
const bitGraphImage = async (Fennec, count) => {
  const db = await Fennec.open(wasm);
  db.run(`create collection c (n int, e vector<${bitDim}> @hnsw(cosine, m=4, ef_construction=16, ef_search=16, quant=bit))`);
  await db.from('c').insert([0, 1, 2].map((n) => ({ n, e: bitVector(n) })));
  const nodes = [];
  for (let doc = 1; doc <= count; doc++) nodes.push(...varint(doc), 0, 1, 0);
  const graph = Buffer.concat([
    Buffer.from([...varint(1), 0x65, 4, ...varint(bitDim), 0, 4, 16, 16, 0, 3, 1]),
    Buffer.alloc(bitDim * 4),
    Buffer.from([...varint(count), 1, 0, ...nodes]),
  ]);
  // Within the quarter of its bytes `restore_graph` holds a count to.
  assert.ok(count <= nodes.length / 4, 'the count within the bytes a node needs');
  return Buffer.concat([Buffer.from(db.snapshot()), checkedRecord(4, 1, graph)]);
};

// 2^17 nodes ask 2^17 x 2 049 words, 2 148 532 224 bytes: past
// `isize::MAX`, refused at `Layout::array`.
test('a bit graph no allocator gives room for is built again in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const back = await Fennec.open(wasm);
  back.load(new Uint8Array(await bitGraphImage(Fennec, 2 ** 17)));
  for (const i of [0, 1, 2]) {
    assert.deepEqual(back.rows('get c select n near e $1 limit 1', [bitVector(i)]).map((r) => r.n), [i]);
  }
});

// 2^16 nodes ask 1 074 266 112 bytes, under `isize::MAX`: `Layout::array`
// takes them, and the allocator refuses them only where the memory cannot
// grow so far. The module declares no maximum, so a page's memory is
// capped by its browser alone; Node caps it for a whole process
// (`--wasm-max-mem-pages`), so the load runs in a process of its own,
// capped at 8 192 pages (512 MiB), the image over its stdin. The child
// shows the cap taken -- a memory grown past it is refused -- or the test
// would pass with the request given.
test('a bit graph its memory cannot hold is built again in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const image = await bitGraphImage(Fennec, 2 ** 16);
  const child = `
    import { readFileSync } from 'node:fs';
    import { Fennec } from ${JSON.stringify(new URL('./fennec.js', import.meta.url).href)};
    let capped = false;
    try { new WebAssembly.Memory({ initial: 0 }).grow(8193); } catch { capped = true; }
    const db = await Fennec.open(readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)})));
    db.load(new Uint8Array(readFileSync(0)));
    const v = (i) => Float32Array.from({ length: ${bitDim} }, (_, j) => (j === i ? 1 : 0));
    const near = [0, 1, 2].map((i) => db.rows('get c select n near e $1 limit 1', [v(i)]).map((r) => r.n));
    process.stdout.write(JSON.stringify({ capped, near }));
  `;
  const run = spawnSync(process.execPath, ['--wasm-max-mem-pages=8192', '--input-type=module', '-e', child], {
    input: image,
    encoding: 'utf8',
    timeout: 120_000,
  });
  assert.equal(run.status, 0, run.stderr || `the child ended by ${run.signal}`);
  assert.deepEqual(JSON.parse(run.stdout), { capped: true, near: [[0], [1], [2]] });
});

/**
 * A process of its own running `body` -- the module open as `db`, a
 * collection `tasks` made, `mib()` its memory -- with its module memory
 * capped at `pages` where they are given (`--wasm-max-mem-pages` caps a
 * whole process), `input` its stdin: what `body` writes to its stdout,
 * read as JSON.
 */
function pastMemory(pages, body, input) {
  const child = `
    import { readFileSync } from 'node:fs';
    import { Fennec, from } from ${JSON.stringify(new URL('./fennec.js', import.meta.url).href)};
    let capped = false;
    try { new WebAssembly.Memory({ initial: 0 }).grow(${pages + 1}); } catch { capped = true; }
    const instantiate = WebAssembly.instantiate;
    let exports, memory;
    WebAssembly.instantiate = async (...a) => {
      const r = await instantiate(...a);
      ({ exports } = r.instance ?? r);
      memory = exports.memory;
      return r;
    };
    const mib = () => memory.buffer.byteLength / 2 ** 20;
    const db = await Fennec.open(readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)})));
    db.run('create collection tasks (key text @hash, title text, status text, priority int)');
    const rows = (at, n) => Array.from({ length: n }, (_, i) => ({ key: 'w' + (at + i), title: 'w'.repeat(400) + (at + i), status: 'open', priority: at + i }));
    const tried = (f) => { try { f(); return null; } catch (e) { return e.message; } };
    const count = () => db.rows('get tasks count')[0].count;
    ${body}
  `;
  const run = spawnSync(process.execPath, [...(pages ? [`--wasm-max-mem-pages=${pages}`] : []), '--input-type=module', '-e', child], {
    encoding: 'utf8',
    timeout: 120_000,
    input,
  });
  assert.equal(run.status, 0, run.stderr || `the child ended by ${run.signal}`);
  return JSON.parse(run.stdout);
}

const noRoom = /^quota: the module's memory, \d+ MiB, has no room for the write: it is put back$/;

// What reads a statement holds as much as it again or more, before any
// document is written: under a memory capped at 512 pages (32 MiB), the
// builder's `put` of 10 000 rows of 470 bytes (0.6 MB of text, 4.3 MB of
// parameters) at 24 MiB trapped as its token list doubled, from 8 000 rows
// to 19 000; at 1 024 pages (64 MiB), a `put $1` of 54 000 (25 MB of
// parameters) at 24 MiB trapped in the JSON's values, taking the memory and
// the reserve a few bytes at a time, from 46 000 rows to 70 000 -- the
// module ended, every database in it. Each is refused, nothing of it
// written, and the module answers on: a delete lands, and a write that
// fits. And 12 000 rows at 39 MiB of 64, the reading had room for, trapped
// as the block's frames doubled from 4 MiB to 8: there the write lands or
// is refused whole, as the memory's layout has it, and never traps.
for (const [what, pages, warm, n, text, strict] of [
  ['text the module cannot read', 512, 20, 10000, true, true],
  ['parameters the module cannot read', 1024, 24, 54000, false, true],
  ['block the module cannot double', 1024, 32, 12000, true, false],
]) {
  test(`a statement whose ${what} past its memory is refused, nothing written`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(pages, `
      const write = ${text}
        ? (list) => db.run(...from('tasks').toInsert(list))
        : (list) => db.run('put tasks $1', [list]);
      let n = 0;
      while (mib() < ${warm}) { write(rows(n, 500)); n += 500; }
      const before = count(), at = mib();
      const refused = tried(() => write(rows(n, ${n})));
      const after = count();
      const gone = tried(() => db.run('del tasks where key = $1', ['w0']));
      const small = tried(() => write(rows(n + ${n}, 10)));
      process.stdout.write(JSON.stringify({ capped, n, at, before, refused, after, gone, small, last: count() }));
    `);
    assert.equal(r.capped, true, `the child is capped: a memory grown past ${pages} pages is refused`);
    assert.ok(r.at >= warm && r.before === r.n, JSON.stringify(r));
    if (strict || r.refused !== null) assert.match(r.refused, noRoom);
    const landed = r.refused === null ? n : 0;
    assert.equal(r.after, r.before + landed, 'nothing of it written, or all of it');
    assert.deepEqual([r.gone, r.small, r.last], [null, null, r.before + landed + 9]);
  });
}

// At wasm32's ceiling, 65 536 pages (4 GiB), the memory's bytes are a
// 32-bit `usize`'s 0: a module there that spent its reserve never took it
// back, and refused every write that adds from then on, deletes or not.
// The module's allocator is left 12 MiB free in one piece, and the memory
// grown from the page to the ceiling, which reserves it and touches none of
// it -- a system that cannot is passed over; 8.8 MB of parameters, read
// past the 12 MiB and the reserve, are refused, and given back, the reserve
// is taken back from them and a small write lands.
test('a module at 4 GiB takes its reserve back once a write past its memory is refused', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, (t) => {
  const r = pastMemory(0, `
    let n = 0;
    while (mib() < 23) { db.run('put tasks $1', [rows(n, 500)]); n += 500; }
    count();
    const free = exports.fennec_alloc(12 << 20) >>> 0;
    exports.fennec_free(free, 12 << 20);
    let grown = true;
    try { memory.grow(65536 - memory.buffer.byteLength / 65536); } catch { grown = false; }
    const refused = tried(() => db.run('put tasks $1', [rows(n, 19000)]));
    const small = tried(() => db.run('put tasks $1', [rows(n, 10)]));
    process.stdout.write(JSON.stringify({ grown, free, pages: memory.buffer.byteLength / 65536, refused, small, n, last: count() }));
  `);
  if (!r.grown) return t.skip('this system cannot grow a module to 4 GiB');
  assert.ok(r.free > 0 && r.pages === 65536, JSON.stringify(r));
  assert.match(r.refused, /^quota: the module's memory, 4096 MiB, has no room for the write: it is put back$/);
  assert.equal(r.small, null, 'taken back from what the refused write gave back');
  assert.equal(r.last, r.n + 10);
});

// What #929's reserve left able to stop the module, each now refused with
// the module answering on (`engine/room.rs`, docs/design/browser-module.md
// #past-the-memory). On #941's module every one of these ended in "the
// module stopped". An answer the memory holds once and not twice: the rows
// of `get tasks` at 23 MiB of 32, made by doubling and copied out again
// (`json::rows_array_into`, `boxed`).
test("an answer past the module's memory is refused, what the statement wrote standing", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
  const r = pastMemory(512, `
    let n = 0;
    while (mib() < 18) { db.run('put tasks $1', [rows(n, 500)]); n += 500; }
    const read = tried(() => db.rows('get tasks'));
    const small = tried(() => db.run('put tasks $1', [rows(n, 10)]));
    const gone = tried(() => db.run('del tasks where key = $1', ['w0']));
    process.stdout.write(JSON.stringify({ capped, n, read, small, gone, last: count() }));
  `);
  assert.equal(r.capped, true);
  assert.equal(r.read, "quota: the module's memory has no room for the answer: ask for fewer rows or fields; what the statement wrote stands");
  assert.deepEqual([r.small, r.gone, r.last], [null, null, r.n + 9]);
});

// A compact with the journal on built the image by doubling, copied it into
// the journal and again into what a drain answers: at 51 MiB of 64 it
// trapped. The image is made into the journal's own buffer, asked of the
// memory as it grows, and a drain hands that buffer over: a compact with no
// room is refused, the journal as it was, and drains as frames. With no
// journal the image was made whole, to be let go of, and trapped at 40
// MiB: a sink that keeps nothing counts it.
for (const journal of [true, false]) {
  test(`a compact past the module's memory ${journal ? 'with the journal on' : 'with no journal'} is refused or lands${journal ? ', and the journal drains' : ''}`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(1024, `
      if (${journal}) db.journal();
      let n = 0, i = 0;
      while (mib() < 40) { db.run('put tasks $1', [rows(n, 500)]); n += 500; if (${journal} && ++i % 4 === 0) db.drain(); }
      db.run('del tasks where priority < $1', [n / 2]);
      const compact = tried(() => db.run('compact'));
      let drained;
      const drain = ${journal} ? tried(() => { drained = db.drain(); }) : null;
      const small = tried(() => db.run('put tasks $1', [rows(n, 10)]));
      const again = ${journal} ? tried(() => db.drain()) : null;
      process.stdout.write(JSON.stringify({ capped, n, compact, drain, replace: drained?.replace, small, again, last: count() }));
    `);
    assert.equal(r.capped, true);
    if (r.compact !== null) assert.match(r.compact, noRoom);
    assert.equal(r.drain, null, JSON.stringify(r));
    if (journal) assert.equal(r.replace, r.compact === null, 'an image where the compact landed, frames where it was refused');
    assert.deepEqual([r.small, r.again, r.last], [null, null, r.n / 2 + 10]);
  });
}

// A `@hash` table, which the module keeps whole, doubled past the memory at
// 455 000 keys, 60 MiB of 64; a graph's level-0 links at 131 072 nodes of 4
// dimensions under 48 MiB. Each is asked before the document that would
// grow it is written, and a graph grows as one node at a time grows it, to
// a power of two of nodes: the put refused is the one that passes 131 072,
// where the doubling has no room. Grown by what each put asked, the links
// doubled at multiples of the first put's 3 000 nodes, and puts were
// refused from 96 000 with 16 MiB free.
for (const [what, pages, create, made, doubles] of [
  ['a @hash table', 1024, 'create collection k (key text @hash)', 'Array.from({ length: 5000 }, (_, i) => ({ key: "k" + (n + i) }))'],
  ['a graph', 768, 'create collection k (e vector<4> @hnsw(cosine, m=16, ef_construction=8))', 'Array.from({ length: 3000 }, () => ({ e: [rnd(), rnd(), rnd(), rnd()] }))', 131_072],
]) {
  test(`${what} grown past the module's memory is refused, the module answering on`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(pages, `
      db.run(${JSON.stringify(create)});
      let seed = 1;
      const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) / 2 ** 32) - 0.5;
      let n = 0, refused = null;
      while (refused === null && n < 2e6) {
        const list = ${made};
        refused = tried(() => db.run('put k $1', [list]));
        if (refused === null) n += list.length;
      }
      const kept = db.rows('get k count')[0].count;
      const gone = tried(() => db.run('del k where id = 1'));
      const read = tried(() => db.rows('get k limit 1'));
      process.stdout.write(JSON.stringify({ capped, n, refused, kept, gone, read, last: db.rows('get k count')[0].count }));
    `);
    assert.equal(r.capped, true);
    assert.match(r.refused, noRoom);
    assert.deepEqual([r.kept, r.gone, r.read, r.last], [r.n, null, null, r.n - 1], JSON.stringify(r));
    if (doubles) assert.ok(r.n <= doubles && r.n + 3000 > doubles, `refused at the put passing ${doubles} nodes: ${JSON.stringify(r)}`);
  });
}

// A `set` grows them too, a row at a time: a key or a vector where its row
// held none is a key or a node more (`room::row_holds`). Under 64 MiB,
// `put`s take a table to 1 000 keys short of its 229 376 (2^18 slots, of
// which hashbrown fills seven eighths; the rows with no key are one,
// `null`'s), or a graph to 1 000 nodes short of its arrays' 131 072, a
// power of two; the memory is then filled through
// `fennec_alloc` but for 6 MiB. Rows set one by one fill either, and the
// one that would double it past the memory is refused, the module
// answering on. A `set` writing another field asks neither: rows set by
// `n` land.
for (const [what, create, made, target, row] of [
  ['a @hash table', 'create collection k (key text @hash, n int)', '{ key: "k" + (n + i) }', 228_375, "db.run('set k {key: $1} where id = $2', ['s' + id, id])"],
  ['a graph', 'create collection k (e vector<4> @hnsw(cosine, m=16, ef_construction=8), n int)', '{ e: [rnd(), rnd(), rnd(), rnd()] }', 130_072, "db.run('set k {e: $1} where id = $2', [[rnd(), rnd(), rnd(), rnd()], id])"],
]) {
  test(`${what} a set grows past the module's memory is refused, the module answering on`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(1024, `
      db.run(${JSON.stringify(create)});
      let seed = 1;
      const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) / 2 ** 32) - 0.5;
      db.run('put k $1', [Array.from({ length: 6000 }, (_, i) => ({ n: i }))]);
      let n = 0, put = null;
      while (put === null && n < ${target}) {
        const list = Array.from({ length: Math.min(5000, ${target} - n) }, (_, i) => (${made}));
        put = tried(() => db.run('put k $1', [list]));
        if (put === null) n += list.length;
      }
      const held = [];
      for (let p; (p = exports.fennec_alloc(1 << 20) >>> 0); ) held.push(p);
      for (const p of held.splice(-6)) exports.fennec_free(p, 1 << 20);
      let id = 1, refused = null;
      for (; refused === null && id <= 6000; id++) refused = tried(() => ${row});
      const others = tried(() => db.run('set k {n: 1} where id > 6000 and id <= 6100'));
      const kept = db.rows('get k count')[0].count;
      const gone = tried(() => db.run('del k where id = 1'));
      const read = tried(() => db.rows('get k limit 1'));
      process.stdout.write(JSON.stringify({ capped, n, put, held: held.length, sets: id - 2, refused, others, kept, gone, read, last: db.rows('get k count')[0].count }));
    `);
    const said = JSON.stringify(r);
    assert.equal(r.capped, true, said);
    assert.deepEqual([r.n, r.put], [target, null], said);
    assert.ok(r.held > 0, said);
    assert.match(r.refused, noRoom, said);
    assert.equal(r.sets, 1000, `refused at the row that would double it: ${said}`);
    assert.deepEqual([r.others, r.kept, r.gone, r.read, r.last], [null, target + 6000, null, null, target + 5999], said);
  });
}

// A compact rebuilds a graph holding tombstones beside the one it replaces,
// and makes the image it rewrites: under 64 MiB, 126 000 rows of 8
// dimensions, a quarter of them deleted, stopped the module as the new
// graph's arrays were reserved, and then as the image -- made whole to be
// let go of, with no journal, and with one into the journal -- took the
// graph's record. The graph's arrays are asked of the memory and the
// record's room too, and a sink that keeps nothing counts the image: the
// compact is refused, the graph standing, or lands, and the module answers
// on.
for (const journal of [false, true]) {
  test(`a compact rebuilding a graph past the module's memory${journal ? ' with the journal on' : ''} is refused or lands, the module answering on`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(1024, `
      db.run('create collection k (e vector<8> @hnsw(cosine, m=16, ef_construction=8))');
      if (${journal}) db.journal();
      let seed = 1;
      const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) / 2 ** 32) - 0.5;
      let n = 0, i = 0;
      while (mib() < 50) {
        db.run('put k $1', [Array.from({ length: 2000 }, () => ({ e: Array.from({ length: 8 }, rnd) }))]);
        n += 2000;
        if (${journal} && ++i % 4 === 0) db.drain();
      }
      db.run('del k where id <= $1', [n / 4]);
      const live = db.rows('get k count')[0].count;
      const compact = tried(() => db.run('compact'));
      const drain = ${journal} ? tried(() => db.drain()) : null;
      const near = db.rows('get k near e [1, 2, 3, 4, 5, 6, 7, 8] limit 3').length;
      const small = tried(() => db.run('put k $1', [[{ e: [1, 2, 3, 4, 5, 6, 7, 8] }]]));
      process.stdout.write(JSON.stringify({ capped, n, live, compact, drain, near, small, last: db.rows('get k count')[0].count }));
    `);
    const said = JSON.stringify(r);
    assert.equal(r.capped, true);
    assert.ok(r.n > 100_000 && r.live < r.n, said);
    if (r.compact !== null) assert.match(r.compact, noRoom, said);
    if (r.small !== null) assert.match(r.small, noRoom, said);
    assert.deepEqual([r.drain, r.near, r.last], [null, 3, r.live + (r.small === null ? 1 : 0)], said);
  });
}

// A snapshot writes a graph's record into room asked of the memory whole
// (`VectorIndex::serialize_graph_into`). Under 64 MiB, the memory filled
// through `fennec_alloc` -- the system's, never the reserve's -- but for
// the two mebibytes the image's own chunks take and every other KiB, the
// record of 47 000 or 48 000 nodes of 8 dimensions has its room from the
// reserve alone: written on short, the halves made beside it found neither
// memory nor reserve, and the module stopped. Refused, the page was handed
// the image up to that record as if whole, `z`, made after it, gone from
// it. The snapshot throws before any chunk, the database answers on, and
// with the memory given back its image is whole.
for (const n of [47_000, 48_000]) {
  test(`a snapshot of a graph of ${n} nodes whose record only the reserve has room for is refused, never cut short`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(1024, `
      db.run('create collection k (e vector<8> @hnsw(cosine, m=16, ef_construction=8))');
      let seed = 1;
      const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) / 2 ** 32) - 0.5;
      for (let at = 0; at < ${n}; at += 2000) {
        db.run('put k $1', [Array.from({ length: Math.min(2000, ${n} - at) }, () => ({ e: Array.from({ length: 8 }, rnd) }))]);
      }
      db.run('create collection z (a int)');
      db.run('put z $1', [Array.from({ length: 100 }, (_, a) => ({ a }))]);
      const chunks = [0, 1].map(() => exports.fennec_alloc((1 << 20) + 64) >>> 0);
      const fill = (size) => {
        const got = [];
        for (let p; (p = exports.fennec_alloc(size) >>> 0); ) got.push(p);
        return got;
      };
      const big = fill(65536), small = fill(1024), tiny = fill(16);
      for (const c of chunks) exports.fennec_free(c, (1 << 20) + 64);
      for (let i = 0; i < small.length; i += 2) exports.fennec_free(small[i], 1024);
      let cut = 0;
      const refused = tried(() => { for (const c of db.snapshotChunks()) cut += c.length; });
      const kept = db.rows('get k count')[0].count;
      for (const p of big) exports.fennec_free(p, 65536);
      for (let i = 1; i < small.length; i += 2) exports.fennec_free(small[i], 1024);
      for (const p of tiny) exports.fennec_free(p, 16);
      const image = db.snapshot();
      const back = await Fennec.open(readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)})));
      back.load(image);
      const counts = [back.rows('get k count')[0].count, back.rows('get z count')[0].count];
      process.stdout.write(JSON.stringify({ capped, filled: big.length > 0 && tiny.length > 0, refused, cut, kept, counts }));
    `);
    const said = JSON.stringify(r);
    assert.equal(r.capped, true, said);
    assert.equal(r.filled, true, said);
    assert.equal(r.refused, "quota: the module's memory has no room for the image: the database stands", said);
    assert.deepEqual([r.cut, r.kept, r.counts], [0, n, [n, 100]], said);
  });
}

// The image's own parts -- record heads, schemas, a graph's record -- are
// written into mebibyte parts, a graph's record copied in from the room it
// was asked for whole. Made unasked, the copy is the record a second time:
// under 64 MiB, a free block of a mebibyte, the record of 60 000 nodes
// (7.1 MB) and 4 to 6 MiB more beside it, the rest of the memory filled,
// had the record's room and not its copy, which spent the reserve and
// stopped the module. Each part asks first, and the image is refused.
test("a snapshot whose graph's record has room and its copy none is refused, never stopping the module", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
  const r = pastMemory(1024, `
    db.run('create collection k (e vector<8> @hnsw(cosine, m=32, ef_construction=64))');
    let seed = 1;
    const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) / 2 ** 32) - 0.5;
    for (let at = 0; at < 60000; at += 2000) {
      db.run('put k $1', [Array.from({ length: 2000 }, () => ({ e: Array.from({ length: 8 }, rnd) }))]);
    }
    db.run('create collection z (a int)');
    db.run('put z $1', [Array.from({ length: 100 }, (_, a) => ({ a }))]);
    // The graph's record's length, walked off the record heads of an image
    // taken now: a kind, a collection and a length, the last two varints.
    const image = db.snapshot();
    let at = 25, graph = 0;
    const varint = () => {
      for (let v = 0, m = 1; ; m *= 128) {
        const b = image[at++];
        v += (b & 0x7f) * m;
        if (b < 0x80) return v;
      }
    };
    while (at < image.length) {
      const kind = image[at++] & 0x1f;
      varint();
      const len = varint();
      if (kind === 4) graph = len;
      at += len;
    }
    const fill = (size) => {
      const got = [];
      for (let p; (p = exports.fennec_alloc(size) >>> 0); ) got.push(p);
      return got;
    };
    const points = [];
    for (const beside of [4, 5, 6]) {
      const block = (1 << 20) + graph + beside * (1 << 20);
      const hole = exports.fennec_alloc(block) >>> 0;
      const big = fill(65536), small = fill(1024), tiny = fill(16);
      exports.fennec_free(hole, block);
      const refused = tried(() => [...db.snapshotChunks()]);
      const kept = db.rows('get k count')[0].count;
      for (const p of big) exports.fennec_free(p, 65536);
      for (const p of small) exports.fennec_free(p, 1024);
      for (const p of tiny) exports.fennec_free(p, 16);
      points.push({ hole: hole > 0, filled: big.length > 0 && tiny.length > 0, refused, kept });
    }
    const back = await Fennec.open(readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)})));
    back.load(db.snapshot());
    const counts = [back.rows('get k count')[0].count, back.rows('get z count')[0].count];
    process.stdout.write(JSON.stringify({ capped, graph, points, counts }));
  `);
  const said = JSON.stringify(r);
  assert.equal(r.capped, true, said);
  assert.ok(r.graph > 5 * 2 ** 20, `a record past what the reserve holds: ${said}`);
  const refused = "quota: the module's memory has no room for the image: the database stands";
  assert.deepEqual(r.points, Array(3).fill({ hole: true, filled: true, refused, kept: 60000 }), said);
  assert.deepEqual(r.counts, [60000, 100], said);
});

// A chunk of the image is made in the buffer it goes out in, its room
// asked first. Made unasked, under 16 MiB -- where the module holds no
// reserve -- a chunk the memory had no room for stopped the module; now
// the image is refused at it and let go of, and the module answers.
test('a chunk of the image the memory has no room for refuses the image, never stopping the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
  const r = pastMemory(240, `
    db.run('create collection t (n int, s text)');
    for (let at = 0; at < 6000; at += 1000) {
      db.run('put t $1', [Array.from({ length: 1000 }, (_, i) => ({ n: at + i, s: 'w'.repeat(500) }))]);
    }
    const fill = (size) => {
      const got = [];
      for (let p; (p = exports.fennec_alloc(size) >>> 0); ) got.push(p);
      return got;
    };
    const chunks = db.snapshotChunks();
    const first = chunks.next().value.length;
    const big = fill(65536), small = fill(1024), tiny = fill(16);
    const second = tried(() => chunks.next());
    const rowsLeft = db.rows('get t count')[0].count;
    for (const p of big) exports.fennec_free(p, 65536);
    for (const p of small) exports.fennec_free(p, 1024);
    for (const p of tiny) exports.fennec_free(p, 16);
    const back = await Fennec.open(readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)})));
    back.load(db.snapshot());
    process.stdout.write(JSON.stringify({ capped, mib: mib(), first, filled: big.length > 0 && tiny.length > 0, second, rowsLeft, back: back.rows('get t count')[0].count }));
  `);
  const said = JSON.stringify(r);
  assert.equal(r.capped, true, said);
  assert.ok(r.mib < 16, `no reserve held: ${said}`);
  assert.deepEqual(
    [r.first, r.filled, r.second, r.rowsLeft, r.back],
    [2 ** 20, true, "quota: the module's memory has no room for the image: the database stands", 6000, 6000],
    said,
  );
});

// The id index doubles, and where the memory has no room for that grew by
// the slots its write took (`doubled_or_short`): a copy of the whole array,
// which past the 4 MiB reserve the failed doubling gave up found no room
// either, and the module stopped. Under 64 MiB, 2^19 rows fill an index of
// 4 MiB to its last slot, and the memory is filled but for the reserve and
// a block of 64 KiB, room for the statement: the next row's id goes apart,
// the put is refused and put back, rows are read by their ids, and with the
// memory given back the next row lands. (A read listing every id, as a
// count does, is past such a memory too, a list of 4 MiB.)
test("an id index past the reserve that one row grows is refused, never stopping the module", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
  const r = pastMemory(1024, `
    db.run('create collection t (a int)');
    const n = 2 ** 19;
    for (let at = 0; at < n; at += 16384) {
      db.run('put t $1', [Array.from({ length: 16384 }, (_, i) => ({ a: at + i }))]);
    }
    const fill = (size) => {
      const got = [];
      for (let p; (p = exports.fennec_alloc(size) >>> 0); ) got.push(p);
      return got;
    };
    const big = fill(65536), small = fill(1024), tiny = fill(16);
    const filled = big.length > 0 && tiny.length > 0;
    for (const p of small) exports.fennec_free(p, 1024);
    for (const p of tiny) exports.fennec_free(p, 16);
    exports.fennec_free(big.pop(), 65536);
    const refused = tried(() => db.run('put t {a: -1}'));
    const read = db.rows('get t where id = ' + n).concat(db.rows('get t where id = 7')).map((d) => d.a);
    for (const p of big) exports.fennec_free(p, 65536);
    const after = tried(() => db.run('put t {a: -2}'));
    const last = db.rows('get t where a < 0').map((d) => d.a);
    process.stdout.write(JSON.stringify({ capped, filled, refused, read, after, last, n: db.rows('get t count')[0].count }));
  `);
  const said = JSON.stringify(r);
  assert.equal(r.capped, true, said);
  assert.equal(r.filled, true, said);
  assert.match(r.refused, noRoom, said);
  assert.deepEqual([r.read, r.after, r.last, r.n], [[2 ** 19 - 1, 6], null, [-2], 2 ** 19 + 1], said);
});

// What a first read builds after a load -- a text index, an ordered one,
// a sparse one, a point index and one over several fields -- stops at its
// next row once the module is short, its rows walked rather than listed and
// the list it sorts asked of the memory at once, and the read is refused
// rather than the module stopped; refused, the build is not kept, and with
// the memory given back the next read builds it. Under 64 MiB, 100 000 rows
// loaded and the memory filled but for the reserve and 64 KiB, each build
// past them trapped (WASM-2, review 3), as only the `@hash` table's did not.
for (const [kind, create, row, read, param] of [
  ['a text index', 'create collection k (s text @text)', '({ s: "w" + i + " x" + (i % 977) + " common" })', "get k match s 'common' limit 1"],
  ['an ordered index', 'create collection k (n int @sorted)', '({ n: 100000 - i })', 'get k order by n limit 1'],
  ['a sparse index', 'create collection k (w sparse<4096> @inverted)', '({ w: "{" + (1 + i % 4093) + ":1," + (2 + i % 4091) + ":2," + (3 + i % 4089) + ":3}/4096" })', 'get k near w $1 limit 1', '{1:1}/4096'],
  ['a point index', 'create collection k (p geo @geo)', '({ p: [(i % 360) - 179.5, (i % 170) - 84.75] })', 'get k where distance(p, $1) <= 1000 limit 1', [-179.5, -84.75]],
  ['an index over several fields', 'create collection k (a int, b int); create index on k (a, b) @sorted', '({ a: i % 97, b: i })', 'get k where a = 3 and b > 10 limit 1'],
]) {
  test(`${kind} a first read builds past the module's memory is refused, and built by a later read`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(1024, `
      for (const s of ${JSON.stringify(create)}.split('; ')) db.run(s);
      for (let at = 0; at < 100000; at += 5000) {
        db.run('put k $1', [Array.from({ length: 5000 }, (_, j) => { const i = at + j; return ${row}; })]);
      }
      const params = ${JSON.stringify(param === undefined ? [] : [param])};
      const want = JSON.stringify(db.rows(${JSON.stringify(read)}, params));
      db.load(db.snapshot());
      const fill = (size) => {
        const got = [];
        for (let p; (p = exports.fennec_alloc(size) >>> 0); ) got.push(p);
        return got;
      };
      const big = fill(65536), small = fill(1024), tiny = fill(16);
      const filled = big.length > 0 && tiny.length > 0;
      for (const p of small) exports.fennec_free(p, 1024);
      for (const p of tiny) exports.fennec_free(p, 16);
      exports.fennec_free(big.pop(), 65536);
      const refused = tried(() => db.rows(${JSON.stringify(read)}, params));
      for (const p of big) exports.fennec_free(p, 65536);
      const kept = db.rows('get k where id = 7').length;
      const again = JSON.stringify(db.rows(${JSON.stringify(read)}, params));
      process.stdout.write(JSON.stringify({ capped, filled, refused, kept, same: again === want, want }));
    `);
    const said = JSON.stringify(r);
    assert.equal(r.capped, true, said);
    assert.equal(r.filled, true, said);
    assert.equal(r.refused, "quota: the module's memory has no room for the answer: ask for fewer rows or fields; what the statement wrote stands", said);
    assert.deepEqual([r.kept, r.same], [1, true], said);
    assert.notEqual(r.want, '[]', said);
  });
}

// What an ordered, a point or a several-field index's build makes after
// the rows it read -- the keys it sorts, the sort's spare, the chunks the
// keys go into -- is asked of the memory or stops once short too. Over
// 300 000 rows loaded under 64 MiB, the memory filled but for the reserve
// and 7 to 19 MiB more, the rows fit and the keys, doubled past the
// reserve, stopped the module (review of #977); 100 000 rows, whose keys
// fit in the reserve, never came near. Each free room from where the read
// is refused to where it answers: one or the other, never a module
// stopped, and with the memory given back the read answers.
for (const [kind, create, row, read, param, most] of [
  ['an ordered index', 'create collection k (n int @sorted)', '({ n: N - i })', 'get k order by n limit 1', undefined, 448],
  ['an ordered index of rows mostly without its field', 'create collection k (n int @sorted, m int)', '(i % 8 ? { m: i } : { n: N - i })', 'get k order by n limit 1', undefined, 448],
  ['an ordered index of text', 'create collection k (s text @sorted)', '({ s: "t" + (N - i) })', 'get k order by s limit 1', undefined, 448],
  ['a point index', 'create collection k (p geo @geo)', '({ p: [(i % 3600) / 10 - 179.95, (i % 1700) / 10 - 84.95] })', 'get k where distance(p, $1) <= 1000 limit 1', [-179.95, -84.95], 448],
  ['an index over several fields', 'create collection k (a int, b int); create index on k (a, b) @sorted', '({ a: i % 97, b: i })', 'get k where a = 3 and b > 10 limit 1', undefined, 640],
]) {
  test(`${kind} a first read builds over 300 000 rows is refused or answers at every room the memory leaves`, { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, () => {
    const r = pastMemory(1024, `
      const N = 300000;
      for (const s of ${JSON.stringify(create)}.split('; ')) db.run(s);
      for (let at = 0; at < N; at += 20000) {
        db.run('put k $1', [Array.from({ length: 20000 }, (_, j) => { const i = at + j; return ${row}; })]);
      }
      const params = ${JSON.stringify(param === undefined ? [] : [param])};
      const want = JSON.stringify(db.rows(${JSON.stringify(read)}, params));
      const image = db.snapshot();
      db.close();
      const bytes = readFileSync(new URL(${JSON.stringify(new URL('./fennec.wasm', import.meta.url).href)}));
      const fill = (size) => {
        const got = [];
        for (let p; (p = exports.fennec_alloc(size) >>> 0); ) got.push(p);
        return got;
      };
      const got = [];
      for (let keep = 64; keep <= ${most}; keep += 32) {
        const fresh = await Fennec.open(bytes);
        fresh.load(image);
        const big = fill(65536), small = fill(1024), tiny = fill(16);
        for (const p of small) exports.fennec_free(p, 1024);
        for (const p of tiny) exports.fennec_free(p, 16);
        for (let i = 0; i < keep && big.length; i++) exports.fennec_free(big.pop(), 65536);
        const first = tried(() => fresh.rows(${JSON.stringify(read)}, params));
        for (const p of big) exports.fennec_free(p, 65536);
        let again;
        const failed = tried(() => { again = JSON.stringify(fresh.rows(${JSON.stringify(read)}, params)); });
        got.push({ keep, first, again: failed ?? (again === want ? 'same' : again) });
        tried(() => fresh.close());
      }
      process.stdout.write(JSON.stringify({ capped, want, got }));
    `);
    const said = JSON.stringify(r);
    assert.equal(r.capped, true, said);
    assert.notEqual(r.want, '[]', said);
    const answer = "quota: the module's memory has no room for the answer: ask for fewer rows or fields; what the statement wrote stands";
    for (const { keep, first, again } of r.got) {
      assert.ok(first === null || first === answer, `${keep} pages free: ${first}`);
      assert.equal(again, 'same', `${keep} pages free`);
    }
    // From a room the read is refused in to one it answers in.
    assert.equal(r.got[0].first, answer, said);
    assert.equal(r.got.at(-1).first, null, said);
  });
}

// The page holds the image to the length its head says: one cut short --
// as a module whose refused record it let go of unsaid cut it, its head
// saying its body is empty -- is thrown in the place of its last chunk,
// never handed out whole, before a caller storing chunks as they come
// commits them.
test("an image not as long as its head says is never handed out, nor stored", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const instantiate = WebAssembly.instantiate;
  // A module whose first chunk's head says the body is empty.
  WebAssembly.instantiate = async (...a) => {
    const r = await instantiate(...a);
    const ex = (r.instance ?? r).exports;
    let first = true;
    const fennec_snapshot_chunks = (h) => ((first = true), ex.fennec_snapshot_chunks(h));
    const fennec_snapshot_chunk = (h) => {
      const p = ex.fennec_snapshot_chunk(h) >>> 0;
      if (first && p) new DataView(ex.memory.buffer).setBigUint64(p + 4 + 8 + 9, 0n, true);
      first = false;
      return p;
    };
    return { module: r.module, instance: { exports: { ...ex, fennec_snapshot_chunks, fennec_snapshot_chunk } } };
  };
  let db;
  try {
    db = await Fennec.open(wasm);
  } finally {
    WebAssembly.instantiate = instantiate;
  }
  db.run('create collection t (n int, s text)');
  db.run('put t $1', [Array.from({ length: 3000 }, (_, n) => ({ n, s: 'w'.repeat(500) }))]);
  const cut = /^the module's image is cut short: \d+ bytes, its head says 25$/;
  assert.throws(() => db.snapshot(), { message: cut });
  let handed = 0;
  assert.throws(() => {
    for (const c of db.snapshotChunks()) handed += c.length;
  }, { message: cut });
  assert.equal(handed, 2 ** 20, 'every chunk but the last');
  assert.deepEqual(db.rows('get t count'), [{ count: 3000 }], 'the database stands');
});

// Loaded, an image of 120 000 rows of 16 dimensions is 15 MB, and the load
// builds as much again and more: its graph's arrays and arena, the lists of
// rows it builds them from, and, at the first read by key, the `@hash`
// table whole. Under every memory the load is refused -- the database
// emptied, never answered as bytes that are no database, which `restore`
// lets go of -- or lands; a read by key is answered or refused, and a write
// after it lands or is refused: never "the module stopped". It stopped
// under 18 MiB, where a load begun below `RESERVE_FROM`, holding no
// reserve, grew past it; under 34 to 43 MiB as the graph's arena took its
// chunks; at 44, the load landed with its reserve given up, at the first
// read by key; and, its table built with no look at the reserve, at 51.
test("an image whose load has no room in the module's memory is refused, never taken for no database", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const maker = await Fennec.open(wasm);
  maker.run('create collection tasks (key text @hash, e vector<16> @hnsw(cosine, m=16, ef_construction=8))');
  let seed = 7;
  const rnd = () => ((seed = (Math.imul(seed, 1103515245) + 12345) >>> 0) / 2 ** 32) - 0.5;
  for (let at = 0; at < 120_000; at += 2000) {
    maker.run('put tasks $1', [Array.from({ length: 2000 }, (_, i) => ({ key: 'k' + (at + i), e: Array.from({ length: 16 }, rnd) }))]);
  }
  const image = Buffer.concat([...maker.snapshotChunks()]);
  maker.close();
  const body = `
    const load = tried(() => db.load(new Uint8Array(readFileSync(0))));
    let keyed;
    const key = tried(() => { keyed = db.rows("get tasks where key = 'k5'").length; });
    const write = tried(() => db.run('create collection after (a int)'));
    process.stdout.write(JSON.stringify({ capped, load, key, keyed, write, schemas: db.schemas().map((s) => s.name) }));
  `;
  const seen = new Set();
  for (const pages of [288, 512, 576, 640, 704, 736, 824, 880, 1536]) {
    const r = pastMemory(pages, body, image);
    const said = JSON.stringify({ pages, ...r });
    assert.equal(r.capped, true, said);
    assert.ok(!/module stopped/.test(said), said);
    if (r.load !== null) {
      assert.equal(r.load, "the module's memory has no room to load the image: the database is emptied", said);
      assert.deepEqual([r.write, r.schemas], [null, ['after']], `emptied, and written to after: ${said}`);
      seen.add('refused');
      continue;
    }
    if (r.key !== null) assert.equal(r.key, "quota: the module's memory has no room for the answer: ask for fewer rows or fields; what the statement wrote stands", said);
    else assert.equal(r.keyed, 1, said);
    if (r.write !== null) assert.match(r.write, noRoom, said);
    assert.equal(r.schemas.includes('after'), r.write === null, said);
    seen.add(r.key === null ? 'answered' : 'landed');
  }
  assert.deepEqual([...seen].sort(), ['answered', 'landed', 'refused'], 'a load refused, one landing with its read refused, one answering');
});

test('end to end on wasm',{ skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run(`create collection articles (
            title text, tags [text], year int @hash,
            summary text, embed vector<3> @hnsw(cosine))`);

  const n = await db.from('articles').insert([
    { title: 'rust', tags: ['rust', 'db'], year: 2024, summary: 'a', embed: new Float32Array([1, 0, 0]) },
    { title: 'zig', tags: ['zig'], year: 2023, embed: new Float32Array([0, 1, 0]) },
    { title: 'old', tags: [], year: 1999, summary: 'c', embed: new Float32Array([0, 0, 1]) },
  ]);
  assert.equal(n, 3);

  const docs = db.from('articles');

  assert.deepEqual(
    (await docs.select('title').where('year', '>=', 2024).rows()),
    [{ title: 'rust' }],
  );
  assert.equal(await docs.where({ tags: { has: 'rust' } }).count(), 1);
  assert.equal(await docs.where({ year: { gte: 2000, lt: 2025 } }).count(), 2);
  assert.equal(await docs.where('year', 'in', [1999, 2023]).count(), 2);
  assert.equal(await docs.where({ summary: null }).count(), 1);
  assert.equal(await docs.where({ summary: { not: null } }).count(), 2);
  assert.equal(await docs.where(or({ year: 1999 }, { year: 2024 })).count(), 2);
  assert.equal(await docs.where('year', 2024).where(or({ year: 1999 }, { year: 2024 })).count(), 1);
  assert.equal(await docs.where(not({ year: 1999 })).count(), 2);
  assert.equal(await docs.where('title', '~', 'RU').count(), 1);

  // near: the document closest to the query vector comes first, `_score` is returned.
  const near = await docs.near('embed', new Float32Array([0.9, 0.1, 0]), { ef: 64 }).limit(2).rows();
  assert.equal(near[0].title, 'rust');
  assert.equal(typeof near[0]._score, 'number');

  // `explain` names the path: an equality over `@hash` is answered by the index.
  assert.deepEqual(await docs.where('year', 2024).explain(), [
    'filter: the hash index on year, 1 rows, which is the answer',
    'rows: 1',
  ]);

  // filter and near together
  const filtered = await docs.where('year', '<', 2024).near('embed', [1, 0, 0]).limit(5).rows();
  assert.equal(filtered.length, 2);
  assert.ok(!filtered.some((r) => r.title === 'rust'));

  // order -- single key and multi key
  const sorted = await docs.select('year').order('year', 'desc').rows();
  assert.deepEqual(sorted.map((r) => r.year), [2024, 2023, 1999]);

  await docs.insert({ title: 'same year', year: 2023, embed: new Float32Array([0, 0, 1]) });
  const twoKeys = await docs.select('year', 'title').order('year', 'asc').order('title', 'desc').rows();
  assert.deepEqual(
    twoKeys.map((r) => [r.year, r.title]),
    [[1999, 'old'], [2023, 'zig'], [2023, 'same year'], [2024, 'rust']],
  );
  await docs.where('title', 'same year').delete();

  // raw: a call to a built-in function
  assert.equal(await docs.where(raw('lower(title) = ?', 'rust')).count(), 1);

  // update / delete
  assert.equal(await docs.where('year', 1999).update({ title: 'refreshed' }), 1);
  assert.equal((await docs.where('year', 1999).first()).title, 'refreshed');
  assert.equal(await docs.where('year', '<', 2000).delete(), 1);
  assert.equal(await docs.count(), 2);

  db.close();
});

// A module made without the indexes (`make wasm-lite`, which is
// `make wasm FEATURES=none SCHEMA=0`, a test build no package ships) opens
// what the full one wrote, and the full one what it wrote: a build without
// an index opens a file that declares one, and hands it back.
const lite = await readFile(new URL('./fennec-lite.wasm', import.meta.url)).catch(() => null);
needs(['web/fennec-lite.wasm', lite, 'make wasm-lite']);

test('the module made without indexes and the full one open each other\'s files', {
  skip: wasm && lite ? false : 'no web/fennec.wasm and web/fennec-lite.wasm (make wasm wasm-lite)',
}, async () => {
  const { Fennec } = await import('./fennec.js');
  const cat = (...parts) => {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
    return out;
  };
  const full = await Fennec.open(wasm);
  full.run(`create collection d (year int @sorted, title text @text, tag text,
            embed vector<3> @hnsw(cosine), s sparse<10> @inverted)`);
  full.run(`put d [
    {year: 2021, title: "rust", tag: "b", embed: [1.0, 0.0, 0.0], s: "{1:0.5}/10"},
    {year: 1999, title: "wasm", tag: "a", embed: [0.0, 1.0, 0.0], s: "{2:0.5}/10"},
    {year: 2010, title: "search", tag: "c", embed: [0.0, 0.0, 1.0], s: "{3:0.5}/10"}]`);
  // The image holds the graph; the writes after it are what `persist`
  // stores as chunks, an index made over the documents among them.
  const image = full.snapshot();
  full.journal();
  full.run('create index on d (tag) @sorted');
  full.run('put d {year: 2024, title: "zig", tag: "d", embed: [0.6, 0.8, 0.0]}');
  const written = full.drain();
  assert.equal(written.replace, false);

  const small = await Fennec.open(lite);
  small.load(cat(image, written.bytes));
  const years = (db) => db.rows('get d select year order year').map((r) => r.year);
  assert.deepEqual(years(small), [1999, 2010, 2021, 2024]);
  assert.deepEqual(small.rows('get d select tag where tag > "b" order tag desc').map((r) => r.tag), ['d', 'c']);
  // A `near` measures every vector, as `exact` does in the full module.
  const same = await Fennec.open(wasm);
  same.load(cat(image, written.bytes));
  for (const sql of ['get d near embed [1.0, 0.2, 0.0] limit 3', 'get d near s "{1:0.5}/10" limit 2']) {
    assert.deepEqual(small.run(sql), same.run(sql.replace(' limit', ' exact limit')), sql);
  }
  same.close();
  small.run('alter collection d add field other vector<3>');
  for (const [sql, feature] of [
    ['get d match title "rust"', 'text'],
    ['create index on d (title) @sorted', 'sorted'],
    ['create index on d (other) @hnsw(cosine)', 'vector'],
  ]) {
    assert.throws(() => small.run(sql), new RegExp(`\`${feature}\` feature, which this build was made without`), sql);
  }
  // Nor the schema check: a schema declared in code is refused.
  await assert.rejects(Fennec.open(lite, { schema: 'create collection t (n int)' }), /without the schema check/);

  // It writes all the same, a vector and a text among what it changes ...
  small.journal();
  small.run('put d {year: 2030, title: "lite", tag: "e", embed: [0.0, 0.0, 1.0], s: "{4:0.5}/10"}');
  small.run('set d {embed: [0.0, 0.6, 0.8], title: "moved"} where year = 1999');
  small.run('del d where year = 2010');
  const tail = small.drain();
  assert.equal(tail.replace, false);

  // ... and the full module builds every index over it, from the small
  // one's image and from the full one's image with the small one's writes
  // after it, whose graph the writes are applied to.
  const answers = (db) => ({
    years: years(db),
    tags: db.rows('get d select tag where tag >= "d" order tag').map((r) => r.tag),
    near: db.rows('get d near embed [0.0, 0.0, 1.0] limit 2').map((r) => r.title),
    match: db.rows('get d match title "moved"').map((r) => r.year),
    sparse: db.rows('get d near s "{4:0.5}/10" limit 1').map((r) => r.title),
  });
  const want = {
    years: [1999, 2021, 2024, 2030],
    tags: ['d', 'e'],
    near: ['lite', 'moved'],
    match: [1999],
    sparse: ['lite'],
  };
  const fromImage = await Fennec.open(wasm);
  fromImage.load(small.snapshot());
  assert.deepEqual(answers(fromImage), want);
  const fromTail = await Fennec.open(wasm);
  fromTail.load(cat(image, written.bytes, tail.bytes));
  assert.deepEqual(answers(fromTail), want);
  for (const db of [full, small, fromImage, fromTail]) db.close();
});

// The module without the point index answers a radius, a box and `near`
// over a point by measuring every row: what the full one's index answers,
// row for row and score for score.
test('the module without indexes answers points as the full one does', {
  skip: wasm && lite ? false : 'no web/fennec.wasm and web/fennec-lite.wasm (make wasm wasm-lite)',
}, async () => {
  const { Fennec } = await import('./fennec.js');
  const full = await Fennec.open(wasm);
  full.run('create collection p (n int, loc geo @geo)');
  let x = 0x9e3779b9;
  const rand = () => ((x = (x * 1103515245 + 12345) >>> 0) / 2 ** 32);
  const docs = [];
  for (let n = 0; n < 2000; n++) {
    const city = n % 3 === 0;
    docs.push({
      n,
      loc: n % 17 === 0 ? null : city
        ? [13.4 + (rand() - 0.5) * 0.2, 52.5 + (rand() - 0.5) * 0.2]
        : [rand() * 360 - 180, rand() * 180 - 90],
    });
  }
  await full.from('p').insert(docs);
  const small = await Fennec.open(lite);
  small.load(full.snapshot());
  for (const [sql, params] of [
    ['get p select n where distance(loc, $1) <= $2', [[13.4, 52.5], 5000]],
    ['get p where distance(loc, $1) < $2 and n > 100 count', [[13.4, 52.5], 2e6]],
    ['get p select n where within(loc, $1)', [[170, -60, -170, 60]]],
    ['get p select n near loc $1 limit 25', [[13.41, 52.49]]],
    ['get p select n where n < 1000 near loc $1 limit 10 offset 5', [[-75, 40]]],
  ]) {
    assert.deepEqual(small.run(sql, params), full.run(sql, params), sql);
  }
  full.close();
  small.close();
});

// `near` without the graph -- the module without indexes' -- is the full
// module's `near ... exact`, row for row: the same
// rows, the same scores to the bit, ties in the same order. Over generated
// vectors of every metric, halves and codes, a vector held twice, rows
// written again and deleted, a filter, a page past the first.
test('near without the graph is the full module\'s near ... exact', {
  skip: wasm && lite ? false : 'no web/fennec.wasm and web/fennec-lite.wasm (make wasm wasm-lite)',
}, async () => {
  const { Fennec } = await import('./fennec.js');
  let seed = 0x2545f491;
  const rand = () => {
    seed ^= seed << 13;
    seed ^= seed >>> 17;
    seed ^= seed << 5;
    return (seed >>> 0) / 2 ** 32;
  };
  const vec = (dim) => Array.from({ length: dim }, () => Math.fround(rand() * 2 - 1));
  const decls = [
    ['vector<16> @hnsw(cosine)', 300],
    ['vector<16> @hnsw(l2)', 300],
    ['vector<16> @hnsw(dot)', 300],
    ['vector<16, f16> @hnsw(cosine)', 300],
    ['vector<16, f16> @hnsw(l2)', 300],
    ['vector<16> @hnsw(cosine, quant=int8)', 300],
    ['vector<16> @hnsw(dot, quant=int8)', 300],
    ['vector<16> @hnsw(cosine, quant=bit)', 300],
    // Past the vectors a bit index learns its centres from: codes, and an
    // exact search reads the documents' own vectors.
    ['vector<16> @hnsw(cosine, quant=bit)', 2100],
  ];
  let compared = 0;
  for (const [decl, n] of decls) {
    const full = await Fennec.open(wasm);
    full.run(`create collection v (k int, e ${decl})`);
    const rows = [];
    for (let i = 0; i < n; i++) rows.push({ k: i % 5, e: i % 37 === 3 ? rows[i - 3].e : vec(16) });
    const doc = (r) => `{k: ${r.k}, e: [${r.e.join(', ')}]}`;
    for (let i = 0; i < n; i += 500) full.run(`put v [${rows.slice(i, i + 500).map(doc).join(', ')}]`);
    full.run('put v {k: 9}');
    full.run('set v {e: $1} where id = 7', [vec(16)]);
    full.run('del v where id = 11 or id = 12');
    const image = full.snapshot();
    const bare = await Fennec.open(lite);
    bare.load(image);
    for (let t = 0; t < 4; t++) {
      const q = vec(16);
      for (const tail of ['limit 10', 'where k = 2 limit 7', 'where k != 1 limit 6 offset 5', 'limit 250']) {
        const want = full.run(`get v near e $1 exact ${tail}`, [q]);
        assert.ok(want.rows.length > 0, `${decl} ${tail}`);
        assert.deepEqual(bare.run(`get v near e $1 ${tail}`, [q]), want, `${decl} ${tail}`);
        compared++;
      }
    }
    // The page past near's ceiling is refused, as with the graph.
    assert.throws(() => bare.run('get v near e $1 limit 10001', [vec(16)]), /at most 10000 rows/);
    bare.close();
    full.close();
  }
  assert.equal(compared, decls.length * 4 * 4);
});

// The module made with no feature at all (`make wasm-min`, as `make wasm
// FEATURES=none SCHEMA=0`, a test build no package ships) opens a file the
// full one wrote declaring what it lacks: a collection declaring none of it
// answers, points read, and what needs a missing feature is refused, the
// feature named, through the module's own errors as a page meets them.
const min = await readFile(new URL('./fennec-min.wasm', import.meta.url)).catch(() => null);
needs(['web/fennec-min.wasm', min, 'make wasm-min']);

test('the module made with no feature opens a file declaring every one', {
  skip: wasm && min ? false : 'no web/fennec.wasm and web/fennec-min.wasm (make wasm wasm-min)',
}, async () => {
  const { Fennec } = await import('./fennec.js');
  const full = await Fennec.open(wasm);
  full.run(`create collection users (email text nocase @unique, n int);
            create collection people (name text collate und @sorted, n int);
            create collection places (n int, loc geo @geo);
            create collection plain (n int @hash, tag text @text, at timestamp)`);
  full.run('put users [{email: "Alice@X.com", n: 1}, {email: "bob@x.com", n: 2}]');
  full.run('put people [{name: "zoe", n: 1}, {name: "Émile", n: 2}]');
  await full.from('places').insert([{ n: 1, loc: [13.4, 52.5] }, { n: 2, loc: [2.35, 48.86] }]);
  full.run('put plain [{n: 1, tag: "a", at: 1000}, {n: 2, tag: "b", at: 2000}, {n: 3, tag: "b", at: 3000}]');
  const small = await Fennec.open(min);
  small.load(full.snapshot());
  assert.deepEqual(small.rows('get plain select n where tag = "b" order n').map((r) => r.n), [2, 3]);
  assert.deepEqual(small.rows('get plain select tag, count() as c group tag order tag').map((r) => r.c), [1, 2]);
  assert.deepEqual(small.rows('get places select n order n').map((r) => r.n), [1, 2]);
  // `count(distinct)`, `first`/`last` and `having` are standard, in every build.
  assert.deepEqual(small.rows('get plain select count(distinct tag) as u').map((r) => r.u), [2]);
  assert.deepEqual(
    small.rows('get plain select tag, last(n by at) as l group tag having count() > 1').map((r) => r.l),
    [3],
  );
  for (const [sql, feature] of [
    ['get users select n where email = "alice@x.com"', 'nocase'],
    ['get people select n order name', 'collate'],
    ['get plain select n order tag collate und', 'collate'],
    ['get places select n near loc [2.0, 48.0] limit 1', 'geo'],
    ['get places select n where distance(loc, [13.4, 52.5]) < 1000', 'geo'],
    ['get plain select n facet tag', 'facets'],
    ['get plain select approx_count_distinct(tag)', 'analytics'],
    ['get plain select bucket(at, 1h) as b, count() as c group b', 'analytics'],
    ['create index on plain (n, tag) @sorted', 'composite'],
    ['create index on plain (tag) @sorted', 'sorted'],
    ['get plain match tag "b"', 'text'],
  ]) {
    assert.throws(() => small.run(sql), new RegExp(`\`${feature}\` feature, which this build was made without`), sql);
  }
  full.close();
  small.close();
});

test('in (get ...) and @ttl on wasm, and in the module without indexes', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec, from } = await import('./fennec.js');
  const now = 1_800_000_000_000;
  for (const bytes of [wasm, lite].filter(Boolean)) {
    const db = await Fennec.open(bytes);
    // The module has no clock: it is handed the page's, which a test pins.
    db.now = () => now;
    db.run(`create collection customers (country text @hash, n int);
            create collection orders (customer int @hash, code text, total int);
            create collection sessions (user text, seen timestamp @ttl(30m))`);
    db.run(`put customers [{country: "TR", n: 1}, {country: "DE", n: 2}, {country: "TR", n: 3}]`);
    const orders = [];
    for (let i = 0; i < 60; i++) orders.push(`{customer: ${1 + (i % 4)}, code: "c${1 + (i % 4)}", total: ${i}}`);
    db.run(`put orders [${orders.join(',')}]`);
    const count = (sql, params = []) => db.rows(sql, params)[0].count;
    // As its list written out, over @hash and over the scan.
    assert.equal(
      count('get orders where customer in (get customers select id where country = $1) count', ['TR']),
      count('get orders where customer in [1, 3] count'),
    );
    const codes = [];
    for (let i = 1; i <= 40; i++) codes.push(`"c${i}"`);
    db.run(`put customers {country: "US", n: 4}`);
    // A list long enough to be looked up rather than walked.
    assert.equal(
      count(`get orders where code in [${codes.join(', ')}] count`),
      count('get orders where code in (get orders select code) count'),
    );
    // Through the builder, bound from the same parameters.
    const tr = await db
      .from('orders')
      .where({ customer: { in: db.from('customers').select('id').where({ country: 'TR' }) } })
      .count();
    assert.equal(tr, 30);
    assert.throws(
      () => db.run('get orders where customer in (get customers select id, n)'),
      /one column/,
    );

    // A row is gone 30 minutes after its time, for every read at once.
    db.run(`put sessions [{user: "a", seen: ${now}}, {user: "b", seen: ${now - 30 * 60 * 1000}},
                          {user: "c", seen: ${now - 29 * 60 * 1000}}, {user: "d"}]`);
    const users = () => db.rows('get sessions select user order id').map((r) => r.user);
    assert.deepEqual(users(), ['a', 'c', 'd']);
    assert.equal(count('get sessions count'), 3);
    assert.deepEqual(
      db.rows('get customers select id where id in (get sessions select id) order id').map((r) => r.id),
      [1, 3, 4],
    );
    db.now = () => now + 60 * 1000;
    assert.deepEqual(users(), ['a', 'd']);
    // The page sweeps nothing: the row is still in the file for a time it
    // is handed later, or earlier.
    db.now = () => 0;
    assert.deepEqual(users(), ['a', 'b', 'c', 'd']);
    db.now = () => now;
    assert.equal(db.schemas().find((s) => s.name === 'sessions').fields[1].index, 'ttl(30m)');
    db.close();
  }
});

// Bytes go out as JSON as a list of numbers, and are found by it: the
// module's scan reads the list beside a `bytes` field as the bytes it
// writes, as a `@hash` keys it, so both answer the row -- alone, beside
// another term, as a parameter and in an `in` -- as a native build does
// (fennec-core's tests/buckets.rs).
test('bytes are found by the list of numbers they go out as, through a @hash or not', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run(`create collection hashed (b bytes @hash, n int);
          create collection plain (b bytes, n int)`);
  for (const c of ['hashed', 'plain']) {
    db.run(`put ${c} [{b: [104, 105], n: 1}, {b: [1, 2], n: 2}, {b: "hi", n: 3}]`);
  }
  const ids = (sql, params) => db.rows(sql, params).map((r) => r.id);
  for (const [where, params] of [
    ['b = [104, 105]', []],
    ['b = [104, 105] and n >= 0', []],
    ['n >= 0 and b = [104, 105]', []],
    ['b = $1 and n > 0', [[104, 105]]],
    ['b in [[104, 105], [9]] and n > 0', []],
  ]) {
    const plain = ids(`get plain select id where ${where} order id`, params);
    assert.deepEqual(plain, [1, 3], where);
    assert.deepEqual(ids(`get hashed select id where ${where} order id`, params), plain, where);
  }
  db.close();
});

test('alter collection in the browser, and a file holding one loaded', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const cat = (...parts) => {
    const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
    parts.reduce((at, p) => (out.set(p, at), at + p.length), 0);
    return out;
  };
  const db = await Fennec.open(wasm);
  db.run('create collection o (customer text @hash, total int @sorted, status text)');
  db.run('put o [{customer: "a", total: 10, status: "open"}, {customer: "b", total: 20}]');
  const image = db.snapshot();
  db.journal();
  db.run('alter collection o add field note text @unique');
  db.run('alter collection o drop field status');
  db.run('alter collection o rename field total to amount');
  db.run('put o {customer: "c", amount: 30, note: "n"}');
  assert.throws(() => db.run('put o {customer: "d", note: "n"}'), /unique/);
  const tail = db.drain();
  const answers = (d) => ({
    rows: d.rows('get o select customer, amount, note order id'),
    ranged: d.rows('get o select customer where amount >= 20 order amount').map((r) => r.customer),
  });
  const want = {
    rows: [
      { customer: 'a', amount: 10, note: null },
      { customer: 'b', amount: 20, note: null },
      { customer: 'c', amount: 30, note: 'n' },
    ],
    ranged: ['b', 'c'],
  };
  assert.deepEqual(answers(db), want);
  // The image with the alters after it, and an image taken after them.
  const fromTail = await Fennec.open(wasm);
  fromTail.load(cat(image, tail.bytes));
  assert.deepEqual(answers(fromTail), want);
  const fromImage = await Fennec.open(wasm);
  fromImage.load(db.snapshot());
  assert.deepEqual(answers(fromImage), want);
  // A compact takes the dropped place out and answers the same.
  fromImage.run('compact');
  assert.deepEqual(answers(fromImage), want);
  for (const d of [db, fromTail, fromImage]) d.close();
});

test('json fields and paths in the browser, and a file holding them loaded', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection docs (title text, meta json)');
  await db.from('docs').insert([
    { title: 'a', meta: { lang: 'tr', source: { site: 'x', rank: 3 } } },
    { title: 'b', meta: { lang: 'en', source: { site: 'y', rank: 1 }, tags: ['ai'] } },
    { title: 'c', meta: { lang: 'tr', source: { site: 'z', rank: 7.5 } } },
    { title: 'd', meta: 'text' },
  ]);
  db.run('create index on docs (meta.lang) @hash');
  db.run('create index on docs (meta.source.rank) @sorted');
  const answers = async (d) => ({
    tr: (await d.from('docs').select('title').where('meta.lang', '=', 'tr').rows()).map((r) => r.title),
    ranked: (await d.from('docs').select('title', 'meta.source.site').where('meta.source.rank', '>=', 2)
      .order('meta.source.rank', 'desc').rows()),
    whole: (await d.from('docs').select('meta').where('title', 'b').rows())[0].meta,
  });
  const want = {
    tr: ['a', 'c'],
    ranked: [{ title: 'c', 'meta.source.site': 'z' }, { title: 'a', 'meta.source.site': 'x' }],
    whole: { lang: 'en', source: { rank: 1, site: 'y' }, tags: ['ai'] },
  };
  assert.deepEqual(await answers(db), want);
  assert.match(db.rows('explain get docs where meta.lang = "tr"').map((r) => r.plan).join(' '), /hash index on meta\.lang/);
  // A path set, and the rest of the object kept.
  await db.from('docs').where('title', 'a').update({ 'meta.source.rank': 4 });
  assert.deepEqual((await db.from('docs').select('meta').where('title', 'a').rows())[0].meta,
    { lang: 'tr', source: { rank: 4, site: 'x' } });
  // A list of numbers is kept as written: in the text, and handed as a
  // plain array, which goes over as f32s for a vector field and as JSON
  // for this one; a Float32Array as the numbers it holds.
  const many = [0.1, 12345678901, 3.141592653589793, -7, 19.99];
  db.run(`put docs {title: "l", meta: ${JSON.stringify(many)}}`);
  db.run('put docs {title: "p", meta: $1}', [many]);
  db.run('put docs {title: "f", meta: $1}', [new Float32Array([0.5, 0.1])]);
  await db.from('docs').insert({ title: 'o', meta: { n: many } });
  const got = (t, p = 'meta') => db.rows(`get docs select ${p} where title = "${t}"`)[0][p];
  assert.deepEqual(got('l'), many);
  assert.deepEqual(got('p'), many);
  assert.deepEqual(got('f'), [0.5, Math.fround(0.1)]);
  assert.deepEqual(got('o', 'meta.n'), many);
  assert.deepEqual(db.rows('get docs select title where meta = $1', [many]).map((r) => r.title), ['l', 'p']);
  db.run('del docs where title in ["l", "p", "f", "o"]');
  // A file holding them, loaded: the objects and the indexes come back.
  const again = await Fennec.open(wasm);
  again.load(db.snapshot());
  assert.deepEqual((await answers(again)).tr, ['a', 'c']);
  assert.equal(again.rows('get docs where meta.source.rank >= 4 count')[0].count, 2);
  for (const d of [db, again]) d.close();
});

test('fuse end to end on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection notes (body text @text, embed vector<2> @hnsw(cosine))');
  await db.from('notes').insert([
    { body: 'rust in the browser', embed: [0, 1] },
    { body: 'garbage collection', embed: [1, 0] },
    { body: 'rust and wasm', embed: [0.9, 0.1] },
  ]);
  // By text: 3 then 1. By vector: 2, 3, 1. The one on top of neither list
  // but high on both comes first; the one only the vector found, last.
  const rows = await db
    .from('notes')
    .select('body')
    .match('body', 'rust')
    .near('embed', [1, 0])
    .fuse()
    .rows();
  assert.deepEqual(
    rows.map((r) => r.body),
    ['rust and wasm', 'rust in the browser', 'garbage collection'],
  );
  assert.ok(Math.abs(rows[0]._score - (1 / 61 + 1 / 62)) < 1e-6, String(rows[0]._score));
  db.close();
});

test('collate tr on wasm is Intl.Collator("tr")', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  // Words over what the table covers -- Latin-1, Latin Extended-A to -C,
  // the IPA letters, combining marks, punctuation, currency -- each written
  // a second time with its case, its composition or an ignorable soft
  // hyphen changed, so the comparison reaches the accents and the case and
  // not only the letters. What the table leaves to ICU's normalisation stays
  // out: a second mark on one letter, and a case partner outside the table.
  const ranges = [[0x0, 0x370], [0x2000, 0x2070], [0x20a0, 0x20c1], [0x2c60, 0x2c80]];
  const range = (a, b) => Array.from({ length: b - a }, (_, i) => String.fromCodePoint(a + i));
  const covered = (s) => [...s].every((c) => ranges.some(([lo, hi]) => c.codePointAt(0) >= lo && c.codePointAt(0) < hi));
  const pools = [
    [...'abcçdefgğhıijklmnoöprsştuüvyzABCÇDEFGĞHIİJKLMNOÖPRSŞTUÜVYZâîûÂÎÛ'],
    range(0x20, 0x7f),
    [...range(0xa0, 0x300), ...range(0x2c60, 0x2c80)],
    [...range(0x2000, 0x2070), ...range(0x20a0, 0x20c1), '\t', '­'],
  ];
  const marks = range(0x300, 0x370);
  // `Math.imul`: a plain `*` loses the low bits past 2^53, and the
  // generator falls into a cycle too short to make 3000 words.
  let seed = 7;
  const rnd = (n) => {
    seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
    return seed % n;
  };
  const pick = (a) => a[rnd(a.length)];
  const words = new Set();
  while (words.size < 3000) {
    const pool = pools[rnd(pools.length)];
    let w = '';
    for (let i = rnd(6); i >= 0; i--) {
      const c = pick(rnd(4) ? pools[0] : pool);
      w += c;
      if (rnd(10) === 0 && c.normalize('NFD').length === 1) w += pick(marks);
    }
    words.add(w);
    const twin = [...w]
      .map((c) => {
        const t = [c.toUpperCase(), c.toLowerCase(), c.normalize('NFD'), c + '­', c][rnd(5)];
        return covered(t) ? t : c;
      })
      .join('');
    words.add(twin);
  }
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection words (w text)');
  await db.from('words').insert([...words].map((w) => ({ w })));
  const got = (await db.from('words').select('w').order('w', 'asc', { collate: 'tr' }).rows()).map(
    (r) => r.w,
  );
  // What ICU calls equal goes by its bytes, as a deterministic PostgreSQL
  // collation has it.
  const icu = new Intl.Collator('tr');
  const bytes = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
  assert.deepEqual(got, [...words].sort((a, b) => icu.compare(a, b) || bytes(a, b)));
  db.close();
});

test('a nocase field on wasm is its fold, held to Python\'s casefold() row for row', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  // Python's fold of every code point it changes (crates/fennec-core's
  // tools/casefold.py), applied a code point at a time: the reference the
  // module's fold shares no code with.
  const table = new Map();
  const src = await readFile(new URL('../crates/fennec-core/tests/casefold.txt', import.meta.url), 'utf8');
  for (const line of src.split('\n')) {
    if (!line || line.startsWith('#')) continue;
    const [cp, ...to] = line.split(' ').map((h) => parseInt(h, 16));
    table.set(cp, String.fromCodePoint(...to));
  }
  const fold = (s) => [...s].map((c) => table.get(c.codePointAt(0)) ?? c).join('');
  const pieces = ['a', 'Al', 'ice', 'İ', 'ı', 'I', 'straße', 'STRASSE', 'ẞ', 'ss', 'Σ', 'ς', 'οδο', 'Ꭰ', 'ꭰ', 'Ａ', 'ﬁ', 'K', 'é', 'é', 'ǅ', '0', '@x.com'];
  let seed = 7;
  const rnd = (n) => {
    seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
    return (seed >>> 12) % n;
  };
  const vocab = Array.from({ length: 40 }, () => Array.from({ length: 1 + rnd(3) }, () => pieces[rnd(pieces.length)]).join(''));
  const respell = (w) => [...w].map((c) => [c, c.toUpperCase(), c.toLowerCase()][rnd(3)]).join('');
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection nc (h text nocase @hash, s text nocase @sorted, p text nocase, g int)');
  db.run('create collection tw (h text @hash, s text @sorted, p text, g int)');
  const written = [];
  for (let i = 0; i < 600; i++) {
    const w = respell(vocab[rnd(vocab.length)]);
    written.push(w);
    db.run('put nc {h: $1, s: $1, p: $1, g: $2}', [w, i % 5]);
    db.run('put tw {h: $1, s: $1, p: $1, g: $2}', [fold(w), i % 5]);
  }
  const ids = (r) => r.rows.map((x) => x.id);
  const twin = (sql, params = []) => {
    const a = db.run(sql.replaceAll('COLL', 'nc'), params);
    const b = db.run(sql.replaceAll('COLL', 'tw'), params.map((p) => (typeof p === 'string' ? fold(p) : p)));
    return [a, b];
  };
  for (const f of ['h', 's', 'p']) {
    for (let k = 0; k < 25; k++) {
      const q = respell(vocab[rnd(vocab.length)]);
      for (const sql of [`get COLL where ${f} = $1`, `get COLL where ${f} >= $1 and g = 2`, `get COLL where ${f} in [$1, "nobody"]`, `get COLL where ${f} ~ $1`]) {
        const [a, b] = twin(sql, [q]);
        assert.deepEqual(ids(a), ids(b), `${sql} ${q}`);
      }
    }
    for (const sql of [`get COLL order ${f}`, `get COLL order ${f} desc limit 30`]) {
      const [a, b] = twin(sql);
      assert.deepEqual(ids(a), ids(b), sql);
    }
    // A group and a facet are one value a fold, shown as the first row to
    // hold it wrote it -- through the hash index's buckets and the scan.
    const first = (v) => written.find((w) => fold(w) === fold(v));
    const [a, b] = twin(`get COLL select ${f}, count() as n group ${f}`);
    assert.deepEqual(a.rows.map((r) => [fold(r[f]), r.n]), b.rows.map((r) => [r[f], r.n]), f);
    for (const r of a.rows) assert.equal(r[f], first(r[f]));
    const [x, y] = twin(`get COLL facet ${f}`);
    assert.deepEqual(x.facets[f].map((v) => [fold(v.value), v.count]), y.facets[f].map((v) => [v.value, v.count]), f);
    for (const v of x.facets[f]) assert.equal(v.value, first(v.value));
  }
  // `@unique` refuses another spelling, and `if absent` passes over it.
  db.run('create collection users (email text nocase @unique)');
  db.run('put users {email: "Straße@X.com"}');
  assert.throws(() => db.run('put users {email: "STRASSE@x.COM"}'), /is unique/);
  assert.equal(db.run('put users {email: "strasse@x.com"} if absent').count, 0);
  db.close();
});

test('a collate tr field pages by its last row on wasm, in Intl.Collator("tr") order', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  // A field in the collation compares in it too: `where name > $1` after
  // the last row of a page is the next page, as keyset paging wants, over
  // the scan and over a `@sorted` index alike.
  const letters = [...'abcçdefgğhıijklmnoöprsştuüvyzABCÇDEFGĞHIİJKLMNOÖPRSŞTUÜVYZâîûÂÎÛ'];
  // The high bits: an LCG's low ones cycle, the lowest six every 64 steps,
  // and `% 64` over them never made 600 names.
  let seed = 11;
  const rnd = (n) => {
    seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
    return (seed >>> 12) % n;
  };
  const names = new Set();
  while (names.size < 600) {
    let w = '';
    for (let i = rnd(5); i >= 0; i--) w += letters[rnd(letters.length)];
    names.add(w);
  }
  const icu = new Intl.Collator('tr');
  const bytes = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
  const want = [...names].sort((a, b) => icu.compare(a, b) || bytes(a, b));
  const { Fennec } = await import('./fennec.js');
  for (const index of ['', ' @sorted']) {
    const db = await Fennec.open(wasm);
    db.run(`create collection people (name text collate tr${index})`);
    await db.from('people').insert([...names].map((name) => ({ name })));
    const paged = [];
    for (;;) {
      let page = db.from('people').select('name').order('name').limit(25);
      if (paged.length) page = page.where('name', '>', paged[paged.length - 1]);
      const rows = (await page.rows()).map((r) => r.name);
      if (!rows.length) break;
      paged.push(...rows);
    }
    assert.deepEqual(paged, want, index || 'scan');
    db.close();
  }
});

test('collate und on wasm is Intl.Collator("und") in every script, handed the data a statement needs', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  // Words in a script each, now and then two scripts in one, with their
  // case changed or an accent composed another way: the comparison reaches
  // the accents and the case, and every chunk of the root's data but the
  // Latin one the module carries. The Han are common ones and one of
  // another plane: a character whose radical or strokes Unicode revised
  // since ICU 76 would move in Intl's ICU and not here.
  const scripts = [
    'aábcçdeéèêfghiíjklmnñoóöpqrsßtuúüvwxyzAÁBCÇDEÉFGHIÍJKLMNÑOÓÖPRSTUÚÜVWXYZăâđêôơưĂÂĐÊÔƠƯ',
    'αάβγδεέζηθικλμνξοπρσςτυφχψωΑΆΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩ',
    'абвгдеёжзийклмнопрстуфхцчшщъыьэюяіїєґАБВГДЕЁЖЗИЙКЛМНОПРСТУФХЦЧШЩЭЮЯІЇЄҐ',
    'աբգդեզէըթժիլխծկհձղճմյնշոչպջռսվտրցւփքօֆԱԲԳԴԵԶ',
    'אבגדהוזחטיכךלמםנןסעפףצץקרשת',
    'ابتثجحخدذرزسشصضطظعغفقكلمنهويءآأؤإئةىپچژکگی',
    'अआइईउऊएऐओऔकखगघङचछजझञटठडढणतथदधनपफबभमयरलवशषसह्ािीुूेैोौंः',
    'অআইঈউএকখগঘচছজঝটঠডঢণতথদধনপফবভমযরলশষসহািীুূেৈোৌ',
    'அஆஇஈஉஊஎஏஐஒஓகஙசஞடணதநபமயரலவழளறன்ாிீுூெேைொோ',
    'กขคฆงจฉชซฌญฎฏฐฑฒณดตถทธนบปผฝพฟภมยรลวศษสหฬอฮะัาำิีึืุูเแโใไ่้๊๋',
    'ກຂຄງຈຊຍດຕຖທນບປຜຝພຟມຢຣລວສຫອຮະັາິີຶືຸູເແໂໃໄ່້',
    'აბგდევზთიკლმნოპჟრსტუფქღყშჩცძწჭხჯჰ',
    'ሀለሐመሠረሰሸቀበተቸኀነኘአከኸወዐዘዠየደጀገጠጨጰጸፀፈፐ',
    '가각간갈감갑강개객거건걸검게격견결경고곡공과관광교구국군굴궁권귀규그극근글금기긴길김까꽃나남너노누눈느늘다단달담대더도동두드들등디따때또뜻라람러로루르를리마만말맛머먹면명모목무문물미민바반발밤방배백버번법벽변별병보복본봄부북분불비빛사산살삼상새색생서석선설성세소속손수숙순술숨쉬스시식신실심십아안알암앞애야약양어언얼엄업없여역연열염영예오온올옷와왕외요용우운울원월위유육으은을음응의이인일임입자작잔장재저적전절점정제조족종좌주죽준중즈즉증지직진질짐집차참창책처천철첫청초촌총최추축출충치친칠침카커코크키타터토통투트특파판팔패퍼편평포표품프피필하학한할함합항해행향허현형호혼화확환활황회효후훈휘흐흑흔흘흙흥희흰히힘',
    'あいうえおかがきぎくぐけげこごさざしじすずせぜそぞただちっつてでとどなにぬねのはばぱひびぴふぶぷへべぺほぼぽまみむめもゃやゅゆょよらりるれろわをんアイウエオカガキクケコサシスセソタチッツテトナニヌネノハバパヒビピフブプヘベペホボポマミムメモャヤュユョヨラリルレロワヲンー',
    '一丁七三上下不中九乙二人入八力十千口土大女子小山川工己巾干弓心戈手支文斗方日月木欠止毛水火爪父片牛犬玉瓜瓦甘生用田白皮目矛矢石示禾穴立竹米糸缶羊羽老耳肉臣自至舌舟色艸虫血行衣西見角言谷豆貝赤走足身車辛辰金長門阜隹雨青非面革音頁風飛食首香馬骨高鬼魚鳥鹿麦麻黄黒鼻齒學國語𠀀',
    '0123456789٠١٢٣٤٥٦٧٨٩०१२३४५६७८९๐๑๒๓๔５６７',
    '!"#$%&()*+,-./:;<=>?@[]^_{|}~¡¿§¶©®°±×÷€£¥₺₹←→↑↓∀∂∑√∞≈≠≤≥★☆♠♣♥♦♪☀☁✓✗😀😂🍕🎉👍🚀🌍',
    '𞤀𞤁𞤂𞤃𞤄𞤅𞤢𞤣𞤤𞤥𞤦𞤧',
  ].map((s) => [...s]);
  let seed = 23;
  const rnd = (n) => {
    seed = (Math.imul(seed, 1103515245) + 12345) & 0x7fffffff;
    return (seed >>> 12) % n;
  };
  const word = (letters) => {
    let w = '';
    for (let i = rnd(4); i >= 0; i--) w += letters[rnd(letters.length)];
    return w;
  };
  const words = new Set();
  while (words.size < 2000) {
    let w = word(scripts[rnd(scripts.length)]);
    if (rnd(6) === 0) w += ' ' + word(scripts[rnd(scripts.length)]);
    words.add(w);
    const twin = [w.toUpperCase(), w.toLowerCase(), w.normalize('NFD'), w.normalize('NFC')][rnd(4)];
    if (twin.normalize('NFD') === twin || twin.normalize('NFC') === twin) words.add(twin);
  }
  const icu = new Intl.Collator('und');
  const bytes = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
  const want = [...words].sort((a, b) => icu.compare(a, b) || bytes(a, b));

  const { readFile } = await import('node:fs/promises');
  const fetched = [];
  const collation = (name) => {
    fetched.push(name);
    return readFile(new URL(`./collate/${name}.bin`, import.meta.url));
  };
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm, { collation });
  db.run('create collection words (w text collate und @sorted)');
  // A write whose collated text needs data the module has not got is
  // refused before it changes anything, the data named.
  assert.throws(() => db.run('put words {w: $1}', ['Ελλάδα']), (e) => e.collation?.includes('greek'));
  assert.equal(db.rows('get words').length, 0);
  // The builder fetches what a statement needs and runs it again, each
  // chunk once.
  await db.from('words').insert([...words].map((w) => ({ w })));
  assert.equal(new Set(fetched).size, fetched.length, fetched.join());
  assert.ok(fetched.length >= 10, fetched.join());
  const got = (await db.from('words').select('w').order('w').rows()).map((r) => r.w);
  assert.deepEqual(got, want);

  // An image whose collated text needs data a module has not got loads
  // once handed it: its `@sorted` index was built without it.
  const image = db.snapshot();
  const again = await Fennec.open(wasm, { collation });
  assert.throws(() => again.load(image), (e) => e.collation?.includes('han'));
  await again.loadAsync(image);
  assert.deepEqual((await again.from('words').select('w').order('w').rows()).map((r) => r.w), want);

  // A read that orders text of no collation in one is refused too, and
  // answered once the module has the data.
  const plain = await Fennec.open(wasm, { collation });
  plain.run('create collection t (w text)');
  plain.run('put t [{w: "б"}, {w: "a"}, {w: "β"}]');
  assert.throws(() => plain.run('get t order w collate und'), (e) => e.collation?.length === 2);
  assert.deepEqual((await plain.query('get t order w collate und')).rows.map((r) => r.w), ['a', 'β', 'б']);

  // Data of other tables -- another version's -- is refused.
  const stale = await Fennec.open(wasm, {
    collation: async (name) => {
      const b = new Uint8Array(await readFile(new URL(`./collate/${name}.bin`, import.meta.url)));
      b[8] ^= 1;
      return b;
    },
  });
  await assert.rejects(stale.collation('greek'), /not this module's collation data/);
  // Without a source, the error says where the data would come from.
  const bare = await Fennec.open(wasm);
  await assert.rejects(bare.collation('greek'), /open the module with \{ collation \}/);
  for (const d of [db, again, plain, stale, bare]) d.close();
});

// The time zones' table is handed beside the collation data, as `zones`: a
// `bucket` by a zone's name is refused until it is, an offset written out
// needs none, and `query` fetches it and runs the statement again.
test('a bucket by a zone fetches the zones', { skip: !wasm }, async () => {
  const { readFile } = await import('node:fs/promises');
  const fetched = [];
  const collation = (name) => {
    fetched.push(name);
    return readFile(new URL(`./collate/${name}.bin`, import.meta.url));
  };
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm, { collation });
  db.run('create collection ev (at timestamp)');
  db.run('put ev [{at: "2026-10-24T22:30:00Z"}, {at: "2026-10-25T22:30:00Z"}]');
  const sql = "get ev select bucket(at, 1d, $1) as day, count() group day order day";
  assert.throws(() => db.run(sql, ['Europe/Berlin']), (e) => e.collation?.includes('zones'));
  assert.deepEqual(fetched, []);
  const fixed = db.rows(sql, ['+02:00']).map((r) => r.day);
  assert.deepEqual(fixed, ['2026-10-24T22:00:00Z', '2026-10-25T22:00:00Z']);
  // Berlin's 25-hour day of October 25 holds both.
  const rows = (await db.query(sql, ['Europe/Berlin'])).rows;
  assert.deepEqual(rows, [{ day: '2026-10-24T22:00:00Z', count: 2 }]);
  assert.deepEqual(fetched, ['zones']);
  db.close();
});

// A row's id is any number to 2^63 - 1: a page's rows not yet sent lie from
// 2^52 on. A facet over a filtered set holding one cut the id to 32 bits,
// set a bit past the end of the set's and trapped the module.
test('a facet counts a filtered set whose rows lie far apart', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (g text @hash, n int @sorted)');
  const near = Array.from({ length: 200 }, (_, i) => ({ id: i + 1, g: `g${i % 2}`, n: i }));
  const far = [2 ** 52, 2 ** 52 + 1, Number.MAX_SAFE_INTEGER].map((id) => ({ id, g: 'g1', n: 150 }));
  db.run('put t $1', [[...near, ...far]]);
  const [{ facets }] = (await db.batch(['get t where n >= 100 facet g, n ranges [0, 150, 200]'])).results;
  assert.deepEqual(facets.g, [{ value: 'g1', count: 53 }, { value: 'g0', count: 50 }]);
  assert.deepEqual(facets.n.map((r) => r.count), [50, 53]);
});

// Highlights are UTF-16 offsets: what a JavaScript string's `slice` takes,
// past an emoji and a Han character outside the first plane; the facets
// count every matched row, whatever the page, and come back on the rows.
// A shop's sidebar: the brands counted as though none were chosen, the
// prices by band out of the ordered index -- in the page as on a server.
test('disjunctive and range facets on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection p (brand text @hash, cat text @hash, price int @sorted)');
  await db.from('p').insert([
    { brand: 'acme', cat: 'tents', price: 900 },
    { brand: 'acme', cat: 'tents', price: 3000 },
    { brand: 'nova', cat: 'tents', price: 6000 },
    { brand: 'zeta', cat: 'tents', price: 12000 },
    { brand: 'zeta', cat: 'lamps', price: 100 },
  ]);
  const rows = await db
    .from('p')
    .where('cat', 'tents')
    .where('brand', 'acme')
    .facet('brand', { disjunctive: true })
    .facet('price', { ranges: [0, 2500, 5000, 10000] })
    .limit(10)
    .rows();
  assert.equal(rows.length, 2);
  assert.deepEqual(rows.facets, {
    brand: [{ value: 'acme', count: 2 }, { value: 'nova', count: 1 }, { value: 'zeta', count: 1 }],
    price: [{ value: [0, 2500], count: 1 }, { value: [2500, 5000], count: 1 }, { value: [5000, 10000], count: 0 }],
  });
});

test('highlight, snippet and facet on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection p (title text @text, brand text @hash, color text, tags [text])');
  const docs = [
    { title: '🦀 Rust phone case, İstanbul edition', brand: 'acme', color: 'red', tags: ['new', 'sale'] },
    { title: 'phone stand 𠮷 for ISTANBUL desks', brand: 'acme', color: 'blue', tags: ['sale'] },
    { title: 'a cable for any phone', brand: 'nova', color: 'red', tags: [] },
    { title: 'lens cap', brand: 'zeta', color: 'red' },
  ];
  await db.from('p').insert(docs);

  const q = db
    .from('p')
    .select('title')
    .highlight('title')
    .snippet('title', 3, { ellipsis: '…' })
    .match('title', 'phone istanbul')
    .facet('brand')
    .facet('color', { top: 1 })
    .facet('tags')
    .limit(1);
  const rows = await q.rows();
  assert.equal(rows.length, 1);
  for (const r of rows) {
    // Each mark, sliced out of the text as JavaScript slices it, is a word
    // the query holds -- folded as the index folds it.
    for (const [s, e] of r['highlight(title)']) {
      assert.ok(['phone', 'istanbul'].includes(r.title.slice(s, e).toLocaleLowerCase('tr')), r.title.slice(s, e));
    }
    const { text, marks } = r['snippet(title)'];
    for (const [s, e] of marks) assert.match(text.slice(s, e), /phone|stanbul|STANBUL/);
  }
  const first = (await db.from('p').select('title').highlight('title', { pre: '[', post: ']' }).match('title', 'istanbul').rows())
    .map((r) => r['highlight(title)']);
  assert.deepEqual(first.sort(), ['phone stand 𠮷 for [ISTANBUL] desks', '🦀 Rust phone case, [İstanbul] edition']);
  // The counts are over the three rows that hold `phone`, not the page of one.
  assert.deepEqual(rows.facets, {
    brand: [{ value: 'acme', count: 2 }, { value: 'nova', count: 1 }],
    color: [{ value: 'red', count: 2 }],
    tags: [{ value: 'sale', count: 2 }, { value: 'new', count: 1 }],
  });
  // `run` carries them beside the rows; a query without facets has none.
  assert.deepEqual((await q.run()).facets, rows.facets);
  assert.equal((await db.from('p').rows()).facets, undefined);
  assert.equal(db.rows('get p limit 0 facet brand').facets.brand.length, 3);
  // A live query is handed them too, and again after a write.
  const seen = [];
  const stop = db.live(db.from('p').where('color', 'red').facet('brand').limit(0), (r) => seen.push(r.facets.brand));
  await new Promise((r) => setTimeout(r, 0));
  await db.from('p').insert({ title: 'red phone', brand: 'zeta', color: 'red' });
  await new Promise((r) => setTimeout(r, 0));
  stop();
  assert.deepEqual(seen, [
    [{ value: 'acme', count: 1 }, { value: 'nova', count: 1 }, { value: 'zeta', count: 1 }],
    [{ value: 'zeta', count: 2 }, { value: 'acme', count: 1 }, { value: 'nova', count: 1 }],
  ]);
  // Refused where there is nothing to mark, or nothing a facet could count.
  assert.throws(() => db.run('get p select highlight(title)'), /needs `match`/);
  assert.throws(() => db.run('get p facet brand, brand'), /asked twice/);
  db.close();
});

// The browser module reads a `match` loosely as a server does: a typo, a
// word begun, the marks on what they matched, the refusal past the bound
// -- and its sorted words kept up by the writes after the first.
test('fuzzy and prefix on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection p (title text @text, n int)');
  await db.from('p').insert([
    { title: 'a database of documents', n: 0 },
    { title: 'databases and their indexes', n: 1 },
    { title: 'İstanbul has a database too', n: 2 },
    { title: 'nothing to see here', n: 3 },
  ]);
  const ns = async (text, opts) =>
    (await db.from('p').select('n').match('title', text, opts).limit(10).rows()).map((r) => r.n);
  assert.deepEqual(await ns('databse'), []);
  assert.deepEqual(await ns('databse', { fuzzy: true }), [0, 2]);
  assert.deepEqual((await ns('databasse', { fuzzy: true })).sort(), [0, 1, 2]);
  assert.deepEqual(await ns('İSTANBL', { fuzzy: true }), [2]);
  assert.deepEqual((await ns('datab', { prefix: true })).sort(), [0, 1, 2]);
  assert.deepEqual((await ns('nothing docu', { prefix: true })).sort(), [0, 3]);
  const marked = await db
    .from('p')
    .select('n')
    .highlight('title', { pre: '[', post: ']' })
    .match('title', 'indexs docum', { fuzzy: true, prefix: true })
    .rows();
  assert.deepEqual(
    marked.map((r) => r['highlight(title)']).sort(),
    ['a database of [documents]', 'databases and their [indexes]'],
  );
  // Written after the words were sorted, a word is found as one before.
  await db.from('p').insert({ title: 'a telescope', n: 4 });
  assert.deepEqual(await ns('telescpoe', { fuzzy: true }), [4]);
  db.run('del p where n = 4');
  assert.deepEqual(await ns('telescpoe', { fuzzy: true }), []);
  // Past the bound a word is refused, not cut.
  const many = Array.from({ length: 10_001 }, (_, i) => ({ title: `pre${i}`, n: 10 + i }));
  await db.from('p').insert(many);
  assert.throws(() => db.run('get p match title "pre" prefix limit 3'), /refused rather than cut/);
  assert.equal(db.rows('get p match title "pre19" prefix limit 3').length, 3);
  db.close();
});

// A word read loosely holds 255 characters in the module as on a server, and
// the walk goes no deeper than it whatever the index holds: a word of
// 100 000 letters a row holds, walked by a word at the bound and a short
// prefix, overflowed the engine's stack before -- "the module stopped
// (Maximum call stack size exceeded)" -- and is answered.
test('a word read loosely holds 255 characters on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection p (title text @text, n int)');
  const [at, over, long] = [255, 256, 100_000].map((n) => 'a'.repeat(n));
  const refused = /reads a word of (256|100000) characters, and a word read loosely holds 255 at most/;
  assert.throws(() => db.run('get p match title $1 fuzzy limit 3', [over]), refused);
  await db.from('p').insert([{ title: long, n: 0 }, { title: at, n: 1 }]);
  const ns = (text, opts) =>
    db.from('p').select('n').match('title', text, opts).limit(10).rows().then((r) => r.map((x) => x.n).sort());
  assert.deepEqual(await ns(at, { fuzzy: true }), [1]);
  assert.deepEqual(await ns(at, { prefix: true }), [0, 1]);
  assert.deepEqual(await ns(at, { fuzzy: true, prefix: true }), [0, 1]);
  assert.deepEqual(await ns('aaaaa', { fuzzy: true, prefix: true }), [0, 1]);
  for (const opts of [{ fuzzy: true }, { prefix: true }]) {
    for (const word of [over, long]) {
      await assert.rejects(ns(word, opts), refused);
    }
  }
  assert.deepEqual(await ns(long), [0]);
  db.close();
});

// ----------------------------------------------------------- HTTP endpoint
//
// Tests against a real server live on the Rust side (`crates/fennec-http/tests`).
// What is checked here is what the client sends and how it normalises the
// response; node's own HTTP server is enough for that.

import { createServer } from 'node:http';
import { connect, FennecHttp } from './fennec.js';

/** A small server that records requests and returns a canned response. */
async function stub(handler) {
  const seen = [];
  const server = createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      seen.push({ method: req.method, url: req.url, headers: req.headers, body: JSON.parse(body || 'null') });
      const [status, payload] = handler(seen.at(-1));
      res.writeHead(status, { 'content-type': 'application/json' });
      res.end(JSON.stringify(payload));
    });
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  return { url: `http://127.0.0.1:${server.address().port}`, seen, close: () => server.close() };
}

test('the HTTP transport sends the text the builder generated', async () => {
  const s = await stub(() => [200, [{ title: 'a' }]]);
  try {
    const db = connect(s.url);
    const rows = await db.from('articles')
      .select('title')
      .where('year', '>=', 2024)
      .near('embed', new Float32Array([1, 2]))
      .limit(5)
      .rows();

    assert.deepEqual(rows, [{ title: 'a' }]);
    assert.equal(s.seen[0].method, 'POST');
    assert.equal(s.seen[0].url, '/query');
    assert.deepEqual(s.seen[0].body, {
      query: 'get articles select title where year >= $1 near embed $2 limit $3',
      params: [2024, [1, 2], 5],
    });
  } finally {
    s.close();
  }
});

// A named statement's call: `call <name> $1`, the arguments the one
// parameter; the builder's text is held to the golden file, this holds what
// the client does with it.
test('a call sends call <name> $1 over /query, its options as run takes them', async () => {
  const s = await stub((req) => (req.body.query.startsWith('call stamp') ? [200, { affected: 1 }] : [200, [{ id: 1 }]]));
  try {
    const db = connect(s.url);
    assert.deepEqual(await db.call('transfer', { from: 1, to: 2, amount: 300 }), { rows: [{ id: 1 }] });
    assert.equal(s.seen[0].url, '/query');
    assert.deepEqual(s.seen[0].body, { query: 'call transfer $1', params: [{ from: 1, to: 2, amount: 300 }] });
    assert.equal(s.seen[0].headers['idempotency-key'], undefined);
    assert.equal(s.seen[0].headers['fennec-read'], undefined);

    // No arguments, claims, and the options of `run`: a key, a wait.
    const w = await db.call('stamp', undefined, { idempotencyKey: 'k1', wait: 250, claims: { sub: 'alice' } });
    assert.equal(w.kind, 'affected');
    assert.deepEqual(s.seen[1].body, { query: 'call stamp as $1', params: [{ sub: 'alice' }] });
    assert.equal(s.seen[1].headers['idempotency-key'], 'k1');
    assert.equal(s.seen[1].headers['fennec-wait'], '250');
    // The client's own key is a call's too.
    await db.withIdempotencyKey('k2').call('stamp');
    assert.equal(s.seen[2].headers['idempotency-key'], 'k2');
    assert.deepEqual(s.seen[2].body, { query: 'call stamp', params: [] });

    // Values are parameters, never text; a name is held to the engine's rule
    // before anything is sent.
    await db.call('since', { at: new Date('2026-09-19T12:34:56.789Z'), embed: new Float32Array([0.5, 1]) });
    assert.deepEqual(s.seen[3].body.params, [{ at: '2026-09-19T12:34:56.789Z', embed: [0.5, 1] }]);
    await assert.rejects(db.call('stamp; del docs'), /invalid statement name/);
    await assert.rejects(db.call('stamp', [1]), /an object of values by name/);
    assert.equal(s.seen.length, 4);

    // A call is a batch's statement as a query is, for the server's token.
    const { statementOf } = await import('./builder.js');
    assert.deepEqual(statementOf(call('mine', { limit: 1 }), 0), ['call mine $1', [{ limit: 1 }]]);
    assert.ok(call('stamp') instanceof Call);
  } finally {
    s.close();
  }
});

test('a call marked read goes near on a client reading near, and home otherwise', async () => {
  const s = await stub(() => [200, [{ n: 1 }]]);
  try {
    const near = connect(s.url, { reads: 'nearest' });
    await near.call('history', { id: 1 }, { read: true });
    assert.equal(s.seen[0].headers['fennec-read'], 'replica');
    // Not marked: home, as every statement not known to read is.
    await near.call('history', { id: 1 });
    assert.equal(s.seen[1].headers['fennec-read'], undefined);
    // A client reading home sends no mark either way.
    await connect(s.url).call('history', { id: 1 }, { read: true });
    assert.equal(s.seen[2].headers['fennec-read'], undefined);
  } finally {
    s.close();
  }
});

test('a call refused is a FennecError with the status and the statement\'s reason', async () => {
  const bodies = {
    transfer: [412, { error: 'unmet: `set accounts` wrote 0 rows, and requires 1 (`insufficient funds`)', at: 1, reason: 'insufficient funds' }],
    ghost: [404, { error: 'no statement `ghost`' }],
    mine: [403, { error: 'the claim `sub` is missing' }],
  };
  const s = await stub((req) => bodies[req.body.query.split(' ')[1]]);
  try {
    const db = connect(s.url);
    await assert.rejects(db.call('transfer', { from: 1, to: 2, amount: 300 }), (e) => {
      assert.ok(e instanceof FennecError);
      assert.deepEqual([e.status, e.at, e.reason], [412, 1, 'insufficient funds']);
      return true;
    });
    await assert.rejects(db.call('ghost'), (e) => e instanceof FennecError && e.status === 404);
    await assert.rejects(db.call('mine'), (e) => e instanceof FennecError && e.status === 403 && e.reason === undefined);
  } finally {
    s.close();
  }
});

// A query that asks for facets is answered `{rows, facets}` rather than the
// bare array, and the rows carry them as a page's do.
test('the HTTP transport hands facets beside the rows', async () => {
  const facets = { brand: [{ value: 'acme', count: 3 }] };
  const s = await stub(() => [200, { rows: [{ title: 'a' }], facets }]);
  try {
    const db = connect(s.url);
    const rows = await db.from('articles').select('title').facet('brand').limit(1).rows();
    assert.deepEqual([...rows], [{ title: 'a' }]);
    assert.deepEqual(rows.facets, facets);
    assert.equal(s.seen[0].body.query, 'get articles select title limit $1 facet brand');
    assert.deepEqual((await db.rows('get articles facet brand')).facets, facets);
  } finally {
    s.close();
  }
});

test('HTTP and wasm generate the same query text', async () => {
  const s = await stub(() => [200, []]);
  try {
    const q = (db) => db.from('t').where('a', 1).where({ b: { has: 'x' } }).order('c', 'desc').limit(3);
    const local = q({ from: (n) => from(n) }).toFennecQL();
    await q(connect(s.url)).rows();
    assert.equal(s.seen[0].body.query, local[0]);
    assert.deepEqual(s.seen[0].body.params, local[1]);
  } finally {
    s.close();
  }
});

// The golden file every builder is held to: the JS builder is its
// reference, so each case run through it again gives what the file says.
test('the builder makes what integrations/builder-golden.json says, case by case', async () => {
  const { run, GOLDEN } = await import('./golden.mjs');
  const cases = JSON.parse(await readFile(GOLDEN, 'utf8'));
  assert.ok(cases.length >= 60, `${cases.length} cases`);
  for (const k of cases) {
    const want = 'error' in k ? { error: k.error } : { text: k.text, params: k.params };
    assert.deepEqual(await run(k.steps), want, k.name);
  }
});

// The builder tells a list that folds its rows by the names of the engine's
// aggregates: over one it lacked, `first()` asked for `limit 1`, which picks the
// rows folded, and `approx_count_distinct(user)` answered 1 of any number. The
// names are read where the engine has them, and each has its golden case,
// which every SDK's own test reads.
test('first() asks for the one row of each aggregate the engine has, as it is', async () => {
  const src = await readFile(new URL('../crates/fennec-core/src/query.rs', import.meta.url), 'utf8');
  const [, count, list] = src.match(/pub const AGGREGATES: \[&str; (\d+)\] = \[([^\]]*)\];/) ?? [];
  const names = [...(list ?? '').matchAll(/"(\w+)"/g)].map((m) => m[1]);
  assert.ok(names.length >= 10, `${names.length} aggregates read off query.rs`);
  assert.equal(names.length, Number(count));
  const { GOLDEN } = await import('./golden.mjs');
  const firsts = JSON.parse(await readFile(GOLDEN, 'utf8')).filter((k) => k.steps.at(-1).op === 'first');
  for (const name of names) {
    let sent;
    await from('visits').select(expr(`${name}(seen)`)).bind((sql) => ((sent = sql), { rows: [] })).first();
    assert.equal(sent, `get visits select ${name}(seen)`, `${name}: AGGREGATE_CALL in web/builder.js lacks it`);
    const text = `get visits select ${name}(seen) as of_all`;
    assert.ok(firsts.some((k) => k.text === text), `${name}: web/golden.mjs has no \`first\` over it`);
  }
});

test('a field called t is a field, not a condition node', () => {
  assert.deepEqual(q().where({ t: 'or' }).toFennecQL(), ['get articles where t = $1', ['or']]);
  assert.deepEqual(q().where(or({ t: 'not' }, { u: 1 })).toFennecQL(), [
    'get articles where t = $1 or u = $2',
    ['not', 1],
  ]);
});

test('a write refuses a lookup rather than drop it', async () => {
  const exec = () => ({ count: 0 });
  const withLookup = q().where('id', 1).lookup('remarks', { on: 'article_id', required: true });
  await assert.rejects(() => withLookup.bind(exec).delete(), /delete cannot be used with `lookup`/);
  assert.throws(() => withLookup.toUpdate({ a: 1 }), /update cannot be used with `lookup`/);
});

test('HTTP response shapes are normalised', async () => {
  const s = await stub((req) =>
    req.body.query.startsWith('put') ? [200, { affected: 2 }] : [200, [{ count: 7 }]],
  );
  try {
    const db = connect(s.url);
    assert.equal(await db.from('t').insert([{ a: 1 }, { a: 2 }]), 2);
    assert.equal(await db.from('t').where('a', 1).count(), 7);
  } finally {
    s.close();
  }
});

test('an HTTP error becomes a FennecError, the token goes into the header', async () => {
  const s = await stub((req) =>
    req.headers.authorization === 'Bearer secret'
      ? [400, { error: 'not found: field `missing`' }]
      : [401, { error: 'invalid or missing token' }],
  );
  try {
    await assert.rejects(() => connect(s.url).from('t').rows(), /invalid or missing token/);
    await assert.rejects(
      () => connect(s.url, { token: 'secret' }).from('t').rows(),
      /not found: field `missing`/,
    );
  } finally {
    s.close();
  }
});

test('a clear error when fetch is missing', () => {
  const original = globalThis.fetch;
  delete globalThis.fetch;
  try {
    assert.throws(() => new FennecHttp('http://x'), FennecError);
    // A hand-supplied fetch is always valid (a proxied version, for instance).
    assert.ok(new FennecHttp('http://x', { fetch: () => {} }));
  } finally {
    globalThis.fetch = original;
  }
});

test("a tenant's quota is the error's: its name and the wait the server asks for", async () => {
  const answers = [
    new Response(JSON.stringify({ error: 'past its quota of 5 rows', quota: 'rows' }), {
      status: 507,
      headers: { 'content-type': 'application/json', 'fennec-quota': 'rows' },
    }),
    new Response(JSON.stringify({ error: 'past its quota of 2 writes a second', quota: 'writes', retry_after: 1 }), {
      status: 429,
      headers: { 'content-type': 'application/json', 'fennec-quota': 'writes', 'retry-after': '3' },
    }),
    new Response(JSON.stringify({ error: 'past its quota', quota: 'bytes', completed: 0, at: 1 }), {
      status: 507,
      headers: { 'content-type': 'application/json', 'fennec-quota': 'bytes' },
    }),
  ];
  // The error as a caller meets it once no try is left: here, the first.
  const db = new FennecHttp('http://x', { fetch: async () => answers.shift(), retry: false });
  const rows = await db.run('put notes {n: 6}').catch((e) => e);
  assert.ok(rows instanceof FennecError);
  assert.equal(rows.status, 507);
  assert.equal(rows.quota, 'rows');
  assert.equal(rows.retryAfter, undefined, 'a full file is not helped by waiting');
  const rate = await db.run('put notes {n: 7}').catch((e) => e);
  assert.equal(rate.status, 429);
  assert.equal(rate.quota, 'writes');
  assert.equal(rate.retryAfter, 3, 'the header over the body');
  const batch = await db.batch(['put notes {n: 8}', 'put notes {n: 9}']).catch((e) => e);
  assert.equal(batch.quota, 'bytes');
  assert.equal(batch.at, 1);
  assert.equal(batch.completed, 0);
});

test('a tenant being moved says when to come back, in its body as in its header', async () => {
  const answers = [
    // A page reads a header only where CORS exposes it: the body says it too.
    new Response(JSON.stringify({ error: 'the tenant is being moved; retry shortly', retry_after: 1 }), {
      status: 503,
      headers: { 'content-type': 'application/json' },
    }),
  ];
  const db = new FennecHttp('http://x', { fetch: async () => answers.shift(), retry: false });
  const moved = await db.run('put notes {n: 1}').catch((e) => e);
  assert.ok(moved instanceof FennecError);
  assert.equal(moved.status, 503);
  assert.equal(moved.retryAfter, 1);
  assert.equal(moved.quota, undefined, 'a move is no quota');
});

test("a write answered after its lease lapsed says its outcome is unknown, and where it left the node", async () => {
  const answers = [
    new Response(JSON.stringify({ error: 'the write landed', outcome: 'unknown', seq: 7, history: '1-00000000000000ab' }), {
      status: 500,
      headers: { 'content-type': 'application/json' },
    }),
    new Response(JSON.stringify({ error: 'sync error: disk full' }), {
      status: 500,
      headers: { 'content-type': 'application/json' },
    }),
    // A later server's word, handed on as a code is; what is no word is none.
    ...['partly', 7].map(
      (outcome) => new Response(JSON.stringify({ error: 'half of it', outcome, seq: 9, history: '1-00000000000000ab' }), { status: 500 }),
    ),
  ];
  const db = new FennecHttp('http://x', { fetch: async () => answers.shift() });
  const lapsed = await db.run('put notes {n: 1}').catch((e) => e);
  assert.ok(lapsed instanceof FennecError);
  assert.deepEqual([lapsed.status, lapsed.outcome, lapsed.seq, lapsed.history], [500, 'unknown', 7, '1-00000000000000ab']);
  assert.equal(db.seq, null, "the answer's position is not the client's");
  const failed = await db.run('put notes {n: 2}').catch((e) => e);
  assert.deepEqual([failed.status, failed.outcome, failed.seq], [500, undefined, undefined]);
  const later = await db.run('put notes {n: 3}').catch((e) => e);
  assert.deepEqual([later.status, later.outcome, later.seq, later.history], [500, 'partly', 9, '1-00000000000000ab']);
  const none = await db.run('put notes {n: 4}').catch((e) => e);
  assert.deepEqual([none.status, none.outcome, none.seq], [500, undefined, undefined]);
});

// ------------------------------------------------------------------ lookup

test('lookup is terminal: its clauses bind to the child', () => {
  const [sql, p] = from('products')
    .where('price', '>', 100)
    .limit(20)
    .lookup('reviews', {
      on: 'product_id',
      select: ['body', 'stars'],
      where: { stars: { gte: 4 } },
      order: [['created', 'desc']],
      limit: 3,
    })
    .toFennecQL();
  assert.equal(
    sql,
    'get products where price > $1 limit $2 lookup reviews on product_id ' +
      'select body, stars where stars >= $3 order created desc limit $4',
  );
  // The child's parameters follow the parent's, because the clause is last.
  assert.deepEqual(p, [100, 20, 4, 3]);
});

test('lookup defaults the parent key to id, and can name it', () => {
  assert.equal(
    from('products').lookup('reviews', { on: 'product_id' }).toFennecQL()[0],
    'get products lookup reviews on product_id',
  );
  assert.equal(
    from('products')
      .lookup('tags', { on: 'sku', parentKey: 'sku', order: 'label' })
      .toFennecQL()[0],
    'get products lookup tags on sku = sku order label asc',
  );
});

test('lookup refuses what the engine refuses', () => {
  assert.throws(
    () => from('p').near('e', [1, 0]).lookup('r', { on: 'k' }).toFennecQL(),
    /lookup cannot be combined with near/,
  );
  assert.throws(
    () => from('p').match('body', 'x').lookup('r', { on: 'k' }).toFennecQL(),
    /lookup cannot be combined with match/,
  );
  assert.throws(
    () => from('p').lookup('p', { on: 'k' }).toFennecQL(),
    /cannot look itself up/,
  );
  assert.throws(() => from('p').lookup('r', {}), /lookup needs `on`/);
});

test('required goes into the clause and changes what count is allowed to do', () => {
  assert.equal(
    from('products')
      .lookup('reviews', { on: 'product_id', required: true, where: { stars: { gte: 4 } } })
      .toFennecQL()[0],
    'get products lookup reviews on product_id required where stars >= $1',
  );
});

test('count needs a required lookup, because there is nothing to attach to', async () => {
  const exec = { run: () => ({ columns: ['count'], rows: [{ count: 2 }] }) };
  // `count` collapses the rows children hang from -- unless they are only
  // deciding who is counted.
  await assert.rejects(
    from('p').lookup('r', { on: 'k' }).bind(exec).count(),
    /count cannot be used with lookup unless it is required/,
  );
  assert.equal(await from('p').lookup('r', { on: 'k', required: true }).bind(exec).count(), 2);
});

test('lookup names go through the same identifier check as every other name', () => {
  assert.throws(() => from('p').lookup('r; del p; --', { on: 'k' }), FennecError);
  assert.throws(() => from('p').lookup('r', { on: 'a.b' }), FennecError);
  assert.throws(
    () => from('p').lookup('r', { on: 'k', order: [['a', 'sideways']] }),
    /asc.*desc/,
  );
});

test('a text of several writes lands whole or not at all', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection a (n int); create collection b (n int)');
  assert.throws(() => db.run('put a {n: 1}; put b {n: 2}; put a {nofield: 3}'), /nofield/);
  assert.deepEqual(db.run('get a').rows, []);
  assert.deepEqual(db.run('get b').rows, []);
  db.run('put a {n: 1}; put b {n: 2}');
  assert.deepEqual(db.run('get a select n').rows, [{ n: 1 }]);
  assert.deepEqual(db.run('get b select n').rows, [{ n: 2 }]);
  // A schema change is one of the text's writes, put back with the rest.
  assert.throws(
    () => db.run('create collection c (n int); put c {n: 1}; drop collection a; create index on b (n) @hash; put b {nofield: 4}'),
    /nofield/,
  );
  assert.throws(() => db.run('get c'), /collection `c`/);
  assert.deepEqual(db.run('get a select n').rows, [{ n: 1 }]);
  assert.throws(() => db.run('create index on a (n) @hash; drop collection a; put b {nofield: 5}'), /nofield/);
  db.run('create index on b (n) @hash');
  assert.deepEqual(db.run('get b select n where n = 2').rows, [{ n: 2 }]);
});

test('lookup end to end on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection products (name text, price int)');
  db.run('create collection reviews (product_id int @hash, stars int, body text)');
  await db.from('products').insert([
    { name: 'Kahve', price: 12000 },
    { name: 'Demlik', price: 34000 },
  ]);
  await db.from('reviews').insert([
    { product_id: 1, stars: 5, body: 'guzel' },
    { product_id: 1, stars: 3, body: 'idare eder' },
    { product_id: 1, stars: 4, body: 'hizli kargo' },
  ]);

  const rows = await db
    .from('products')
    .select('name')
    .lookup('reviews', {
      on: 'product_id',
      select: ['stars'],
      where: { stars: { gte: 4 } },
      order: [['stars', 'desc']],
      limit: 2,
    })
    .rows();

  assert.deepEqual(rows, [
    { name: 'Kahve', reviews: [{ stars: 5 }, { stars: 4 }] },
    // A parent with no matching children keeps its row and an empty group:
    // the page is the parents.
    { name: 'Demlik', reviews: [] },
  ]);
});

test('a second lookup chains onto the first instead of replacing it', () => {
  const [sql, p] = from('shops')
    .limit(20)
    .lookup('orders', { on: 'shop_id', where: { paid: true }, limit: 3 })
    .lookup('lines', { on: 'order_id', select: 'item', limit: 5 })
    .toFennecQL();
  assert.equal(
    sql,
    'get shops limit $1 lookup orders on shop_id where paid = $2 limit $3 ' +
      'lookup lines on order_id select item limit $4',
  );
  assert.deepEqual(p, [20, true, 3, 5]);
});

test('a chain refuses a repeated collection and a chain too deep', () => {
  // A collection may appear once in a query: two levels down the driving
  // one would be back in scope, and `on child = parent` could mean either.
  assert.throws(
    () =>
      from('shops')
        .lookup('orders', { on: 'shop_id' })
        .lookup('shops', { on: 'id', parentKey: 'shop_id' })
        .toFennecQL(),
    /shops cannot look itself up/,
  );
  let q = from('shops');
  for (let i = 0; i < 9; i++) q = q.lookup(`c${i}`, { on: 'k' });
  assert.throws(() => q.toFennecQL(), /chained too deep/);
});

test('aggregates end to end on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection orders (status text @hash, total int)');
  await db.from('orders').insert([
    { status: 'paid', total: 30 },
    { status: 'paid', total: 12 },
    { status: 'open', total: 7 },
    { status: 'open' },
  ]);
  const rows = await db
    .from('orders')
    .select('status', 'count(*)', 'sum(total)', 'avg(total)')
    .group('status')
    .order('sum(total)', 'desc')
    .rows();
  assert.deepEqual(rows, [
    { status: 'paid', count: 2, 'sum(total)': 42, 'avg(total)': 21 },
    { status: 'open', count: 2, 'sum(total)': 7, 'avg(total)': 7 },
  ]);
  const [whole] = await db.from('orders').select('min(total)', 'max(total)').rows();
  assert.deepEqual(whole, { 'min(total)': 7, 'max(total)': 30 });
});

test('bars, distinct counts and computed columns end to end on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec, bucket, countDistinct, first, last, expr: ex } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection ticks (sym text @hash, at timestamp @sorted, px float, qty int, user int)');
  const t0 = Date.parse('2026-09-19T10:00:00Z');
  // Written out of time order: open and close go by `at`, not by id.
  await db.from('ticks').insert([
    { sym: 'S', at: new Date(t0 + 30_000), px: 10.5, qty: 2, user: 1 },
    { sym: 'S', at: new Date(t0 + 1_000), px: 10, qty: 1, user: 2 },
    { sym: 'S', at: new Date(t0 + 59_000), px: 11, qty: 3, user: 1 },
    { sym: 'S', at: new Date(t0 + 61_000), px: 12, qty: 4, user: 3 },
  ]);
  const bars = await db
    .from('ticks')
    .select(
      bucket('at', '1m').as('minute'),
      first('px', 'at').as('open'),
      'max(px)',
      'min(px)',
      last('px', 'at').as('close'),
      ex('sum(px * qty) / sum(qty)').as('vwap'),
      countDistinct('user'),
    )
    .where('sym', 'S')
    .group('minute')
    .rows();
  assert.deepEqual(bars, [
    { minute: '2026-09-19T10:00:00Z', open: 10, 'max(px)': 11, 'min(px)': 10, close: 11, vwap: (10.5 * 2 + 10 + 33) / 6, 'count(distinct user)': 2 },
    { minute: '2026-09-19T10:01:00Z', open: 12, 'max(px)': 12, 'min(px)': 12, close: 12, vwap: 12, 'count(distinct user)': 1 },
  ]);
  const [row] = await db.from('ticks').select('qty', ex('px * qty * ?', 2).as('twice')).order('at').limit(1).rows();
  assert.deepEqual(row, { qty: 1, twice: 20 });
});

test('lookup chain end to end on wasm', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection shops (name text)');
  db.run('create collection orders (shop_id int @hash, code text)');
  db.run('create collection lines (order_id int @hash, item text)');
  await db.from('shops').insert([{ name: 'Merkez' }, { name: 'Depo' }]);
  await db.from('orders').insert([
    { shop_id: 1, code: 'A' },
    { shop_id: 1, code: 'B' },
  ]);
  await db.from('lines').insert([
    { order_id: 1, item: 'kahve' },
    { order_id: 1, item: 'demlik' },
  ]);

  const rows = await db
    .from('shops')
    .select('name')
    .lookup('orders', { on: 'shop_id', select: 'code' })
    .lookup('lines', { on: 'order_id', select: 'item' })
    .rows();

  assert.deepEqual(rows, [
    {
      name: 'Merkez',
      orders: [
        { code: 'A', lines: [{ item: 'kahve' }, { item: 'demlik' }] },
        // Order B has no lines: an empty array, not a missing key.
        { code: 'B', lines: [] },
      ],
    },
    { name: 'Depo', orders: [] },
  ]);
});

// A parameter that is a vector goes into the module as its f32s beside the
// JSON, and has to store what the JSON did: the same f32s, `-0` as `0`, and
// a number that is not finite still written as JSON, where it is `null`.
test('vectors handed over as f32s store what JSON stored', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const [f32s, text] = [await Fennec.open(wasm), await Fennec.open(wasm)];
  for (const db of [f32s, text]) db.run('create collection t (n int, v vector<4> @hnsw(l2))');
  const vectors = [
    [0.1, -0, 1e-7, 3],
    Float32Array.of(0.5, -0, 2.5e-30, 7),
    new Float64Array([1 / 3, 2 / 3, 1e10, -1e-20]),
    Int32Array.of(1, -2, 3, 16777217),
  ];
  vectors.forEach((v, n) => {
    f32s.run('put t {n: $1, v: $2}', [n, v]);
    text.run(`put t {n: ${n}, v: [${Array.from(v, (x) => JSON.stringify(x)).join(', ')}]}`);
  });
  await f32s.from('t').insert({ n: 9, v: Float32Array.of(-0.25, 0, 1, 2) });
  text.run('put t {n: 9, v: [-0.25, 0, 1, 2]}');
  assert.deepEqual(f32s.snapshot(), text.snapshot());
  // A query's vector is a parameter too.
  const q = 'get t near v $1 exact limit 3';
  assert.deepEqual(f32s.rows(q, [Float32Array.of(1, 0, 0, 0)]), text.rows(q, [[1, 0, 0, 0]]));
  // Not finite: JSON as before, where it is `null`, which no vector holds.
  assert.throws(() => f32s.run('put t {n: 10, v: $1}', [[1, NaN, 2, 3]]));
  assert.equal(f32s.rows('get t where n = 10').length, 0);
});

// A vector's component is a number an f32 holds: `1e39`, which an f32
// rounds to its infinity, and a NaN or an infinity a typed array holds are
// refused naming the field and the element, as a server refuses them, in a
// write and in `near`'s query vector, where they were stored to come back
// as `null`. The module checks four lanes at a time and the rest past them
// alone, so a vector of 9 holds one at each place. A `[float]` keeps `1e39`
// as written; the largest f32 and the smallest subnormal are taken.
test('a vector component no f32 holds is refused naming the element, in the module', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection t (v vector<9>, e vector<3> @hnsw(cosine), h vector<3, f16>, fs [float])');
  const range = "a vector's component is a number at most 3\\.4028235e38 either side of 0";
  const refused = (field, at) => new RegExp(`field \`${field}\`, element ${at}: ${range}`);
  for (let at = 0; at < 9; at++) {
    for (const bad of [1e39, -3.5e38, 3.4028236e38, NaN, Infinity, -Infinity]) {
      const v = Array.from({ length: 9 }, (_, k) => (k === at ? bad : k / 8));
      const what = `${bad} at ${at}`;
      // An array's NaN and infinities go as JSON's `null`, which no vector
      // takes either; its 1e39 goes over as the f32 it rounds to.
      if (Number.isFinite(bad)) {
        assert.throws(() => db.run('put t {v: $1}', [v]), refused('v', at), what);
        assert.throws(() => db.run(`put t {v: [${v.join(', ')}]}`), refused('v', at), what);
      }
      assert.throws(() => db.run('put t {v: $1}', [Float32Array.from(v)]), refused('v', at), what);
      assert.throws(() => db.run('put t {v: $1}', [Float64Array.from(v)]), refused('v', at), what);
    }
  }
  const query = (at) => new RegExp(`the query vector for \`e\`, element ${at}: ${range}`);
  assert.throws(() => db.rows('get t near e $1 limit 1', [[0, 1e39, 0]]), query(1));
  assert.throws(() => db.rows('get t near e $1 limit 1', [Float32Array.of(0, 0, NaN)]), query(2));
  assert.throws(() => db.rows("get t near e '[-1e39, 0, 0]' limit 1"), query(0));
  const half = /field `h`, element 1: an f16 vector's component is a number at most 65504 either side of 0/;
  assert.throws(() => db.run('put t {h: $1}', [[0, 65520, 0]]), half);
  assert.throws(() => db.run('put t {h: $1}', [Float32Array.of(0, NaN, 0)]), half);
  assert.equal(db.rows('get t count')[0].count, 0);
  // What an f32 and an f16 hold goes in; a [float] keeps a float's 1e39.
  const max = 3.4028234663852886e38;
  db.run('put t {e: $1, h: $2, fs: $3}', [[max, -max, 1.401298464324817e-45], [65504, -65519, 1e-8], [1e39, 0.5]]);
  const [row] = db.rows('get t select e, h, fs');
  assert.deepEqual(row.e.map(Math.fround), [max, -max, 1.401298464324817e-45]);
  assert.deepEqual(row.h, [65504, -65504, 0]);
  assert.deepEqual(row.fs, [1e39, 0.5]);
  assert.equal(db.rows('get t near e $1 limit 1', [[max, -max, 0]]).length, 1);
  db.close();
});

// A sync's replica writes the server's rows as `put <c> $1`, the rows one
// parameter, where it wrote the builder's text, a parameter a value: the
// rows a stream hands it must land as they did, every type, written over
// a held id as `put` writes, and refused in the same words.
test("the server's rows land through put <c> $1 as through the builder's text", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const [built, param] = [await Fennec.open(wasm), await Fennec.open(wasm)];
  for (const db of [built, param]) {
    db.run(`create collection t (title text @text, n int @sorted, f float, ok bool, at timestamp,
      loc geo, meta json, xs [int], fs [float], tags [text], sp sparse<8>, b bytes,
      e vector<3> @hnsw(cosine), u text @unique, k text @hash)`);
  }
  // As a stream's line has them: the server's text, parsed. A whole number
  // past 2^53 is the double JSON.parse reads, which goes back as its
  // shortest digits -- 2^60 as 1152921504606847000 -- and is read as 2^60.
  const rows = (text) => JSON.parse(text);
  const both = async (list) => {
    const errors = [];
    for (const write of [() => built.from('t').insert(list), () => param.query('put t $1', [list])]) {
      errors.push(await write().then(() => null, (e) => e.message));
    }
    assert.equal(errors[0], errors[1]);
    assert.deepEqual(built.snapshot(), param.snapshot());
    assert.deepEqual(built.rows('get t'), param.rows('get t'));
    return errors[0];
  };
  const seed = rows(`[
    {"id": 1, "title": "one", "n": 1152921504606846977, "f": 19.99, "ok": true,
     "at": "2026-01-02T03:04:05.678Z", "loc": [29.012345678912345, 41.09876543210987],
     "meta": {"price": [19.99, 1, 16777217], "big": -1152921504606846977, "deep": {"x": null, "s": "t"}},
     "xs": [1, 2, 16777217, 9007199254740993], "fs": [0.1, 0.5, 1e300], "tags": ["x", "y"],
     "sp": "{1:0.1,3:-2.5}/8", "b": [0, 255, 7], "e": [0.1, -0, 1e-40], "u": "k1", "k": "a"},
    {"id": 2, "title": null, "n": 1152921504606847489, "f": -0.0, "ok": null, "at": null,
     "loc": null, "meta": [1, 2.5, -0], "xs": [], "fs": null, "tags": [], "sp": null,
     "b": [], "e": [3.4028234663852886e38, -1, 0.3333333333333333], "u": "k2", "k": null},
    {"id": 7, "meta": "text", "n": -9223372036854774784, "e": null, "u": null},
    {"id": 9, "meta": {"a": {"b": {"c": [[1, 2], {"d": 1e-7}]}}}, "at": 1767323045678}
  ]`);
  assert.equal(await both(seed), null);
  // The doubles JSON.parse read, every digit of their ints: neither the
  // shortest digits written nor the int the server sent.
  for (const db of [built, param]) {
    assert.equal(db.rows('get t where n = 1152921504606846976 select id')[0]?.id, 1);
    assert.equal(db.rows('get t where n = 1152921504606847000').length, 0);
    assert.equal(db.rows('get t where n = 1152921504606847488 select id')[0]?.id, 2);
    assert.equal(db.rows('get t where n = -9223372036854774784 select id')[0]?.id, 7);
    assert.deepEqual(db.rows('get t where id = 1 select xs')[0].xs, [1, 2, 16777217, 2 ** 53]);
    assert.equal(db.rows('get t where meta.big = -1152921504606846976 select id')[0]?.id, 1);
    assert.equal(db.rows('get t where u = "k2" select id')[0]?.id, 2);
  }
  // A change: held ids written over, a field left out made null, a new row.
  assert.equal(
    await both(rows(`[
      {"id": 2, "title": "two", "u": "k3", "e": [0, 0, 1], "loc": [-180, -85.05112878]},
      {"id": 1, "title": "one again", "n": 2, "u": "k1", "meta": {"price": [1.5]}},
      {"id": 12, "title": "new", "u": "k2", "sp": "{8:1}/8", "xs": [-16777216]}
    ]`)),
    null,
  );
  assert.equal(built.rows('get t where id = 2')[0].n, null);
  // Refused alike, nothing of the chunk landing: a held unique value, a
  // vector of another dimension, a number past an int, a field not there.
  for (const bad of [
    '[{"id": 20, "u": "k1"}]',
    '[{"id": 21, "title": "ok"}, {"id": 22, "e": [1, 2]}]',
    '[{"id": 23, "n": 9223372036854775807}]',
    '[{"id": 24, "nope": 1}]',
    '[{"id": 25, "b": [256]}]',
  ]) {
    assert.ok(await both(rows(bad)), bad);
  }
  assert.equal(built.rows('get t where id >= 20').length, 0);
});

// The distance kernels sum in one fixed order -- eight running sums, reduced
// pairwise -- and the SIMD build must keep it: a graph built in the browser
// is then the graph built natively. This is that order written out with
// `Math.fround`, so a kernel that drifts from it fails here, SIMD or not.
function sum8(a, b, step) {
  const acc = new Float32Array(8);
  const whole = a.length - (a.length % 8);
  for (let i = 0; i < whole; i += 8) {
    for (let k = 0; k < 8; k++) acc[k] = Math.fround(acc[k] + step(a[i + k], b[i + k]));
  }
  const f = Math.fround;
  let s = f(f(f(acc[0] + acc[1]) + f(acc[2] + acc[3])) + f(f(acc[4] + acc[5]) + f(acc[6] + acc[7])));
  for (let i = whole; i < a.length; i++) s = f(s + step(a[i], b[i]));
  return s;
}

test('distance kernels keep their summation order', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  let x = 0x2545f491;
  const r = () => {
    x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0;
    return Math.fround((x / 2 ** 32) * 2 - 1);
  };
  const mul = (p, q) => Math.fround(p * q);
  const diffSq = (p, q) => { const d = Math.fround(p - q); return Math.fround(d * d); };
  // 37 dimensions: four full strips and a tail, so both paths are covered.
  for (const [metric, score] of [
    ['dot', (v, q) => sum8(v, q, mul)],
    ['l2', (v, q) => Math.fround(Math.sqrt(sum8(v, q, diffSq)))],
  ]) {
    db.run(`create collection k_${metric} (e vector<37> @hnsw(${metric}))`);
    const docs = Array.from({ length: 64 }, () => ({ e: Array.from({ length: 37 }, r) }));
    await db.from(`k_${metric}`).insert(docs);
    for (let t = 0; t < 8; t++) {
      const query = Array.from({ length: 37 }, r);
      const rows = db.rows(`get k_${metric} near e $1 exact limit 64`, [query]);
      assert.equal(rows.length, 64);
      for (const row of rows) {
        assert.equal(Math.fround(row._score), score(row.e.map(Math.fround), query), metric);
      }
    }
  }
});

// A graph record ends with each node's hash half, from which the first put
// after a load makes the table that finds a vector written again rather
// than hash every vector (`HALVES` in vector.rs). The module hashes as a
// native build does, so a page takes a server's halves and a server a
// page's: these are the bytes `the_halves_a_record_carries_are_the_browsers`
// holds a native record of the same vectors to -- the fourth the first's
// again, as cosine stores it, so five nodes. An image loaded and written
// again carries them as they were.
test('a graph record carries the halves a native build writes', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection h (n int, e vector<4> @hnsw(cosine))');
  const vectors = [[1, 0, 0, 0], [0, 1, 0, 0], [0.5, 0.5, 0, 0], [2, 0, 0, 0], [1, 2, 3, 4], [-0.25, 0, 0.125, 8]];
  for (const [n, e] of vectors.entries()) db.run('put h {n: $1, e: $2}', [n, e]);
  const halves = Buffer.from('013303c48fca17dcd03246a72eb01a282f82d564cf', 'hex');
  const image = db.snapshot();
  assert.ok(Buffer.from(image).includes(halves), 'the native halves in the image');
  const again = await Fennec.open(wasm);
  again.load(image);
  assert.deepEqual(again.snapshot(), image);
  // A copy written after the load joins its node, found through them.
  again.run('put h {n: 9, e: [3, 0, 0, 0]}');
  const near = again.rows('get h select n near e $1 limit 3', [[1, 0, 0, 0]]);
  assert.deepEqual(near.map((r) => r.n).sort(), [0, 3, 9]);
});

// The module keeps an index's vectors in chunks of about a mebibyte, a
// whole number of rows each, rather than one array doubled as it grows
// (`Rows` in vector.rs). 150 vectors fill three chunks of 64 rows each,
// rows of 4 096 f32s, 8 192 halves or 16 384 int8 codes: every vector is
// found by itself, the scores are the exact search's, and an
// image written from the chunks reads back into them the same.
test('an index held in chunks answers as one array did', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  let x = 0x9e3779b9;
  const r = () => {
    x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0;
    return (x / 2 ** 32) * 2 - 1;
  };
  for (const [type, dim, quant] of [['vector<4096>', 4096, ''], ['vector<8192, f16>', 8192, ''], ['vector<16384>', 16384, ', quant=int8']]) {
    const n = 150;
    const db = await Fennec.open(wasm);
    db.run(`create collection c (n int, e ${type} @hnsw(l2${quant}))`);
    const vs = Array.from({ length: n }, () => Float32Array.from({ length: dim }, r));
    for (let i = 0; i < n; i += 50) {
      await db.from('c').insert(vs.slice(i, i + 50).map((e, j) => ({ n: i + j, e })));
    }
    const again = await Fennec.open(wasm);
    again.load(db.snapshot());
    for (const d of [db, again]) {
      for (let i = 0; i < n; i += 7) {
        const [hit] = d.rows('get c select n near e $1 ef 64 limit 1', [vs[i]]);
        assert.equal(hit.n, i, `${type}${quant}: row ${i}`);
      }
      const q = Float32Array.from({ length: dim }, r);
      const scores = (sql) => d.rows(sql, [q]).map((row) => [row.n, row._score]);
      assert.deepEqual(scores('get c select n near e $1 ef 150 limit 5'), scores('get c select n near e $1 exact limit 5'), type);
    }
  }
});

// A load keeps the image it is handed and reads the documents out of it
// (`fennec_load_owned`), as a server reads a mapped file: what is written
// over, deleted, compacted and written again after it answers as the same
// rows written one by one do, and so does its image.
test('a loaded image is read in place, and written over as a copy would be', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const src = await Fennec.open(wasm);
  src.run('create collection c (n int @hash, t text @text, e vector<8> @hnsw(l2))');
  const rows = Array.from({ length: 300 }, (_, n) => ({ n, t: `word${n % 7} row ${n}`, e: Array.from({ length: 8 }, (_, k) => Math.sin(n + k)) }));
  await src.from('c').insert(rows);
  const image = src.snapshot();
  const steps = [
    'set c {t: "changed"} where n < 20',
    'del c where n >= 280',
    'put c {n: 1000, t: "word3 new", e: [1, 2, 3, 4, 5, 6, 7, 8]}',
  ];
  // The same rows written rather than loaded: every document its own.
  const [copy, kept] = [await Fennec.open(wasm), await Fennec.open(wasm)];
  copy.run('create collection c (n int @hash, t text @text, e vector<8> @hnsw(l2))');
  await copy.from('c').insert(rows);
  kept.load(image);
  const q = [0.5, 0.1, -0.2, 0.3, 0.9, -0.4, 0.2, 0.0];
  const answers = (d) => [
    d.rows('get c where n in [3, 25, 290, 1000] order n'),
    d.rows('get c select n near e $1 limit 7', [q]),
    d.rows('get c select n match t "word3" limit 5'),
    d.rows('get c count'),
  ];
  for (const sql of steps) {
    copy.run(sql);
    kept.run(sql);
    assert.deepEqual(answers(kept), answers(copy), sql);
  }
  kept.run('compact');
  assert.deepEqual(answers(kept), answers(copy), 'compact');
  const again = await Fennec.open(wasm);
  again.load(kept.snapshot());
  assert.deepEqual(answers(again), answers(copy), 'its image');
});

// An image is made a chunk at a time as the page takes each, holding the
// stores' own bytes rather than a copy of them: what is written between two
// chunks -- to a loaded image's documents or to a segment -- is not in it,
// and it is the image `snapshot` made before, byte for byte.
test('an image taken a chunk at a time is the database as it stood when begun', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const rows = (from, n) => Array.from({ length: n }, (_, i) => ({ n: from + i, t: `row ${from + i}`, e: Array.from({ length: 256 }, (_, k) => Math.cos(from + i + k)) }));
  const first = await Fennec.open(wasm);
  first.run('create collection c (n int @hash, t text, e vector<256> @hnsw(l2))');
  await first.from('c').insert(rows(0, 1500));
  // Loaded, so some documents are read out of the image it kept, and the
  // rest written after it into segments: 3 MB, three chunks and more.
  const db = await Fennec.open(wasm);
  db.load(first.snapshot());
  await db.from('c').insert(rows(1500, 1500));
  const before = db.snapshot();
  const taken = [];
  let k = 0;
  for (const chunk of db.snapshotChunks()) {
    taken.push(chunk);
    if (k++ === 0) {
      db.run('set c {t: "changed"} where n < 10 or n > 2990');
      db.run('del c where n >= 1490 and n < 1510');
      await db.from('c').insert(rows(3000, 200));
    }
  }
  assert.ok(taken.length >= 3, `${taken.length} chunks`);
  const joined = new Uint8Array(taken.reduce((n, c) => n + c.length, 0));
  taken.reduce((at, c) => (joined.set(c, at), at + c.length), 0);
  assert.deepEqual(joined, before);
  const again = await Fennec.open(wasm);
  again.load(joined);
  assert.equal(again.rows('get c count')[0].count, 3000);
  assert.equal(again.rows('get c where n = 5')[0].t, 'row 5');
  assert.equal(db.rows('get c where n = 5')[0].t, 'changed');
});

// An image kept in parts -- a Durable Object's rows -- goes into the module a
// part at a time, each where it belongs in the allocation the module keeps:
// plain and async iterables, `Uint8Array`s and `ArrayBuffer`s, the memory
// grown between two parts by another database's writes, and a length the
// parts do not hold refused before anything is loaded.
test('an image loaded in parts is the image loaded whole', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection c (n int, t text, e vector<8> @hnsw(cosine))');
  db.run('put c $1', [Array.from({ length: 3000 }, (_, n) => ({ n, t: `row ${n} ${'x'.repeat(50)}`, e: [n, 1, 2, 3, 4, 5, 6, 7] }))]);
  const image = db.snapshot();
  const cut = (size) => Array.from({ length: Math.ceil(image.length / size) }, (_, i) => image.slice(i * size, (i + 1) * size));
  const answers = (d) => d.rows('get c select n, t near e [9, 1, 2, 3, 4, 5, 6, 7] limit 5');
  const into = await Fennec.open(wasm);
  const grow = async function* () {
    for (const [i, p] of cut(65536).entries()) {
      // The module's memory grown under the allocation the parts go into:
      // a view of it made before reads nothing now.
      if (i === 1) into.run('create collection big (s text)');
      if (i === 1) into.run('put big $1', [Array.from({ length: 2000 }, () => ({ s: 'y'.repeat(2000) }))]);
      await null;
      yield p;
    }
  };
  for (const [what, parts] of [['plain', () => cut(1000)], ['buffers', () => cut(7777).map((p) => p.buffer)], ['grown', grow]]) {
    const d = what === 'grown' ? into : await Fennec.open(wasm);
    assert.equal(await d.loadParts(image.length, parts), image.length, what);
    assert.deepEqual(answers(d), answers(db), what);
  }
  const short = await Fennec.open(wasm);
  await assert.rejects(short.loadParts(image.length + 1, () => cut(4096)), /hold \d+ bytes, not the/);
  await assert.rejects(short.loadParts(image.length - 1, () => cut(4096)), /more than the/);
  assert.equal(short.schemas().length, 0, 'nothing loaded');
  assert.equal(await short.loadParts(image.length, () => cut(4096)), image.length);
  assert.deepEqual(answers(short), answers(db));
});

/**
 * `Fennec.open` over the module's exports as `wrap` makes them: what the
 * glue hands the module, and what it does when the module traps, seen from
 * outside it.
 */
async function openWrapped(Fennec, wrap) {
  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...args) => {
    const { module, instance } = await instantiate(...args);
    return { module, instance: { exports: wrap(instance.exports) } };
  };
  try {
    return await Fennec.open(wasm);
  } finally {
    WebAssembly.instantiate = instantiate;
  }
}

/** `f`, with the arity `like` has: `run` reads a module's age by it. */
const arity = (f, like) => Object.defineProperty(f, 'length', { value: like.length });

// The module reads a length as an `i32`, which JavaScript makes of any
// number by ToInt32: 2^32 + 8 went over as 8 and NaN as 0, the dangling
// address 1, and each part was then written through a view bounded only
// by the module's memory -- over its heap, the next query trapping with
// "memory access out of bounds". Each is refused by name before anything
// is allocated, and every part is written through a view of the allocation
// alone, so the module answers on.
test('a length that is no length is refused before the module is handed it', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec, FennecError } = await import('./fennec.js');
  const db = await Fennec.open(wasm);
  db.run('create collection c (n int)');
  db.run('put c {n: 1}');
  const named = (what) => (e) => e instanceof FennecError && e.message === `an image's length must be a whole number of bytes from 0 to 2147483647, not ${what}`;
  for (const [length, size] of [[2 ** 32 + 8, 64 << 10], [NaN, 1 << 20], [undefined, 16], [-1, 16], [1.5, 16], [2 ** 31, 16], ['8', 8], [8n, 8]]) {
    await assert.rejects(db.loadParts(length, () => [new Uint8Array(size).fill(0xab)]), named(String(length)), String(length));
    assert.deepEqual(db.rows('get c select n'), [{ n: 1 }], String(length));
  }
  // A part past the room it was promised, and parts whose `length` is not
  // their bytes': a `DataView` has none, and the part after it went at
  // `ptr + NaN`, the module's address 0.
  await assert.rejects(db.loadParts(8, () => [new Uint8Array(9)]), /the parts hold more than the 8 bytes said$/);
  await assert.rejects(db.loadParts(8, () => [new Uint8Array(4), new Uint8Array(5)]), /the parts hold more than the 8 bytes said/);
  await assert.rejects(db.loadParts(8, () => [new DataView(new ArrayBuffer(4)), new Uint8Array(4)]), /each part is a Uint8Array or an ArrayBuffer/);
  await assert.rejects(db.loadParts(3, () => [new Uint16Array(3)]), /each part is a Uint8Array or an ArrayBuffer/);
  assert.throws(() => db.load(new ArrayBuffer(8)), /load takes the image as a Uint8Array/);
  assert.throws(() => db.load([1, 2, 3]), /load takes the image as a Uint8Array/);
  assert.throws(() => db.setChangeCapacity(2 ** 32), /capacity must be at most 4294967295/);
  db.run('put c {n: 2}');
  assert.deepEqual(db.rows('get c select n order n'), [{ n: 1 }, { n: 2 }]);
});

// A `run` whose parameters cannot be handed over -- one `JSON.stringify`
// refuses -- had written its text already, and left it allocated.
test('a run that cannot hand over its parameters frees the text it wrote', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const live = new Map();
  const db = await openWrapped(Fennec, (x) => ({
    ...x,
    fennec_alloc: (len) => {
      const p = x.fennec_alloc(len);
      live.set(p, len);
      return p;
    },
    fennec_free: (p, len) => {
      live.delete(p);
      return x.fennec_free(p, len);
    },
  }));
  db.run('create collection c (n int)');
  assert.equal(live.size, 0);
  const loop = [];
  loop.push(loop);
  assert.throws(() => db.run('get c where n = $1', [loop]), TypeError);
  assert.deepEqual([...live], [], 'nothing left allocated');
  assert.deepEqual(db.rows('get c where n = $1', [1n]), []);
  assert.deepEqual(db.rows('get c where n = $1', [1]), []);
  assert.equal(live.size, 0);
});

// A trap -- `boxed`'s abort when the module has no memory to answer in --
// leaves the instance as it stopped, the statement landed and neither
// answered nor flushed. Every later call, on every database of the module,
// throws one error saying to open the database again, rather than answer
// from that state or trap again with "unreachable" -- but `close`, which
// enters it no more and throws nothing (web/fennec.file.test.js).
test('after the module traps every call says to open the database again', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec, FennecError } = await import('./fennec.js');
  let trap = false;
  const db = await openWrapped(Fennec, (x) => ({
    ...x,
    fennec_query: arity((...a) => {
      const out = x.fennec_query(...a);
      if (trap) throw new WebAssembly.RuntimeError('unreachable');
      return out;
    }, x.fennec_query),
  }));
  db.run('create collection c (n int)');
  trap = true;
  const stopped = (e) => e instanceof FennecError && e.message === 'the module stopped (unreachable): nothing more runs on its databases; open the database again';
  assert.throws(() => db.run('put c {n: 1}'), (e) => stopped(e) && e.cause instanceof WebAssembly.RuntimeError);
  trap = false;
  const calls = [() => db.run('get c'), () => db.changeSeq, () => db.snapshot(), () => db.load(new Uint8Array(8)), () => db.stats()];
  for (const call of calls) assert.throws(call, stopped, String(call));
  await assert.rejects(db.batch(['get c']), stopped);
  db.close();
  assert.throws(() => db.run('get c'), stopped);
});

// Each export's guard takes its arguments by name, as many as the export
// does -- a guard of `(...args)` made an array on every call -- so an
// export taking more than the guards pass on would be handed part of what
// it was given: the module's are held to them here, and one past them is
// refused at the open, by name.
test("every export takes no more arguments than its guard passes on, each of them passed", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec, FennecError } = await import('./fennec.js');
  const { instance } = await WebAssembly.instantiate(wasm, {});
  const exports = Object.entries(instance.exports).filter(([, f]) => typeof f === 'function');
  assert.ok(exports.length >= 20, `${exports.length} exports`);
  for (const [name, f] of exports) assert.ok(f.length <= 8, `${name} takes ${f.length} arguments`);
  let got = null;
  const db = await openWrapped(Fennec, (x) => ({
    ...x,
    fennec_query: arity((...a) => {
      got = a;
      return x.fennec_query(...a);
    }, x.fennec_query),
  }));
  db.now = () => 1234;
  db.run('create collection c (e vector<2>)');
  db.run('put c {e: $1}', [[1, 2]]);
  assert.equal(got.length, 8);
  assert.equal(got[7], 1234, 'the eighth, the time, passed on');
  assert.ok(got[5] > 0 && got[6] === 16, 'the vector went over apart: the guard has the export\'s length');
  assert.deepEqual(db.rows('get c select e'), [{ e: [1, 2] }]);
  await assert.rejects(
    openWrapped(Fennec, (x) => ({ ...x, fennec_more: (a, b, c, d, e, f, g, h, i) => 0 })),
    (e) => e instanceof FennecError && e.message === 'fennec_more takes 9 arguments, past the 8 its guard passes on',
  );
});

// The module's memory has no maximum, and an address an export answers
// comes back as the `i32` its bits make: negative from 2 GiB on, where the
// glue read it as the bytes before 0, a `RangeError`. Read as the unsigned
// address it is: an answer, the image's bytes drained, and room allocated
// for a load, each past 2^31 in a stand-in for the module's memory.
test('an address past 2 GiB is read as the unsigned one it is', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const high = 2 ** 31 + 4096;
  const memory = { buffer: new ArrayBuffer(high + 4096) };
  const put = (at, bytes) => {
    new DataView(memory.buffer).setUint32(at, bytes.length, true);
    new Uint8Array(memory.buffer).set(bytes, at + 4);
  };
  const freed = [];
  let loaded = null;
  const db = await openWrapped(Fennec, (x) => ({
    ...x,
    memory,
    fennec_version: () => {
      put(high, new TextEncoder().encode('9.9.9'));
      return high | 0;
    },
    fennec_drain: (h) => {
      put(high + 64, new Uint8Array([0, 7, 8, 9]));
      return (high + 64) | 0;
    },
    fennec_alloc: (len) => (high + 128) | 0,
    fennec_free: (p, len) => {
      freed.push([p, len]);
    },
    fennec_load_owned: (h, p, len) => {
      loaded = new Uint8Array(memory.buffer, p >>> 0, len).slice();
      return 0;
    },
    fennec_loaded: (h) => loaded.length,
  }));
  assert.ok(((high + 64) | 0) < 0, 'the address as the module answers it');
  assert.equal(db.version, '9.9.9');
  assert.deepEqual(db.drain(), { replace: false, bytes: new Uint8Array([7, 8, 9]) });
  assert.deepEqual(freed, [[high, 9], [high + 64, 8]]);
  assert.equal(db.load(new Uint8Array([1, 2, 3])), 3);
  assert.deepEqual(loaded, new Uint8Array([1, 2, 3]));
});

// The brief at /llms.txt is what a coding agent copies from, so every example
// in it has to run as written. They live in site/build.py, which renders it.
test('every example in the llms brief runs', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { Fennec } = await import('./fennec.js');
  const src = await readFile(new URL('../site/build.py', import.meta.url), 'utf8');
  const brief = src.slice(src.indexOf('LLMS_BRIEF = """'));
  const block = brief.match(/```fennecql\n([\s\S]*?)```/)[1];
  const db = await Fennec.open(wasm);
  db.run('create collection comments (article_id int @hash, score int, published timestamp)');
  const examples = block.split('\n').filter(Boolean);
  assert.ok(examples.length >= 10, `only ${examples.length} examples found`);
  for (const sql of examples) {
    assert.doesNotThrow(() => db.run(sql, sql.includes('$1') ? [[0.1, 0.2, 0.3, 0.4]] : []), sql);
  }
});

// ------------------------------------------------------------ live queries

test('a query names the collections it reads, or null when a raw one may read more', () => {
  assert.deepEqual(from('a').where('x', 1).reads, ['a']);
  assert.deepEqual(
    from('a')
      .where('x', 'in', from('b').select('id').where('y', 'in', from('c').select('id')))
      .lookup('d', { on: 'a_id', where: { z: { in: from('e').select('id') } } })
      .lookup('f', { on: 'd_id' })
      .reads,
    ['a', 'b', 'c', 'd', 'e', 'f'],
  );
  assert.deepEqual(from('a').where(raw('cosine(v, ?) > ?', [1, 0], 0.5)).reads, ['a']);
  assert.equal(from('a').where(raw('x in (get b select id)')).reads, null);
  assert.equal(from('a').lookup('d', { on: 'a_id', where: raw('y in (get b select id)') }).reads, null);
});

const settle = () => new Promise((r) => setTimeout(r, 0));

async function liveDb() {
  const { Fennec } = await import('./fennec.js');
  return Fennec.open(wasm);
}

/** What a live query was handed, in turn: its titles, or the error's message. */
function watch(db, query, opts = {}) {
  const seen = [];
  const stop = db.live(query, (rows) => seen.push(rows.map((r) => r.title ?? r.n)), {
    ...opts,
    onError: (e) => seen.push(`error: ${e.message}`),
  });
  return { seen, stop };
}

test('live runs again on a create, a put, an update, a delete and a drop', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  // Asked before the collection is there: told so, then its rows once it is.
  const { seen } = watch(db, 'get todos order title', { collections: ['todos'] });
  await settle();
  assert.equal(seen.length, 1);
  assert.match(seen[0], /^error: .*todos/);
  db.run('create collection todos (title text, done bool)');
  await settle();
  assert.deepEqual(seen.slice(1), [[]]);
  db.run('put todos [{title: "a", done: false}, {title: "b", done: false}]');
  await settle();
  await db.from('todos').where('title', 'a').update({ done: true, title: 'a!' });
  await settle();
  await db.from('todos').where('title', 'b').delete();
  await settle();
  db.run('alter collection todos add field at int');
  await settle();
  assert.deepEqual(seen.slice(1), [[], ['a', 'b'], ['a!', 'b'], ['a!'], ['a!']]);
  db.run('drop collection todos');
  await settle();
  assert.equal(seen.length, 7);
  assert.match(seen[6], /^error: .*todos/);
});

test('live runs only for the collections its query reads', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  db.run('create collection todos (title text, list int @hash)');
  db.run('create collection lists (title text)');
  db.run('create collection other (n int)');
  const todos = watch(db, db.from('todos').order('title'));
  const lists = watch(db, db.from('lists').lookup('todos', { on: 'list' }));
  const text = watch(db, 'get todos');
  const named = watch(db, ['get other where n > $1', [0]], { collections: ['other'] });
  await settle();
  const counts = () => [todos, lists, text, named].map((w) => w.seen.length);
  assert.deepEqual(counts(), [1, 1, 1, 1]);
  db.run('put other {n: 1}');
  await settle();
  // A text with no collections named runs again after any write.
  assert.deepEqual(counts(), [1, 1, 2, 2]);
  db.run('put lists {title: "home"}');
  await settle();
  assert.deepEqual(counts(), [1, 2, 3, 2]);
  // A lookup reads its child collection too.
  db.run('put todos {title: "x", list: 1}');
  await settle();
  assert.deepEqual(counts(), [2, 3, 4, 2]);
  // A read is no write.
  db.rows('get todos');
  await settle();
  assert.deepEqual(counts(), [2, 3, 4, 2]);
  assert.deepEqual(named.seen.at(-1), [1]);
});

test("live runs once for a task's writes, and not for a text put back", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  db.run('create collection todos (title text)');
  const { seen } = watch(db, db.from('todos').order('title'));
  await settle();
  db.run('put todos {title: "a"}; put todos {title: "b"}; set todos {title: "c"} where title = "b"');
  for (let i = 0; i < 10; i++) db.run('put todos {title: $1}', [`n${i}`]);
  await db.from('todos').insert({ title: 'z' });
  await settle();
  assert.equal(seen.length, 2, 'one run for every write of the task');
  assert.equal(seen[1].length, 13);
  // A text whose last statement fails lands none of it: nothing to run for.
  assert.throws(() => db.run('put todos {title: "y"}; put todos {title: 1}'));
  await settle();
  assert.equal(seen.length, 2);
  assert.equal(db.rows('get todos count')[0].count, 13);
});

test('a stopped live query is handed nothing more, even a run already under way', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  db.run('create collection todos (title text)');
  const a = watch(db, db.from('todos'));
  const b = watch(db, db.from('todos'));
  await settle();
  db.run('put todos {title: "a"}');
  // Stopped in the task that wrote: the tick it scheduled hands it nothing.
  a.stop();
  await settle();
  assert.equal(a.seen.length, 1);
  assert.equal(b.seen.length, 2);
  // Stopped before its first rows came.
  const c = watch(db, db.from('todos'));
  c.stop();
  await settle();
  assert.deepEqual(c.seen, []);
  b.stop();
  db.run('put todos {title: "b"}');
  await settle();
  assert.equal(b.seen.length, 2);
});

test('a load runs every live query, the counter where it was or not', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  db.run('create collection todos (title text)');
  db.run('put todos {title: "mine"}');
  const other = await liveDb();
  other.run('create collection todos (title text)');
  other.run('put todos {title: "theirs"}');
  // The same counter, other rows: the ring cannot tell, the load does.
  assert.equal(other.changeSeq, db.changeSeq);
  const image = other.snapshot();
  const fresh = await liveDb();
  const { seen } = watch(fresh, fresh.from('todos'), { collections: ['todos'] });
  const unrelated = watch(fresh, 'get elsewhere', { collections: ['elsewhere'] });
  await settle();
  fresh.load(image);
  await settle();
  assert.deepEqual(seen.at(-1), ['theirs']);
  assert.equal(unrelated.seen.length, 2, 'every live query, read or not');
  const live = watch(db, db.from('todos'));
  await settle();
  db.load(image);
  await settle();
  assert.deepEqual(live.seen, [['mine'], ['theirs']]);
});

// A load applies each record as it reads it and builds the indexes after.
// Refused part way -- a frame that does not read (the walk), a vector no
// graph can be built of (the index build after it) -- it left part of the
// image beside what the database held, the later collections' indexes
// built empty and the change ring reset, and the page threw before any
// live query ran again: they showed rows no longer there. Refused, the
// database is left empty, and every live query runs again before the
// refusal is thrown.
test('a load refused part way leaves the database empty, and every live query runs again', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const past = [0x80, 0x80, 0x80, 0x10];
  const text = [4, 7, ...Buffer.from('zqzqabc')];
  for (const [decl, frame] of [
    // A frame claiming 2^32 + 9 bytes, read as the walk reaches it.
    ['c (t text)', [1, 1, 0x89, ...past, ...text]],
    // A vector field's text claiming 2^32 + 3 bytes, read as its graph is built.
    ['c (e vector<2> @hnsw(cosine))', [1, 1, 9, 4, 0x83, ...past, ...Buffer.from('abc')]],
  ]) {
    const other = await liveDb();
    other.run(`create collection ${decl}`);
    const image = new Uint8Array(Buffer.concat([Buffer.from(other.snapshot()), checkedRecord(3, 1, frame)]));
    const db = await liveDb();
    db.run('create collection todos (title text)');
    db.run('put todos {title: "mine"}');
    const live = watch(db, db.from('todos'));
    await settle();
    assert.throws(() => db.load(image), /could not load image/, decl);
    // Before anything else is asked of the database: a statement after
    // runs them too.
    await settle();
    assert.equal(live.seen.length, 2, `ran again: ${JSON.stringify(live.seen)}`);
    assert.match(String(live.seen[1]), /^error: .*todos/, decl);
    assert.deepEqual(db.schemas(), [], `nothing of either database is left: ${decl}`);
    db.run('create collection after (n int)');
    assert.deepEqual(db.schemas().map((s) => s.name), ['after'], 'written to after');
  }
});

// A load refused for collation data the module has not got empties the
// database too, and `loadAsync` and `loadParts` fetch the data and load
// again. Run at the refusal, the live queries read the database emptied
// while the data was fetched: told their collection was not there --
// with no `onError` a rejection nothing waits for, in React the error
// boundary's -- before the rows came. They run once the load lands, or
// where the fetch gives up.
test('a load refused for collation data it fetches runs the live queries once it lands', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const { readFile } = await import('node:fs/promises');
  const { Fennec } = await import('./fennec.js');
  const collation = async (name) => {
    await settle();
    return readFile(new URL(`./collate/${name}.bin`, import.meta.url));
  };
  const src = await Fennec.open(wasm, { collation });
  src.run('create collection todos (title text collate und @sorted)');
  await src.from('todos').insert([{ title: 'Ελλάδα' }, { title: 'abc' }]);
  const image = src.snapshot();
  for (const how of ['loadAsync', 'loadParts']) {
    const db = await Fennec.open(wasm, { collation });
    db.run('create collection todos (title text)');
    db.run('put todos {title: "mine"}');
    const live = watch(db, 'get todos order title');
    await settle();
    await (how === 'loadAsync' ? db.loadAsync(image) : db.loadParts(image.length, () => [image]));
    await settle();
    assert.deepEqual(live.seen, [['mine'], ['abc', 'Ελλάδα']], how);
  }
  const offline = await Fennec.open(wasm, {
    collation: async () => {
      throw new Error('offline');
    },
  });
  offline.run('create collection todos (title text)');
  offline.run('put todos {title: "mine"}');
  const live = watch(offline, 'get todos order title');
  await settle();
  await assert.rejects(offline.loadAsync(image), /offline/);
  await settle();
  assert.equal(live.seen.length, 2, `ran where the fetch gave up: ${JSON.stringify(live.seen)}`);
  assert.match(String(live.seen[1]), /^error: .*todos/);
});

// A load replaced only the collections the image named, the rest kept
// beside them under the ids each database gave its own: two databases that
// each made one collection both call it 1, and the journal's frames name a
// collection by its id -- persisted, a restore replayed one's writes into
// the other. A load replaces the database whole, what it held let go of
// first, so it never stands beside the image in memory either.
test('a load replaces the database whole, a collection the image does not name with it', { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  db.run('create collection mine (n int)');
  db.run('put mine {n: 1}');
  const other = await liveDb();
  other.run('create collection theirs (n int)');
  other.run('put theirs {n: 2}');
  db.load(other.snapshot());
  assert.deepEqual(db.schemas().map((s) => s.name), ['theirs']);
  assert.deepEqual(db.rows('get theirs select n'), [{ n: 2 }]);
  // Its writes after, as a page's journal keeps them, land in the image's
  // collection under its id.
  const image = db.snapshot();
  db.journal();
  db.run('put theirs {n: 3}');
  const back = await liveDb();
  back.load(new Uint8Array(Buffer.concat([Buffer.from(image), Buffer.from(db.drain().bytes)])));
  assert.deepEqual(back.schemas().map((s) => s.name), ['theirs']);
  assert.deepEqual(back.rows('get theirs select n order n'), [{ n: 2 }, { n: 3 }]);
});

test("a live query's error goes to its onError, else the database's", { skip: wasm ? false : 'no web/fennec.wasm (make wasm)' }, async () => {
  const db = await liveDb();
  const errors = [];
  db.onError = (e) => errors.push(`db: ${e.message}`);
  db.live('get nowhere', () => assert.fail('no rows'));
  db.live('get nowhere', () => assert.fail('no rows'), { onError: (e) => errors.push(`own: ${e.message}`) });
  await settle();
  assert.equal(errors.length, 2);
  assert.ok(errors.some((e) => e.startsWith('db: ')) && errors.some((e) => e.startsWith('own: ')));
  assert.throws(() => db.live(db.from('x'), null), /cb must be a function/);
  assert.throws(() => db.live(42, () => {}), /a Query, a FennecQL text/);
});
