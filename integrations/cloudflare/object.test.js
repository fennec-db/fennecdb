// A database behind HTTP in a Durable Object (object.js), in Node over what
// actors.js stands in for: what it answers, what it refuses, and what becomes
// of a request where the storage fails, the module stops, the alarm rings or
// the object is reset beside it. Last, all of that at once by seed, the
// unchanged JavaScript client in front: SEEDS=2000 for a long run.
//
// Needs ./fennec.wasm (make wasm-object), node:sqlite and
// `module.registerHooks`.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, rmSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import * as nodeModule from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Actor, Clock, Disk } from './actors.js';

const wasm = await readFile(new URL('./fennec.wasm', import.meta.url)).catch(() => null);
const sqlite = await import('node:sqlite').catch(() => null);
const skip = !wasm
  ? 'no integrations/cloudflare/fennec.wasm (make wasm-object)'
  : !sqlite
    ? 'no node:sqlite'
    : !nodeModule.registerHooks && 'no module.registerHooks';
// CI builds the module and runs a Node with both: skipped there, these would
// pass unrun.
if (skip && process.env.CI) throw new Error(`object.test.js cannot run: ${skip}`);

let FennecObject;
let Fennec;
/** The databases opened, and whether each was closed. */
const opened = [];
/** The export whose next call traps once it ran: `fennec_request`, `fennec_drain`. */
const trap = { next: null };
if (!skip) {
  const durable = 'export class DurableObject { constructor(ctx, env) { this.ctx = ctx; this.env = env; } }';
  nodeModule.registerHooks({
    resolve(specifier, context, next) {
      if (specifier === 'cloudflare:workers') return { url: `data:text/javascript,${encodeURIComponent(durable)}`, shortCircuit: true };
      if (specifier === '@fennecdb/web') return next(new URL('../../web/fennec.js', import.meta.url).href, context);
      return next(specifier, context);
    },
    load(url, context, next) {
      if (!url.endsWith('.wasm')) return next(url, context);
      const source = `import { readFileSync } from 'node:fs'; export default new WebAssembly.Module(readFileSync(new URL(${JSON.stringify(url)})));`;
      return { format: 'module', source, shortCircuit: true };
    },
  });
  ({ Fennec } = await import('../../web/fennec.js'));
  ({ FennecObject } = await import('./object.js'));

  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...args) => {
    const out = await instantiate(...args);
    const x = (out instanceof WebAssembly.Instance ? out : out.instance).exports;
    const exports = { ...x };
    for (const name of ['fennec_request', 'fennec_drain']) {
      const run = (...a) => {
        const r = x[name](...a);
        if (trap.next !== name) return r;
        trap.next = null;
        throw new WebAssembly.RuntimeError('unreachable');
      };
      exports[name] = Object.defineProperty(run, 'length', { value: x[name].length });
    }
    return { instance: { exports } };
  };
  const { open } = Fennec;
  Fennec.open = async (...args) => {
    const db = await open.apply(Fennec, args);
    const { close } = db;
    const one = { closed: false };
    db.close = function () {
      one.closed = true;
      return close.call(this);
    };
    opened.push(one);
    return db;
  };
}

/** The turns pending now, run. */
const turns = async (n = 5) => {
  for (let i = 0; i < n; i++) await new Promise(setImmediate);
};

async function settledYet(promise) {
  let done = false;
  promise.then(() => (done = true), () => (done = true));
  await turns();
  return done;
}

/** What the console would have said while `fn` ran: these tests make it fail on purpose. */
async function quietly(fn) {
  const was = console.error;
  const lines = [];
  console.error = (...a) => lines.push(a.join(' '));
  try {
    await fn(lines);
  } finally {
    console.error = was;
  }
  return lines;
}

