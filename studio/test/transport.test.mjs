// The studio's two ways to a database answer alike: a fennec-server over
// HTTP, and the browser module in the page (engine.js, which the
// playground's worker runs). The same statements go to both, from the same
// empty database, and every answer -- status, body and the change a write
// left the database at -- is held equal, so no view of the studio has to
// ask which it has. A shape's subscription too: its seed and each change.
//
//   node --test studio/test/transport.test.mjs       (make test-js)
//
// Needs web/fennec.wasm (`make wasm`) and the debug fennec-server (`cargo
// build -p fennec-server`); skipped without them, and under CI a failure.

import test from 'node:test';
import assert from 'node:assert/strict';
import { existsSync, readFileSync } from 'node:fs';
import { join, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const ROOT = join(dirname(fileURLToPath(import.meta.url)), '..', '..');
const WASM = join(ROOT, 'web', 'fennec.wasm');
const SERVER = process.env.FENNEC_SERVER ?? join(ROOT, 'target', 'debug', 'fennec-server');
const missing = !existsSync(WASM) ? 'web/fennec.wasm: make wasm' : !existsSync(SERVER) ? 'the debug fennec-server: cargo build -p fennec-server' : null;
if (missing && process.env.CI) throw new Error(`the transport test needs ${missing}`);

const { Engine } = await import('../engine.js');
const { Fennec, connect } = await import('../../web/fennec.js');

let server;
let engine;
let token;

test.before(async () => {
  if (missing) return;
  const harness = await import('./harness.mjs');
  token = harness.TOKEN;
  server = await harness.startServer({ studio: false });
  engine = new Engine(await Fennec.open(readFileSync(WASM)));
});

test.after(() => server?.stop());

/** `{status, json, seq}` from the server. */
async function remote(method, path, body = null, type = 'application/json') {
  const headers = { authorization: `Bearer ${token}` };
  if (body !== null) headers['content-type'] = type;
  const res = await fetch(`${server.url}${path}`, { method, headers, body });
  const text = await res.text();
  const seq = res.headers.get('fennec-seq');
  return { status: res.status, json: text ? JSON.parse(text) : null, seq: seq === null ? null : Number(seq) };
}

/** `{status, json, seq}` from the module. */
async function local(method, path, body = null) {
  const { status, json, seq } = await engine.request(method, path, body);
  return { status, json, seq };
}

/** The same request to both, held equal, and the answer. */
async function same(method, path, body = null, type) {
  const [a, b] = [await remote(method, path, body, type), await local(method, path, body)];
  assert.deepEqual(b, a, `${method} ${path} ${body ?? ''}`);
  return a;
}

const q = (text, params = []) => same('POST', '/query', JSON.stringify({ query: text, params }));
const batch = (...items) => same('POST', '/batch', items.map(([query, params = []]) => JSON.stringify({ query, params })).join('\n'), 'application/x-ndjson');

const skip = missing ? `needs ${missing}` : false;

test('statements: the same rows, counts, messages and refusals', { skip }, async () => {
  // A schema of every kind of field, index and option the views read.
  await q('create collection docs (title text required @text, lang text @hash, code text @unique, n int @sorted, at timestamp @ttl(30d), tags [text], meta json, name text collate tr, emb vector<4> @hnsw(cosine, quant=int8), email text nocase @unique @text)');
  await q('create index on docs (meta.src) @hash');
  await q('create collection notes (doc int @hash, body text)');
  const rows = Array.from({ length: 30 }, (_, i) => ({
    title: `document ${i} about ${['deserts', 'foxes', 'vectors'][i % 3]}`,
    lang: ['en', 'tr', 'de'][i % 3],
    code: `D-${i}`,
    n: i,
    at: new Date(Date.UTC(2030, 0, 1) + i * 3_600_000).toISOString(),
    tags: ['a', 'b'].slice(0, (i % 2) + 1),
    meta: { src: i % 2 ? 'web' : 'app', items: [i, 0.5] },
    name: ['çay', 'ırmak', 'Istanbul', 'ilk'][i % 4],
    emb: [Math.cos(i), Math.sin(i), 0.5, i % 3],
  }));
  assert.deepEqual((await q('put docs $1', [rows])).json, { affected: 30 });
  await q('insert notes {doc: $1, body: $2}', [1, 'a note']);
  await q('insert notes {doc: $1, body: $2}', [1, 'another']);

  for (const [text, params] of [
    ['get docs limit 5', []],
    ['get docs select title, n, meta where n > $1 and lang = $2 order n desc limit 3', [10, 'tr']],
    ['get docs select title match title "foxes" limit 4', []],
    ['get docs select code near emb $1 limit 3', [[1, 0, 0.5, 1]]],
    ['get docs select code match title "deserts" near emb $1 fuse limit 3', [[1, 0, 0.5, 1]]],
    ['get docs where n < 20 limit 0 facet lang, tags top 3', []],
    ['get docs select name order name collate tr limit 4', []],
    ['get docs select lang, count(*) as c, avg(n) as mean group lang order c desc', []],
    ['get docs select bucket(at, 1d) as day, approx_count_distinct(lang) as langs group day having count(*) > 5', []],
    ['get docs count', []],
    ['get docs select code where id <= 2 lookup notes on doc select body', []],
    ['get docs where meta.src = "web" count', []],
    ['explain get docs where lang = "en" and n >= 3 order n limit 5', []],
    ['collections', []],
    ['describe docs', []],
  ]) {
    await q(text, params);
  }

  // Writes: the count, and the change they left the database at.
  const w = await q('set docs {n: n + 100} where lang = $1', ['de']);
  assert.ok(w.seq > 0 && w.json.affected === 10, JSON.stringify(w));
  await q('del notes where body = $1', ['another']);
  await q('alter collection notes add field stars int');
  await q('create index on notes (stars) @sorted');
  // An index over several fields: made, read through, refused, dropped.
  await q('create index on notes (doc, stars desc) @sorted');
  await q('explain get notes where doc = 1 order stars desc limit 3');
  await q('get notes select doc, stars where doc = $1 order stars desc limit 3', [1]);
  await q('create index on notes (doc, body) @unique');
  await q('collections');
  await q('describe notes');

  // Refusals: their status and their words.
  for (const [text, params, status] of [
    ['get nope limit 1', [], 404],
    ['get docs where', [], 400],
    ['insert docs {title: "x", code: $1}', ['D-1'], 409],
    ['set docs {n: 1} where code = "none" require 1', [], 412],
    ['put docs {n: "not a number"}', [], 400],
    ['create collection docs (a int)', [], 409],
    ['create index on notes (doc, stars) @sorted', [], 409],
    ['create index on notes (doc, nope) @sorted', [], 404],
    ['drop index on notes (stars, doc)', [], 404],
  ]) {
    const r = await q(text, params);
    assert.equal(r.status, status, `${text}: ${JSON.stringify(r)}`);
  }
});

test('batches: each answer, and the statement that stops one', { skip }, async () => {
  await q('create collection b (k text @unique, v int)');
  const ok = await batch(['insert b {k: $1, v: $2}', ['a', 1]], ['insert b {k: $1, v: $2}', ['b', 2]], ['get b select k, v order k'], ['get b count']);
  assert.equal(ok.json.results.length, 4);
  // A read alone: under the read lock on a server, the same answer.
  await batch(['get b select k'], ['get b where v > $1 count', [1]]);
  // The second statement refused: nothing of the batch lands.
  const stopped = await batch(['insert b {k: $1, v: $2}', ['c', 3]], ['insert b {k: $1, v: $2}', ['a', 9]], ['get b count']);
  assert.equal(stopped.status, 409);
  assert.equal(stopped.json.at, 1);
  await batch(['set b {v: 0} where k = $1 require 1', ['zz']]);
  assert.deepEqual((await q('get b select k order k')).json, [{ k: 'a' }, { k: 'b' }]);
  // A statement that does not parse refuses the batch before it runs.
  assert.equal((await batch(['get b'], ['get b where'])).status, 400);
  // A compact runs each statement on its own: the ones before stay.
  const compacted = await batch(['insert b {k: $1}', ['d']], ['compact'], ['get nope']);
  assert.equal(compacted.json.completed, 2);
});

test('batches: a value no line names is refused alike, naming the line and the place', { skip }, async () => {
  await q('create collection t (k text @unique, v int, tags [float], m json)');
  const two = [{ k: 'a' }, { k: 'b' }];
  const [set, del] = ['set t {v: $2} where k = $1', 'del t where k = $1'];
  for (const [at, place, ...lines] of [
    // The list one `[ ]` short, alone and behind another line.
    [0, 2, ['insert t $1', two]],
    [1, 2, ['get t count'], ['  PUT t $1 if absent', two]],
    [0, 1, ["del t where k != '$1'", ['a']]],
    [0, 1, ["del t where k != '$1' and v > $2", ['a', 0]]],
    [0, 3, ['insert t {k: $1, v: $2}', ['a', 1, 2, 3]]],
    // Named by a line of another list, of a longer one, and by none of its own.
    [1, 2, [set, ['a', 1]], [del, ['a', 2]]],
    [0, 2, [del, ['a', 1]], [set, ['a', 1, []]]],
    [0, 2, [del, ['a', { x: [0.1, null] }]], [set, ['a', { x: [0.1, false] }]]],
    [0, 2, [del, ['a', 1]], [del, ['a', 1]]],
    // Values of nothing that are no empty list.
    [0, 1, ['set t {v: $2} where k = "a"', [{}, 1]]],
    [0, 1, ['set t {v: $2} where k = "a"', [null, 1]]],
    // A batch holding a compact: none of its lines landed.
    [2, 2, ['insert t {k: $1}', ['c']], ['compact'], [del, ['a', 1]]],
  ]) {
    const { status, json } = await batch(...lines);
    assert.deepEqual([status, json.completed, json.at], [400, 0, at], JSON.stringify(lines));
    assert.match(json.error, new RegExp(`^query error: batch line ${at + 1}: \\d parameters? w.* given and the text does not name \`\\$${place}\`, nor does another line handed an equal list: `));
  }
  assert.deepEqual((await q('get t count')).json, [{ count: 0 }]);
  // One too few is told first, wherever it is.
  assert.match((await batch([del, ['a', 1]], [set, ['a']])).json.error, /^query error: parameter \$2 is not bound$/);
  // One list handed to every line, whatever it holds, and an empty one no line names.
  const list = ['a', 1, [0.1, 2, 16777217], { x: [1, { y: null }] }];
  for (const lines of [
    [['insert t {k: $1, v: $2, tags: $3}', list], ['get t where m = $4 count', list], ['get t where k = $1 count', list]],
    [['set t {v: $3} where k = $2', [[], 'a', 2]], ['get t select k, v, tags']],
    [['compact'], ['get t where k = $1 count', ['a', 2]], ['get t where v = $2 count', ['a', 2]]],
  ]) {
    // Again, its lists of numbers read as their texts were asked them.
    for (let i = 0; i < 2; i++) {
      const { status, json } = await batch(...lines);
      assert.equal(status, 200, JSON.stringify(json));
      await q('del t where v = 1');
    }
    await q('put t {k: "a", v: 5} if absent');
  }
});

test('the schema: described, as FennecQL, and the plan of a change', { skip }, async () => {
  const described = (await same('GET', '/_schema')).json;
  assert.ok(described.collections.some((c) => c.name === 'docs'));
  assert.match((await same('GET', '/_schema?as=fennecql')).json.fennecql, /create collection docs \(title text required @text/);
  const docs = described.collections.find((c) => c.name === 'docs');
  const changed = structuredClone(docs);
  changed.fields.find((f) => f.name === 'lang').index = { kind: 'sorted' };
  changed.fields.push({ name: 'extra', type: 'float', index: { kind: 'sorted' } });
  await same('POST', '/_schema/plan', JSON.stringify({ format: 1, collections: [changed] }));
  await same('POST', '/_schema/plan', JSON.stringify({ format: 1, collections: [{ ...docs, fields: docs.fields.slice(1) }] }));
  await same('POST', '/_schema/plan', 'not json');
  // The text index a field keeps beside its own, taken off.
  const plain = structuredClone(docs);
  delete plain.fields.find((f) => f.name === 'email').also;
  await same('POST', '/_schema/plan', JSON.stringify({ format: 1, collections: [plain] }));
  // An index over several fields, made by the plan, and taken off.
  const notes = described.collections.find((c) => c.name === 'notes');
  const keyed = structuredClone(notes);
  keyed.indexes = [...(keyed.indexes ?? []), { kind: 'sorted', keys: [{ field: 'body' }, { field: 'doc', desc: true }] }];
  await same('POST', '/_schema/plan', JSON.stringify({ format: 1, collections: [keyed] }));
  await same('POST', '/_schema/plan', JSON.stringify({ format: 1, collections: [{ ...notes, indexes: undefined }] }));
  // What only a server has is not faked: a 404, as an unknown path.
  assert.equal((await local('GET', '/_metrics')).status, 404);
});

test('a subscription: its seed, then each change, alike', { skip }, async () => {
  await q('create collection live (t text @hash, n int)');
  await q('put live [{t: "a", n: 1}, {t: "b", n: 2}, {t: "a", n: 3}]');
  const got = { remote: [], local: [] };
  const http = connect(server.url, { token });
  const stopRemote = http.subscribe('live', { where: 't = "a"' }, (ev) => got.remote.push(ev));
  engine.subscribe(1, 'live', { where: 't = "a"' }, (ev) => got.local.push(ev));
  const reached = async (seq) => {
    for (let i = 0; i < 500 && !got.remote.some((e) => e.seq >= seq); i++) await new Promise((r) => setTimeout(r, 10));
    // The page's live query looks after the task that wrote: a few ticks.
    await new Promise((r) => setTimeout(r, 30));
  };
  await reached(0);
  // Each write on its own, as the views send them, both streams caught up.
  for (const [text, params] of [
    ['insert live {t: $1, n: $2}', ['a', 4]],
    ['set live {n: 30} where n = 3', []],
    ['set live {t: "b"} where n = 1', []],
    ['insert live {t: $1, n: $2}', ['b', 5]],
    ['del live where n = 4', []],
    ['set live {t: "a"} where n = 2', []],
  ]) {
    await reached((await q(text, params)).seq);
  }
  stopRemote();
  engine.unsubscribe(1);
  // A server names as deleted a row written outside the shape that it
  // never sent (the insert of a "b"); a view passes over such an id, and
  // the page names only the rows its shape held.
  const held = new Set();
  const seen = (events) =>
    events.flatMap((e) => {
      if (e.type === 'seed') {
        e.rows.forEach((r) => held.add(r.id));
        return [e];
      }
      const dels = e.dels.filter((id) => held.has(id));
      dels.forEach((id) => held.delete(id));
      e.puts.forEach((r) => held.add(r.id));
      return e.puts.length || dels.length || e.schema ? [{ ...e, dels }] : [];
    });
  const remote = seen(got.remote);
  held.clear();
  assert.deepEqual(seen(got.local), remote);
  assert.equal(remote[0].type, 'seed');
  assert.deepEqual(remote[0].rows.map((r) => r.n), [1, 3]);
  assert.equal(remote.length, 6, JSON.stringify(remote));
});

// Last: a definition is a write of the server's that the page has none
// of, so the server's change counter stands ahead of the page's after it.
test('a call and a test event: answered as the page answers the body, which refuses statements in words of its own', { skip }, async () => {
  await q('create collection acct (owner text @hash, balance int)');
  await q('put acct [{owner: "a", balance: 10}, {owner: "b", balance: 5}, {owner: "c", balance: 7}]');
  // Defined on the server alone: the module in the page is built without them.
  for (const text of [
    'create statement rich($min int) comment \'Owners with at least min\' as get acct select owner, balance where balance >= $min order balance desc',
    'create statement pay($owner text, $n int) public as set acct {balance: balance + $n} where owner = $owner returning owner, balance',
  ]) {
    const r = await remote('POST', '/query', JSON.stringify({ query: text }));
    assert.equal(r.status, 200, JSON.stringify(r));
  }
  // The call form's statement, `call <name> $1`, answers the rows its body's
  // last statement answers -- the grid draws the two alike -- a write's too.
  const call = (name, args) => remote('POST', '/query', JSON.stringify({ query: `call ${name} $1`, params: [args] }));
  const body = (text, params) => local('POST', '/query', JSON.stringify({ query: text, params }));
  const read = await call('rich', { min: 6 });
  assert.deepEqual([read.status, read.json], [200, (await body('get acct select owner, balance where balance >= $1 order balance desc', [6])).json]);
  const paid = await call('pay', { owner: 'b', n: 2 });
  assert.deepEqual([paid.status, paid.json], [200, (await body('set acct {balance: balance + $2} where owner = $1 returning owner, balance', ['b', 2])).json]);
  assert.ok(paid.seq > 0, JSON.stringify(paid));
  await q('get acct select owner, balance order owner');
  // Refused as /query refuses any statement: an argument of another type.
  assert.equal((await call('pay', { owner: 'b', n: 'two' })).status, 400);
  // A webhook consumer's test event, the schema view's: the same text, the
  // event its one parameter, answered as the page answers the body its
  // parameters read. Defined over a server's file with no hooks file, as
  // the studio may: its hook is listed not armed.
  const hook = await remote(
    'POST',
    '/query',
    JSON.stringify({
      query: "create statement paid($owner text from event.data.object.metadata.owner, $n int from event.data.object.amount) on hook stripe where event.type = 'payment_intent.succeeded' as set acct {balance: balance + $n} where owner = $owner require 1",
    }),
  );
  assert.equal(hook.status, 200, JSON.stringify(hook));
  const event = { type: 'payment_intent.succeeded', data: { object: { amount: 3, metadata: { owner: 'c' } } } };
  const took = await call('paid', event);
  assert.deepEqual([took.status, took.json], [200, (await body('set acct {balance: balance + $2} where owner = $1 require 1', ['c', 3])).json]);
  assert.ok(took.seq > paid.seq, JSON.stringify(took));
  const listed = (await remote('POST', '/query', JSON.stringify({ query: 'statements' }))).json.find((s) => s.name === 'paid');
  assert.deepEqual([listed.hook, listed.armed, listed.signature], ['stripe', false, '($owner text from event.data.object.metadata.owner, $n int from event.data.object.amount)']);
  // An event its condition passes over runs nothing; one missing a path its
  // parameters read is refused naming it; a guard not met is 412.
  for (const [e, status, words] of [
    [{ ...event, type: 'charge.refunded' }, 400, /passes this event over/],
    [{ type: event.type, data: { object: { amount: 3 } } }, 400, /data\.object\.metadata\.owner/],
    [{ ...event, data: { object: { amount: 3, metadata: { owner: 'nobody' } } } }, 412, /./],
  ]) {
    const r = await call('paid', e);
    assert.equal(r.status, status, JSON.stringify(r));
    assert.match(r.json.error, words);
  }
  // The event the studio begins a test from is answered as a delivery's
  // parameters read it: a value of each type -- a list empty and a text for
  // bytes, where a path holding `null` is a missing one -- and the literals
  // its condition compares as the lexer reads them, in either quotes.
  const E = await import('../statements-event.js');
  const server = (query) => remote('POST', '/query', JSON.stringify({ query }));
  for (const text of [
    'create collection blanks (i int, f float, b bool, t text, ts timestamp, tags [text], ns [int], j json, raw bytes)',
    "create statement blanks($i int from event.i, $f float from event.n.f, $b bool from event.b, $t text from event.t, $ts timestamp from event.ts, $tags [text] from event.tags, $ns [int] from event.ns, $j json from event.j, $raw bytes from event.raw) on hook stripe where event.type = \"it's\" and event.n.\"kind-of\" = 'a\\'b' as insert blanks {i: $i, f: $f, b: $b, t: $t, ts: $ts, tags: $tags, ns: $ns, j: $j, raw: $raw}",
    "create statement stamped($at timestamp from hook.at, $t text from event.t) on hook stripe as insert blanks {ts: $at, t: $t}",
    "create statement pushed($t text from event.t) on hook github where hook.event = 'push' as insert blanks {t: $t}",
  ]) {
    const r = await server(text);
    assert.equal(r.status, 200, `${text}: ${JSON.stringify(r)}`);
  }
  const described = async (n) => (await server(`describe statement ${n}`)).json[0];
  const blanks = await described('blanks');
  const begun = E.eventSkeleton(blanks.signature, blanks.condition);
  assert.deepEqual(JSON.parse(JSON.stringify(begun)), { i: 0, n: { f: 0, 'kind-of': "a'b" }, b: false, t: '', ts: 0, tags: [], ns: [], j: {}, raw: '', type: "it's" });
  assert.equal(E.notes(blanks.signature, blanks.condition).never, null);
  const sent = await call('blanks', begun);
  assert.equal(sent.status, 200, JSON.stringify(sent));
  assert.deepEqual((await server('get blanks select i, f, b, t, tags, ns, j')).json, [{ i: 0, f: 0, b: false, t: '', tags: [], ns: [], j: {} }]);
  // A parameter reading `hook.at` with no default is refused whatever the
  // event holds, which the dialog says before it is sent; a condition
  // asking `hook.event = '...'` passes a test event over, which it names.
  const stamped = await described('stamped');
  assert.match(E.notes(stamped.signature, stamped.condition).never, /\$at reads hook\.at/);
  const held = await call('stamped', E.eventSkeleton(stamped.signature, stamped.condition));
  assert.equal(held.status, 400, JSON.stringify(held));
  assert.match(held.json.error, /reads `hook\.at`, which the event does not hold/);
  const pushed = await described('pushed');
  assert.equal(pushed.condition, "hook.event = 'push'");
  assert.match(E.notes(pushed.signature, pushed.condition).said, /Its condition reads hook\.event/);
  const over = await call('pushed', E.eventSkeleton(pushed.signature, pushed.condition));
  assert.equal(over.status, 400, JSON.stringify(over));
  assert.match(over.json.error, /passes this event over/);
  // The page names what it lacks, before anything of the text runs.
  for (const text of ['statements', 'call rich $1', 'create statement x() as get acct select owner']) {
    const r = await local('POST', '/query', JSON.stringify({ query: text, params: [{ min: 1 }] }));
    assert.equal(r.status, 400, `${text}: ${JSON.stringify(r)}`);
    assert.match(r.json.error, /named statements are a server's/, text);
  }
});