/** `fn({ actor, disk, ask, query, batch, rows })` over one object of `Class`, its storage a directory's of its own. */
async function over(Class, fn) {
  const dir = mkdtempSync(join(tmpdir(), 'fennecdb-object-'));
  const disk = new Disk(sqlite.DatabaseSync, join(dir, 'acme.db'));
  const actor = new Actor(Class, disk);
  const before = opened.length;
  /** One request, as `{status, headers, text, json}`. */
  const ask = async (path, init = {}) => {
    const res = await actor.call((o) => o.fetch(new Request(`https://fennec${path}`, init)));
    const text = await res.text();
    return { status: res.status, headers: Object.fromEntries(res.headers), text, json: text && JSON.parse(text) };
  };
  const post = (path, body, headers = {}) => ask(path, { method: 'POST', body: typeof body === 'string' ? body : JSON.stringify(body), headers });
  const query = (query, params = [], headers = {}) => post('/query', { query, params }, headers);
  const rows = async (text, params) => {
    const r = await query(text, params);
    assert.equal(r.status, 200, r.text);
    return r.json;
  };
  const begun = async (...texts) => {
    for (const text of texts) assert.equal((await query(text)).status, 200, text);
  };
  try {
    await fn({ actor, disk, ask, post, query, rows, begun });
    // One database an instance is ever left: every one let go of was closed.
    await turns();
    const open = opened.slice(before).filter((o) => !o.closed).length;
    assert.ok(open <= actor.made, `${open} databases open`);
  } finally {
    trap.next = null;
    disk.db.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

class Tenant extends (FennecObject ?? class {}) {}

const NOTES = 'create collection notes (owner text @hash, body text, n int)';
const MINE = 'create statement my_notes($n int = 20) claims (sub text) as get notes select id, body where owner = $jwt.sub order by id limit $n';
const ADD = 'create statement add_note($body text) claims (sub text) as insert notes {owner: $jwt.sub, body: $body} returning id';

// ------------------------------------------------------------- what it answers

test('a statement, a batch and a schema are answered in the server\'s shapes, under its headers', { skip }, async () => {
  await over(Tenant, async ({ ask, post, query }) => {
    const made = await query(NOTES, [], { 'x-request-id': 'r-1' });
    assert.deepEqual([made.status, made.text], [200, '{"message":"collection `notes` created"}']);
    assert.deepEqual(made.headers, { 'content-type': 'application/json; charset=utf-8', 'fennec-seq': '1', 'x-fennecdb-version': '1.0.0-rc.1', 'x-request-id': 'r-1' });
    // An int no JavaScript number holds, in and out.
    const put = await post('/query', '{"query":"put notes {owner: $1, n: $2}","params":["alice",9007199254740993]}');
    assert.deepEqual([put.text, put.headers['fennec-seq']], ['{"affected":1}', '2']);
    const got = await query('get notes');
    assert.equal(got.text, '[{"id":1,"owner":"alice","body":null,"n":9007199254740993}]');
    assert.equal(got.headers['fennec-seq'], undefined);
    assert.match(got.headers['x-request-id'], /^[0-9a-f]{16}$/);
    const batch = await post('/batch', '{"query":"get notes count"}\n{"query":"put notes {owner: \'bob\'}"}\n');
    assert.deepEqual([batch.text, batch.headers['fennec-seq']], ['{"ok":2,"results":[{"rows":[{"count":1}]},{"affected":1}]}', '3']);
    const stopped = await post('/batch', '{"query":"put notes {owner: \'bob\'}"}\n{"query":"put nowhere {n: 1}"}\n');
    assert.deepEqual([stopped.status, stopped.text], [404, '{"error":"not found: collection `nowhere`","completed":0,"at":1}']);
    // A server says its version where a batch stopped, on no other refusal.
    assert.equal(stopped.headers['x-fennecdb-version'], '1.0.0-rc.1');
    const refused = await query('get nowhere');
    assert.deepEqual([refused.status, refused.text, refused.headers['x-fennecdb-version']], [404, '{"error":"collection `nowhere`"}', undefined]);

    const schema = await ask('/_schema');
    assert.equal(schema.text, '{"format":1,"collections":[{"name":"notes","fields":[{"name":"owner","type":"text","index":{"kind":"hash"}},{"name":"body","type":"text"},{"name":"n","type":"int"}]}]}');
    assert.equal(schema.headers['x-fennecdb-version'], undefined);
    const text = await ask('/_schema?as=fennecql');
    assert.deepEqual(text.json, { format: 1, fennecql: '-- every row also has an `id`, an int the database makes: `where id = 1`\ncreate collection notes (owner text @hash, body text, n int)\n' });
    const head = await ask('/_schema', { method: 'HEAD' });
    assert.deepEqual([head.status, head.text, head.headers['content-type']], [200, '', 'application/json; charset=utf-8']);
    const health = await ask('/_health');
    assert.deepEqual([health.status, health.text], [200, '{"ok":true}']);
  });
});

test('a schema declared in code is planned, followed, applied and refused as a server does', { skip }, async () => {
  await over(Tenant, async ({ disk, post, rows }) => {
    const code = { format: 1, collections: [{ name: 'tasks', fields: [{ name: 'title', type: 'text' }] }] };
    const plan = await post('/_schema/plan', code);
    assert.deepEqual([plan.status, plan.json.applied, plan.json.statements], [200, false, ['create collection tasks (title text)']]);
    const follow = await post('/_schema/plan?mode=follow', code);
    assert.deepEqual([follow.status, follow.json.refusals.map((r) => r.kind)], [200, ['collection_missing']]);
    // Neither made anything, nor an image of nothing.
    assert.deepEqual([disk.rows, disk.tables()], [0, []]);
    const applied = await post('/_schema/apply', code);
    assert.deepEqual([applied.status, applied.json.applied, applied.headers['fennec-seq']], [200, true, '1']);
    const again = await post('/_schema/apply', code);
    assert.deepEqual([again.status, again.json.applied, again.headers['fennec-seq']], [200, false, '1']);
    assert.deepEqual(await rows('get tasks'), []);
    // A field of another type is refused, 409, and nothing made.
    const other = await post('/_schema/apply', { format: 1, collections: [{ name: 'tasks', fields: [{ name: 'title', type: 'int' }] }] });
    assert.deepEqual([other.status, other.json.applied, other.headers['fennec-seq']], [409, false, undefined]);
    assert.equal(other.json.refusals.length, 1);
    for (const bad of ['', 'nonsense', '{"format":2,"collections":[]}', '\xff']) {
      const r = await post('/_schema/plan', bad);
      assert.equal(r.status, 400, `${bad}: ${r.text}`);
      assert.doesNotMatch(r.json.error, /^query error: /);
    }
  });
});

test('a path or a method an object does not answer is refused in words', { skip }, async () => {
  await over(Tenant, async ({ ask, post }) => {
    for (const [method, path] of [['GET', '/'], ['GET', '/notes'], ['GET', '/notes/1'], ['POST', '/notes'], ['PATCH', '/notes/1'], ['POST', '/_call/my_notes'], ['GET', '/_changes'], ['POST', '/mcp']]) {
      const r = await ask(path, { method, ...(method === 'GET' ? {} : { body: '{}' }) });
      assert.equal(r.status, 501, path);
      assert.match(r.json.error, /is a fennec-server's: an object answers \/query, \/batch, /);
    }
    assert.match((await ask('/notes/changes?select=id')).json.error, /live\(query, cb, \{ poll: 1000 \}\)/);
    const get = await ask('/query');
    assert.deepEqual([get.status, get.headers.allow, get.json.error], [405, 'POST', '/query takes POST']);
    assert.equal((await post('/_health', '')).status, 405);
    for (const [method, path] of [['PUT', '/_schema'], ['GET', '/_schema/plan'], ['POST', '/_schema/drop']]) {
      const r = await ask(path, { method, ...(method === 'GET' ? {} : { body: '{}' }) });
      assert.deepEqual([r.status, r.json.error], [404, 'the schema is GET /_schema, POST /_schema/plan or /_schema/apply']);
    }
  });
});

test('a header asking what an object does not do is refused, never passed over', { skip }, async () => {
  await over(Tenant, async ({ ask, post, query, rows, begun }) => {
    await begun(NOTES, MINE, ADD);
    const put = "put notes {owner: 'x'}";
    for (const [name, value, status, why] of [
      ['fennec-wait', '5000', 501, /^Fennec-Wait holds a write at a fennec-server/],
      ['fennec-after', '3', 501, /^Fennec-After has a replica wait/],
      ['fennec-history', '1-ab', 501, /^Fennec-History names the write/],
      ['fennec-read', 'replica', 501, /^Fennec-Read sends a read to a replica/],
      ['fennec-made-up', '1', 501, /^Fennec-Made-Up asks what an object does not do/],
      ['if-match', '"1"', 400, /^If-Match holds a write to one row/],
      ['if-none-match', '*', 400, /^If-None-Match on a write holds one row/],
      ['if-modified-since', 'Fri, 25 Dec 2026 00:00:00 GMT', 501, /^If-Modified-Since asks what an object does not do/],
    ]) {
      for (const [path, body] of [['/query', { query: put }], ['/batch', `{"query":"${put}"}`]]) {
        const r = await post(path, body, { [name]: value });
        assert.equal(r.status, status, `${name}: ${r.text}`);
        assert.match(r.json.error, why);
      }
    }
    assert.equal((await post('/_schema/apply', '{}', { 'if-match': '"1"' })).json.error, 'If-Match and If-None-Match hold a write to one row: PATCH, PUT or DELETE /<name>/<id>, never /_schema');
    assert.deepEqual(await rows('get notes'), [], 'none of them wrote');

    // A read's poll, as `live(query, cb, { poll })` sends it, is a read: a
    // text, or a call of a statement that writes nothing. No tag is given.
    const none = { 'if-none-match': '"0"' };
    for (const text of ['get notes', '\n select * from notes', 'collections']) {
      const r = await query(text, [], none);
      assert.deepEqual([r.status, r.headers.etag], [200, undefined], text);
    }
    assert.equal((await post('/batch', '{"query":"get notes"}\n{"query":"statements"}', none)).status, 200);
    const as = (sub, text, params) => query(text, params, { ...none, 'fennec-claims': JSON.stringify({ sub }) });
    assert.equal((await as('alice', 'call my_notes $1', [{}])).status, 200);
    assert.equal((await as('alice', 'CALL  my_notes', [])).status, 200);
    const adds = await as('alice', 'call add_note $1', [{ body: 'polled' }]);
    assert.deepEqual([adds.status, adds.json.error.slice(0, 41)], [400, 'If-None-Match on a write holds one row: P']);
    assert.equal((await as('alice', 'call nothing $1', [{}])).status, 404);
    assert.equal((await post('/query', '{"params":[],"query":"get notes"}', none)).status, 200);
    assert.equal((await post('/query', '{"sql":"get notes"}', none)).status, 200);
    // What JSON.parse shows of a member given twice is not what a parser
    // taking the first would run: refused, whichever it is.
    for (const body of ['{"query":"get notes","query":"put notes {}"}', '{"query":"put notes {}","query":"get notes"}', '{"query":"put notes {}"', '']) {
      const r = await post('/query', body, none);
      assert.equal(r.status, 400, body);
    }
    // One statement a text: a write behind a read is none, polled or not.
    for (const headers of [none, {}]) {
      const r = await post('/query', { query: 'get notes; put notes {n: 1}' }, headers);
      assert.deepEqual([r.status, r.json.error], [400, 'query error: expected a single statement, found 2']);
    }
    assert.deepEqual(await rows('get notes'), []);
    assert.equal((await ask('/_schema', { headers: none })).status, 200);
  });
});

test('a user of the app calls named statements with the claims the Worker checked, and does nothing else', { skip }, async () => {
  await over(Tenant, async ({ ask, post, query, begun }) => {
    await begun(NOTES, MINE, ADD);
    const as = (sub, body, headers = {}) => post('/query', body, { 'fennec-claims': JSON.stringify({ sub, exp: 1 }), ...headers });
    const add = (sub, body, headers) => as(sub, { query: 'call add_note $1', params: [{ body }] }, headers);
    assert.equal((await add('alice', 'hers')).text, '[{"id":1}]');
    assert.equal((await add('bob', 'his')).text, '[{"id":2}]');
    const mine = (sub) => as(sub, { query: 'call my_notes $1', params: [{}] });
    assert.equal((await mine('alice')).text, '[{"id":1,"body":"hers"}]');
    assert.equal((await mine('bob')).text, '[{"id":2,"body":"his"}]');
    // The ways round: another statement, claims of its own, two statements,
    // the claim as an argument, no such statement; a batch, a second member.
    for (const [body, status] of [
      [{ query: 'get notes' }, 403],
      [{ query: "call my_notes $1 as {sub: 'bob'}", params: [{}] }, 403],
      [{ query: 'call my_notes $1; get notes', params: [{}] }, 400],
      [{ query: 'call my_notes $1', params: [{ sub: 'bob' }] }, 400],
      [{ query: 'call nothing $1', params: [{}] }, 404],
      ['{"query":"call my_notes $1","query":"get notes","params":[{}]}', 400],
      ['{"query":"get notes","sql":"call my_notes $1","params":[{}]}', 403],
      [{ query: '-- call my_notes $1\nget notes' }, 403],
      [{ query: 'del notes' }, 403],
    ]) {
      const r = await as('alice', body);
      assert.equal(r.status, status, `${JSON.stringify(body)}: ${r.text}`);
      assert.doesNotMatch(r.text, /his/);
    }
    assert.equal((await post('/batch', '{"query":"call my_notes $1","params":[{}]}', { 'fennec-claims': '{"sub":"alice"}' })).status, 403);
    for (const [path, init] of [['/_schema', {}], ['/_schema/plan?mode=follow', { method: 'POST', body: '{}' }], ['/_schema/apply', { method: 'POST', body: '{}' }]]) {
      const r = await ask(path, { ...init, headers: { 'fennec-claims': '{"sub":"alice"}' } });
      assert.equal(r.status, 403, path);
    }
    // No claims are not the token's authority.
    assert.equal((await post('/query', { query: 'get notes' }, { 'fennec-claims': '{}' })).status, 403);
    for (const bad of ['', '[]', 'null', '"alice"', '{', '1']) {
      const r = await post('/query', { query: 'get notes' }, { 'fennec-claims': bad });
      assert.deepEqual([r.status, r.json.error], [400, 'Fennec-Claims is a JSON object'], bad);
    }
    // Two users' one key is two keys, and neither is told the other's answer.
    const [a, b] = [await add('alice', 'k', { 'idempotency-key': 'same' }), await add('bob', 'k', { 'idempotency-key': 'same' })];
    assert.deepEqual([a.text, b.text, b.headers['idempotent-replayed']], ['[{"id":3}]', '[{"id":4}]', undefined]);
    const again = await add('alice', 'k', { 'idempotency-key': 'same' });
    assert.deepEqual([again.text, again.headers['idempotent-replayed']], ['[{"id":3}]', 'true']);
    assert.equal((await query('get notes count')).text, '[{"count":4}]');
  });
});

// ------------------------------------------------------------------ the limits

test('a database is held to its limits, each refused as a server refuses it', { skip }, async () => {
  class Small extends Tenant {
    static limits = { data: 20_000, answer: 2_000, rows: 50 };
    limits = { body: 3_000 };
  }
  await over(Small, async ({ post, query, rows, begun }) => {
    await begun(NOTES);
    const long = JSON.stringify({ query: 'put notes {body: $1}', params: ['x'.repeat(3_000)] });
    const named = await post('/query', long, { 'content-length': String(long.length) });
    assert.deepEqual([named.status, named.json.error], [413, `the body is ${long.length} bytes, the ceiling is 3000`]);
    const unnamed = await post('/query', long);
    assert.deepEqual([unnamed.status, unnamed.json.error], [413, 'the body passes the ceiling of 3000 bytes']);
    let last;
    for (let i = 0; i < 20 && last?.status !== 507; i++) last = await query('put notes {body: $1, n: $2}', ['x'.repeat(2_000), i]);
    assert.equal(last.status, 507, last.text);
    assert.deepEqual([last.json.quota, last.headers['fennec-quota'], last.headers['retry-after']], ['bytes', 'bytes', undefined]);
    const wide = await query('get notes');
    assert.equal(wide.status, 413);
    assert.match(wide.json.error, /2000 bytes/);
    // A read and a delete go on past the data's limit, and a write once there is room.
    assert.equal((await rows('get notes count'))[0].count, 9);
    assert.equal((await query('del notes where n < 5')).text, '{"affected":5}');
    assert.equal((await query('put notes {n: 1}')).status, 200);
    for (let i = 0; i < 3; i++) assert.equal((await query('put notes $1', [Array.from({ length: 25 }, (_, n) => ({ n: 100 + n }))])).status, 200);
    const many = await query('get notes where n = 7 and body = null');
    assert.equal(many.status, 400, many.text);
    assert.match(many.json.error, /50 rows/);
  });
});

test('limits that say nothing sensible are refused in words, and no database is opened', { skip }, async () => {
  for (const [limits, why] of [
    [{ date: 1 }, 'limits: there is no `date`: memory, data, answer, body, rows'],
    [{ data: 0 }, 'limits.data is a whole number from 1, or undefined for none, not 0'],
    [{ data: '10' }, 'limits.data is a whole number from 1, or undefined for none, not 10'],
    [{ rows: 1.5 }, 'limits.rows is a whole number from 1, or undefined for none, not 1.5'],
    [{ memory: 1 }, 'the database did not open: memory is a whole number of bytes from 2097152 to 4294967296, not 1'],
  ]) {
    class Wrong extends Tenant {
      static limits = limits;
    }
    await over(Wrong, async ({ query }) => {
      await quietly(async () => {
        const r = await query('get notes');
        assert.deepEqual([r.status, r.json.error, r.headers['retry-after']], [500, why, undefined]);
      });
    });
  }
  class None extends Tenant {
    static limits = { memory: undefined, data: undefined, answer: undefined, body: undefined, rows: undefined };
  }
  await over(None, async ({ query, begun }) => {
    await begun(NOTES);
    assert.equal((await query('put notes {body: $1}', ['x'.repeat(2_000_000)])).status, 200);
    assert.equal((await query('get notes')).text.length > 2_000_000, true);
  });
});

// ------------------------------------------------- what becomes of a request

test('a write is answered once it is stored, and what read it no sooner', { skip }, async () => {
  await over(Tenant, async ({ actor, disk, query, begun }) => {
    await begun(NOTES);
    // Past the output gate, which holds every answer: the object's own word.
    disk.held = true;
    const at = (text) => actor.live.object.fetch(new Request('https://fennec/query', { method: 'POST', body: JSON.stringify({ query: text }) }));
    const put = at('put notes {n: 1}');
    const read = at('get notes count');
    assert.deepEqual([await settledYet(put), await settledYet(read)], [false, false]);
    disk.confirm();
    assert.equal(await (await put).text(), '{"affected":1}');
    assert.equal(await (await read).text(), '[{"count":1}]');
    // With nothing on its way a read waits for nothing.
    assert.equal(await settledYet(at('get notes count')), true);
    disk.held = false;
    assert.equal((await query('get notes count')).text, '[{"count":1}]');
  });
});

test('what an object stored is what the next one opens', { skip }, async () => {
  await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
    await begun(NOTES, MINE);
    await Promise.all(Array.from({ length: 40 }, (_, n) => query('put notes {owner: $1, n: $2}', ['alice', n])));
    const before = await rows('get notes order id');
    assert.equal(new Set(before.map((r) => r.id)).size, 40);
    actor.reset(new Error('evicted'));
    assert.deepEqual(await rows('get notes order id'), before);
    assert.equal((await rows('statements')).length, 1);
    assert.equal(actor.made, 2);
    assert.ok(disk.alarms <= 1);
  });
});

test('a database nobody wrote to stores nothing, sets no alarm and answers its own', { skip }, async () => {
  await over(Tenant, async ({ actor, disk, ask, query }) => {
    assert.equal((await query('get notes')).status, 404);
    assert.equal((await query('collections')).text, '[]');
    assert.equal((await ask('/_schema')).text, '{"format":1,"collections":[]}');
    assert.equal((await query('put notes {n: 1}')).status, 404);
    // An alarm set for a database since dropped, say.
    disk.alarm = 1;
    await actor.ring(2);
    assert.deepEqual([disk.rows, disk.tables(), disk.alarm], [0, [], null]);
  });
});

test('a write the storage took nothing of is a 503, and sent again it is made once', { skip }, async () => {
  await quietly(async () => {
    await over(Tenant, async ({ actor, query, rows, begun }) => {
      await begun(NOTES);
      for (const headers of [{}, { 'idempotency-key': 'k' }]) {
        actor.faults.commit = 1;
        const r = await query('put notes {n: 1}', [], headers);
        assert.deepEqual([r.status, r.headers['retry-after'], r.json.retry_after, r.json.outcome], [503, '1', 1, undefined]);
        assert.match(r.json.error, /storage failed \(the storage took nothing\), and nothing of this request was kept/);
        const before = await rows('get notes count');
        assert.equal((await query('put notes {n: 1}', [], headers)).status, 200);
        assert.equal((await rows('get notes count'))[0].count, before[0].count + 1);
      }
      // The first image too: a database's first write.
      actor.reset(new Error('evicted'));
    });
    await over(Tenant, async ({ actor, query, rows }) => {
      actor.faults.commit = 1;
      assert.equal((await query(NOTES)).status, 503);
      assert.equal((await query(NOTES)).status, 200);
      assert.deepEqual(await rows('get notes'), []);
    });
  });
});

test('a write the storage may have taken is unknown, and those behind it are not', { skip }, async () => {
  await quietly(async () => {
    await over(Tenant, async ({ actor, query, rows, begun }) => {
      await begun(NOTES);
      actor.faults.sync = 1;
      const seq = 2;
      // Three at once: the first goes out alone, the two behind it wait for
      // its flush, and were never written.
      const [a, b, c] = await Promise.all([query('put notes {n: 1}'), query('put notes {n: 2}'), query('get notes count')]);
      assert.deepEqual([a.status, a.json.outcome, a.json.seq, a.headers['retry-after'], a.headers['fennec-seq']], [500, 'unknown', seq, undefined, undefined]);
      assert.match(a.json.error, /failed before it said the write is kept \(the storage does not answer\)\. Read it back before sending it again/);
      assert.deepEqual([b.status, b.headers['retry-after'], b.json.outcome], [503, '1', undefined]);
      // A read of writes that may be gone is no answer.
      assert.equal(c.status, 503);
      // This storage did take it.
      assert.deepEqual(await rows('get notes select n'), [{ n: 1 }]);
    });
  });
});

test('a key sent again while its first try is on its way waits for it, and hears what became of it', { skip }, async () => {
  await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
    await begun(NOTES);
    const put = (key) => query('put notes {n: 1} returning id', [], { 'idempotency-key': key });
    disk.held = true;
    const first = put('k1');
    await turns();
    const second = put('k1');
    assert.equal(await settledYet(second), false, 'answered of a write not stored yet');
    disk.held = false;
    disk.confirm();
    const [a, b] = await Promise.all([first, second]);
    assert.deepEqual([a.text, b.text], ['[{"id":1}]', '[{"id":1}]']);
    assert.deepEqual([a.headers['idempotent-replayed'], b.headers['idempotent-replayed']], [undefined, 'true']);
    assert.equal(b.headers['x-fennecdb-version'], undefined);

    await quietly(async () => {
      // The storage takes neither: both may come back, and it is made once.
      actor.faults.commit = 1;
      const none = await Promise.all([put('k2'), put('k2')]);
      assert.deepEqual(none.map((r) => [r.status, r.headers['retry-after']]), [[503, '1'], [503, '1']]);
      const made = await Promise.all([put('k2'), put('k2')]);
      assert.deepEqual(made.map((r) => r.text), ['[{"id":2}]', '[{"id":2}]']);
      // The storage may have taken it: neither is told that it did not.
      actor.faults.sync = 1;
      const unsure = await Promise.all([put('k3'), put('k3')]);
      for (const r of unsure) {
        assert.deepEqual([r.status, r.json.outcome], [500, 'unknown'], r.text);
        assert.match(r.json.error, /Send it again with the same Idempotency-Key: it is made once/);
      }
      const again = await put('k3');
      assert.deepEqual([again.text, again.headers['idempotent-replayed']], ['[{"id":3}]', 'true']);
    });
    assert.equal((await rows('get notes count'))[0].count, 3);
  });
});

test('a request that comes as a database is let go of waits, and runs on the next', { skip }, async () => {
  await quietly(async () => {
    await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
      await begun(NOTES);
      const before = opened.length;
      // A write on its way to being durable holds the database an alarm lets go of.
      disk.held = true;
      const a = query('put notes {n: 1} returning id');
      await turns();
      const schemas = Fennec.prototype.schemas;
      Fennec.prototype.schemas = () => {
        throw new Error('a sweep that failed');
      };
      disk.alarm = 1;
      const ringing = actor.ring(1);
      await turns();
      Fennec.prototype.schemas = schemas;
      const b = query('put notes {n: 2} returning id');
      const c = query('get notes count');
      assert.deepEqual([await settledYet(a), await settledYet(b), await settledYet(c)], [false, false, false]);
      assert.equal(opened.length, before, 'another was opened while the first held a write');
      disk.held = false;
      disk.confirm();
      assert.deepEqual([(await a).text, (await b).text, (await c).status], ['[{"id":1}]', '[{"id":2}]', 200]);
      await ringing;
      assert.equal(opened.length, before + 1);
      assert.equal(opened[before - 1].closed, true);
      assert.deepEqual(await rows('get notes select id, n order id'), [{ id: 1, n: 1 }, { id: 2, n: 2 }]);
    });
  });
});

test('a request that stops the module is a 500, and nothing of it is kept', { skip }, async () => {
  await quietly(async () => {
    await over(Tenant, async ({ disk, query, rows, begun }) => {
      await begun(NOTES, 'put notes {n: 1}');
      // Beside it: one whose write is on its way, one drained behind it, and one after.
      disk.held = true;
      const a = query('put notes {n: 2}');
      const b = query('put notes {n: 3}');
      trap.next = 'fennec_request';
      const c = query('put notes {n: 4}');
      const d = query('put notes {n: 5}');
      await turns();
      disk.held = false;
      disk.confirm();
      const [ra, rb, rc, rd] = await Promise.all([a, b, c, d]);
      assert.equal(ra.status, 500, 'the trap is the first to run');
      assert.deepEqual([ra.json.outcome, ra.headers['retry-after']], [undefined, undefined]);
      assert.match(ra.json.error, /^the request stopped the database's module, and nothing of it was kept \(the module stopped \(unreachable\)/);
      assert.deepEqual([rb.status, rc.status, rd.status], [200, 200, 200]);
      assert.deepEqual((await rows('get notes select n order n')).map((r) => r.n), [1, 3, 4, 5]);
    });
  });
});

test('writes waiting behind a flush the stopped module cannot give are a 503', { skip }, async () => {
  await quietly(async () => {
    await over(Tenant, async ({ disk, query, rows, begun }) => {
      await begun(NOTES);
      disk.held = true;
      const a = query('put notes {n: 1}');
      await turns();
      const b = query('put notes {n: 2}');
      await turns();
      trap.next = 'fennec_request';
      const c = query('get notes');
      await turns();
      disk.held = false;
      disk.confirm();
      const got = await Promise.all([a, b, c]);
      // The first was handed to the storage before the trap, the second was not.
      assert.deepEqual(got.map((r) => r.status), [200, 503, 500], got.map((r) => r.text).join());
      assert.equal(got[1].headers['retry-after'], '1');
      assert.deepEqual(await rows('get notes select n'), [{ n: 1 }]);
    });
  });
});

test('a trap as a write is handed over keeps nothing of it', { skip }, async () => {
  await quietly(async () => {
    await over(Tenant, async ({ query, rows, begun }) => {
      await begun(NOTES);
      trap.next = 'fennec_drain';
      const r = await query('put notes {n: 1}');
      assert.deepEqual([r.status, r.json.outcome, r.headers['retry-after']], [503, undefined, '1'], r.text);
      assert.deepEqual(await rows('get notes'), []);
    });
  });
});

test('a database that cannot be opened is a 503, one its module refuses a 500, and neither resets the object', { skip }, async () => {
  await over(Tenant, async ({ actor, disk, ask, query, begun }) => {
    await begun(NOTES);
    actor.reset(new Error('evicted'));
    const lines = await quietly(async () => {
      actor.faults.read = 1;
      const [a, b] = await Promise.all([query('get notes'), query('put notes {n: 1}')]);
      for (const r of [a, b]) {
        assert.deepEqual([r.status, r.headers['retry-after']], [503, '1'], r.text);
        assert.match(r.json.error, /^the database did not open: the storage could not be read$/);
      }
      assert.equal(actor.made, 2, 'reset');
      assert.equal((await query('get notes')).status, 200);
      // What is stored is no database: the same however often it is asked.
      actor.reset(new Error('evicted'));
      const [table] = disk.tables().filter((t) => /fennec/.test(t));
      disk.db.exec(`UPDATE "${table}" SET ${disk.db.prepare(`SELECT name FROM pragma_table_info('${table}') WHERE type = 'BLOB'`).get().name} = x'00112233445566778899'`);
      const r = await ask('/_health');
      assert.deepEqual([r.status, r.headers['retry-after']], [500, undefined], r.text);
    });
    assert.ok(lines.some((l) => /the database did not open/.test(l)));
  });
});

test('a client that goes away leaves its write whole and the database free', { skip }, async () => {
  await over(Tenant, async ({ actor, disk, rows, begun }) => {
    await begun(NOTES);
    disk.held = true;
    // Its answer is waited for by nobody: the runtime drops the call, and
    // what `waitUntil` was handed is what is seen to its end.
    const waits = actor.live.waits.length;
    actor.live.object.fetch(new Request('https://fennec/query', { method: 'POST', body: '{"query":"put notes {n: 1}"}' })).catch(() => {});
    assert.equal(actor.live.waits.length, waits + 1);
    await turns();
    disk.held = false;
    disk.confirm();
    await actor.live.waits[waits];
    assert.deepEqual(await rows('get notes select n'), [{ n: 1 }]);
    // One whose body never came whole ran nothing, and held nothing.
    const cut = new ReadableStream({
      start(c) {
        c.enqueue(new TextEncoder().encode('{"query":"put notes'));
      },
      pull(c) {
        c.error(new Error('the client went away'));
      },
    });
    const r = await actor.live.object.fetch(new Request('https://fennec/query', { method: 'POST', body: cut, duplex: 'half' }));
    assert.equal(r.status, 400);
    assert.deepEqual(await rows('get notes count'), [{ count: 1 }]);
  });
});

test('the alarm deletes what expired, and an object with nothing due sets none', { skip }, async () => {
  const clock = new Clock();
  clock.install();
  try {
    await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
      await begun(NOTES, 'put notes {n: 1}');
      await turns();
      assert.equal(disk.alarm, null, 'an alarm with nothing due');
      const ago = (hours) => new Date(clock.now - hours * 3600_000).toISOString();
      await begun('create collection seen (at timestamp @ttl(1h))');
      assert.equal((await query('put seen [{at: $1}, {at: $2}]', [ago(2), ago(0)])).status, 200);
      await turns();
      assert.ok(disk.alarm > clock.now && disk.alarm <= clock.now + 60_000, `${disk.alarm - clock.now} ms`);
      // Rung at its time: the row past its hour goes, and the next alarm is
      // for the other's.
      clock.now = disk.alarm;
      const rows0 = disk.rows;
      assert.equal(await actor.ring(clock.now), true);
      assert.ok(disk.rows > rows0, 'nothing was stored of the sweep');
      assert.ok(disk.alarm > clock.now + 50 * 60_000, `${disk.alarm - clock.now} ms`);
      assert.deepEqual(await rows('get seen count'), [{ count: 1 }]);
      // Its handler throws where the storage took nothing, for Cloudflare to
      // try again, over the database as it was stored.
      await quietly(async () => {
        const made = opened.length;
        assert.equal((await query('put seen {at: $1}', [ago(3)])).status, 200);
        actor.faults.commit = 1;
        await assert.rejects(actor.call((o) => o.alarm()), /took nothing/);
        await actor.call((o) => o.alarm());
        assert.equal(opened.length, made + 1);
      });
      assert.deepEqual(await rows('get seen count'), [{ count: 1 }]);
    });
  } finally {
    clock.restore();
  }
});

test("a class's own method uses the database as a request does, and what it wrote is stored", { skip }, async () => {
  class Own extends Tenant {
    add(n) {
      return this.use(async (db) => {
        db.run('put notes {n: $1}', [n]);
        await turns(2);
        return db.rows('get notes count')[0].count;
      });
    }
    half() {
      return this.use((db) => {
        db.run('put notes {n: 9}');
        throw new Error('after a write');
      });
    }
  }
  await over(Own, async ({ actor, disk, query, rows, begun }) => {
    await begun(NOTES);
    disk.held = true;
    const add = actor.live.object.add(1);
    const beside = actor.live.object.fetch(new Request('https://fennec/query', { method: 'POST', body: '{"query":"put notes {n: 2}"}' }));
    assert.equal(await settledYet(add), false, 'resolved before it was stored');
    disk.held = false;
    disk.confirm();
    assert.deepEqual([await add, (await beside).status], [2, 200]);
    await assert.rejects(actor.call((o) => o.half()), /after a write/);
    actor.reset(new Error('evicted'));
    assert.deepEqual((await rows('get notes select n order n')).map((r) => r.n), [1, 2, 9]);
    // One whose write was not stored says so, and the next opens again.
    await quietly(async () => {
      actor.faults.commit = 1;
      await assert.rejects(actor.call((o) => o.add(3)), /took nothing/);
      trap.next = 'fennec_drain';
      await assert.rejects(actor.call((o) => o.add(3)), /the module stopped/);
    });
    assert.equal((await query('get notes count')).text, '[{"count":3}]');
  });
});
