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
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Actor, Clock, Disk, namespace } from './actors.js';
import { binaries, request, start } from './entry/cluster.mjs';
import { hooked } from './runtime.mjs';

const wasm = await readFile(new URL('./fennec.wasm', import.meta.url)).catch(() => null);
const sqlite = await import('node:sqlite').catch(() => null);
const skip = !wasm
  ? 'no integrations/cloudflare/fennec.wasm (make wasm-object)'
  : !sqlite
    ? 'no node:sqlite'
    : !hooked && 'no module.registerHooks';
// CI builds the module and runs a Node with both: skipped there, these would
// pass unrun.
if (skip && process.env.CI) throw new Error(`object.test.js cannot run: ${skip}`);

let FennecObject;
let Fennec;
/** The databases opened, and whether each was closed. */
const opened = [];
/**
 * The export whose next call traps, once it ran or `before` it does; how many
 * images the module is to have no room for (`refuse`); and the exports called
 * so far, in the order they first were.
 */
const trap = { next: null, before: false, refuse: 0, called: new Set() };
if (!skip) {
  ({ Fennec } = await import('../../web/fennec.js'));
  ({ FennecObject } = await import('./object.js'));

  const instantiate = WebAssembly.instantiate;
  WebAssembly.instantiate = async (...args) => {
    const out = await instantiate(...args);
    const x = (out instanceof WebAssembly.Instance ? out : out.instance).exports;
    const exports = { ...x };
    const stop = () => {
      Object.assign(trap, { next: null, before: false });
      throw new WebAssembly.RuntimeError('unreachable');
    };
    for (const [name, f] of Object.entries(x)) {
      if (typeof f !== 'function') continue;
      const run = (...a) => {
        trap.called.add(name);
        if (trap.next === name && trap.before) stop();
        // As the module says it has no room for one, its database standing.
        const r = name === 'fennec_snapshot_chunks' && trap.refuse > 0 && trap.refuse-- ? -1 : f(...a);
        return trap.next === name ? stop() : r;
      };
      exports[name] = Object.defineProperty(run, 'length', { value: f.length });
    }
    // `Fennec.open` takes an instance as its maker made it.
    return Object.create(WebAssembly.Instance.prototype, { exports: { value: exports } });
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
    Object.assign(trap, { next: null, before: false, refuse: 0 });
    disk.db.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

class Tenant extends (FennecObject ?? class {}) {}

/** A bucket holding, as `copy`, the database `texts` make. */
async function copied(...texts) {
  const { Bucket } = await import('./fakes.js');
  const { open } = await import('./module.js');
  const db = await open(wasm, { memory: 64 << 20 });
  for (const text of texts) db.run(text);
  const bucket = new Bucket();
  await bucket.put('copy', db.snapshot());
  db.close();
  return bucket;
}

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
    assert.deepEqual([refused.status, refused.text, refused.headers['x-fennecdb-version']], [404, '{"error":"not found: collection `nowhere`"}', undefined]);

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

const SERVER = binaries().server;
const noServer = skip || (!existsSync(SERVER) && 'no debug fennec-server (cargo build -p fennec-server)');
if (noServer && process.env.CI) throw new Error(`object.test.js cannot run: ${noServer}`);

test('through the Worker, every status, body and header is the one fennec-server answers', { skip: noServer }, async () => {
  const { front } = await import('./front.js');
  const PAGE = 'https://app.example';
  const token = 't'.repeat(40);
  const server = await start(SERVER, ['--http', '127.0.0.1:0', '--http-token', token, '--http-cors', PAGE, '--auth-delay', '0']);
  try {
    await over(Tenant, async ({ actor }) => {
      const app = front({ object: 'TENANT', token: () => token, origins: [PAGE] });
      const env = { TENANT: namespace(() => actor) };
      // What a connection says and not an answer; what only a server has a
      // use for: the history of a change, whose replicas an object has none
      // of, and a read's tag.
      const apart = new Set(['connection', 'date', 'transfer-encoding', 'content-length', 'keep-alive', 'fennec-history', 'etag']);
      const ask = async (method, path, body, headers = {}) => {
        const all = { authorization: `Bearer ${token}`, 'x-request-id': 'the-same', 'accept-encoding': 'identity', ...headers };
        for (const k of Object.keys(all)) if (all[k] === null) delete all[k];
        const want = await request(`${server.url}${path}`, { method, headers: all, body });
        const got = await app.fetch(new Request(`https://db.example/t/acme${path}`, { method, headers: all, body }), env);
        // A server has one origin, named on every answer; the Worker a list,
        // of which it names the one that asks.
        const cors = headers.origin === PAGE ? () => false : (k) => k.startsWith('access-control-');
        // The type of a preflight's answer, which has no body, is of nothing.
        const typed = (k) => k !== 'content-type' || want.status !== 204;
        const named = (list) => Object.fromEntries([...list].filter(([k]) => !apart.has(k) && !cors(k) && typed(k)).sort(([a], [b]) => (a < b ? -1 : 1)));
        const said = `${method} ${path} ${body ?? ''} ${JSON.stringify(headers)}`;
        const text = await got.text();
        assert.deepEqual([got.status, text], [want.status, want.text], said);
        assert.deepEqual(named(got.headers), named(want.raw), said);
        if (headers.origin !== PAGE) assert.equal(got.headers.get('access-control-allow-origin'), null, said);
        return { status: got.status, text };
      };
      const q = (query, params, headers) => ask('POST', '/query', JSON.stringify({ query, params }), headers);

      await q('create collection notes (owner text @hash, body text, n int, code text @unique)');
      await q('create collection notes (n int)');
      await q("put notes [{owner: 'alice', n: 1, code: 'a'}, {owner: 'bob', n: 2, code: 'b'}]");
      await q("insert notes {code: 'a'}");
      await q('insert notes {n: $1} returning id, n', ['x']);
      await q('insert notes {n: $1} returning id, n', [3]);
      await q("set notes {n: 9} where owner = 'nobody' require 1 else 'no such owner'");
      await q("set notes {n: 9} where owner = 'nobody' require 1");
      await q('get notes');
      await q('get notes where n = $1 limit 1', [2]);
      await q('get notes limit 0 facet owner');
      await q('get nowhere');
      await q('get notes where nope = 1');
      await q('nonsense');
      await q('get notes; del notes');
      await q('put _own {a: 1}');
      await q('collections');
      for (const body of ['', '{', '[]', 'null', '{"params":[]}', '{"query":1}', '{"query":"get notes","query":"del notes"}', '{"sql":"get notes count"}', '{"query":"put notes {n: 9007199254740993} returning n"}']) {
        await ask('POST', '/query', body);
      }
      await ask('POST', '/query', Buffer.from([0x7b, 0xff, 0x7d]));
      // Keys: kept, replayed, another request's, of a read, and none at all.
      const key = { 'idempotency-key': 'k1' };
      await q('put notes {n: 5}', undefined, key);
      await q('put notes {n: 5}', undefined, key);
      await q('put notes {n: 6}', undefined, key);
      await q('get notes count', undefined, key);
      await q('put notes {n: 7}', undefined, { 'idempotency-key': 'x'.repeat(256) });
      await q('compact', undefined, key);
      // Conditions no statement is held to.
      await q('put notes {n: 8}', undefined, { 'if-match': '"1"' });
      await q('get notes', undefined, { 'if-match': '*' });
      await q('put notes {n: 8}', undefined, { 'if-none-match': '*' });
      await q('get notes', undefined, { 'if-none-match': '"0"' });
      // Statements by name.
      await q('create statement of($o text) as get notes select id, n where owner = $o order by id');
      await q('create statement add($o text) as insert notes {owner: $o} returning id');
      await q('call of $1', [{ o: 'alice' }], { 'if-none-match': '"0"' });
      await q('call add $1', [{ o: 'alice' }]);
      await q('call add $1', [{ o: 'alice' }], { 'if-none-match': '"0"' });
      await q('call add $1', [{ p: 'alice' }]);
      await q('call nothing');
      // Batches: made, stopped, of reads, of nothing.
      const batch = (lines, headers) => ask('POST', '/batch', lines.map((l) => (typeof l === 'string' ? l : JSON.stringify(l))).join('\n'), headers);
      await batch([{ query: 'put notes {n: 10}' }, { query: 'get notes count' }]);
      await batch([{ query: 'put notes {n: 11}' }, { query: 'put nowhere {n: 1}' }]);
      await batch([{ query: 'put notes {n: 11}' }, { query: "set notes {n: 1} where n = 77 require 1 else 'none'" }]);
      await batch([{ query: 'get notes count' }, { query: 'collections' }]);
      await batch([{ query: 'put notes {n: 12}' }], { 'idempotency-key': 'b1' });
      await batch([{ query: 'put notes {n: 12}' }], { 'idempotency-key': 'b1' });
      await batch([{ query: 'put notes {n: 12}' }], { 'if-none-match': '*' });
      await batch(['']);
      await batch(['{"query":"get notes"', 'x']);
      // The schema, read, planned, followed and applied.
      await ask('GET', '/_schema');
      await ask('GET', '/_schema?as=fennecql');
      await ask('HEAD', '/_schema');
      const code = (type) => JSON.stringify({ format: 1, collections: [{ name: 'tasks', fields: [{ name: 'title', type }] }] });
      for (const path of ['/_schema/plan', '/_schema/plan?mode=follow', '/_schema/apply', '/_schema/apply', '/_schema/plan?mode=follow']) await ask('POST', path, code('text'));
      await ask('POST', '/_schema/apply', code('int'));
      await ask('POST', '/_schema/apply', JSON.stringify({ format: 1, collections: [{ name: '_own', fields: [] }] }));
      for (const body of ['', 'nonsense', '{}', '{"format":9,"collections":[]}']) for (const path of ['/_schema/plan', '/_schema/plan?mode=follow', '/_schema/apply']) await ask('POST', path, body);
      await ask('POST', '/_schema/apply', code('text'), { 'if-match': '"1"' });
      await ask('DELETE', '/_schema');
      // A query string no path reads: a condition its sender believes was read.
      for (const path of ['/query?dry_run=true', '/batch?require=1']) await ask('POST', path, '{"query":"del notes"}');
      for (const s of ['?dry_run=1', '?mode=follow']) await ask('POST', `/_schema/apply${s}`, code('text'));
      for (const s of ['?mod=follow', '?mode=folow', '?mode', '?mode=follow&mode=follow', '?mode=x&mode=follow', '?mode=follow&x=1']) await ask('POST', `/_schema/plan${s}`, code('text'));
      for (const s of ['?as=sql', '?for=fennecql', '?as=fennecql&as=json']) await ask('GET', `/_schema${s}`);
      await q('get notes count');
      // Who asks, and from where.
      for (const authorization of [null, '', 'Bearer', 'Bearer nobody', `bearer ${token}`, `Bearer  ${token}`, 'Basic dDp0', token]) await ask('POST', '/query', '{"query":"get notes"}', { authorization });
      await q('get notes count', undefined, { origin: PAGE });
      await q('get nowhere', undefined, { origin: PAGE });
      await ask('POST', '/query', '{}', { origin: PAGE, authorization: null });
      const asks = { 'access-control-request-method': 'POST', 'access-control-request-headers': 'authorization', authorization: null };
      await ask('OPTIONS', '/query', undefined, { origin: PAGE, ...asks });
      const other = await q('get notes count', undefined, { origin: 'https://elsewhere.example' });
      assert.equal(other.status, 200);
    });
  } finally {
    await server.stop();
  }
});

test('a path or a method an object does not answer is refused in words', { skip }, async () => {
  await over(Tenant, async ({ ask, post }) => {
    for (const [method, path] of [['GET', '/'], ['GET', '/notes'], ['GET', '/notes/1'], ['POST', '/notes'], ['PATCH', '/notes/1'], ['POST', '/_call/my_notes'], ['GET', '/_changes'], ['POST', '/mcp']]) {
      const r = await ask(path, { method, ...(method === 'GET' ? {} : { body: '{}' }) });
      assert.equal(r.status, 501, path);
      assert.match(r.json.error, /is a fennec-server's: an object answers \/query, \/batch, /);
    }
    assert.match((await ask('/notes/changes?select=id')).json.error, / A live query over an object asks again, and each asking is a request: live\(query, cb, \{ poll: 30000 \}\)\.$/);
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
      ['{"query":"get notes","sql":"call my_notes $1","params":[{}]}', 400],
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
    // The limit of its class: an object has no flag, which a server names here.
    assert.match(wide.json.error, /^the answer passed 2000 bytes, this object's ceiling \(limits\.answer\): refused rather than cut\. Ask for it in pages/);
    // A read and a delete go on past the data's limit, and a write once there is room.
    assert.equal((await rows('get notes count'))[0].count, 9);
    assert.equal((await query('del notes where n < 5')).text, '{"affected":5}');
    assert.equal((await query('put notes {n: 1}')).status, 200);
    for (let i = 0; i < 3; i++) assert.equal((await query('put notes $1', [Array.from({ length: 25 }, (_, n) => ({ n: 100 + n }))])).status, 200);
    const many = await query('get notes where n = 7 and body = null');
    assert.equal(many.status, 400, many.text);
    assert.match(many.json.error, /^a request examines at most 50 rows \(limits\.rows\), and this one reached for more: index what it filters/);
  });
  // What the Worker in front tells of a class that sets nothing (front.test.js).
  await over(Tenant, async ({ post }) => {
    const past = await post('/query', ' '.repeat(1_000_001), { 'content-length': '1000001' });
    assert.deepEqual([past.status, past.json.error], [413, 'the body is 1000001 bytes, the ceiling is 1000000']);
  });
});

// The page tells the two ends apart by this alone: a server has no name for a
// module's memory, and a name is for good.
test("a 507 names its quota where a limit refused it, and none where the module's memory did", { skip }, async () => {
  const full = (r, quota, words) => {
    assert.deepEqual([r.status, r.json.quota, r.headers['fennec-quota']], [507, quota, quota], r.text);
    assert.match(r.json.error, words);
  };
  const row = (n) => ({ query: 'insert t {s: $1}', params: ['x'.repeat(n)] });
  const lines = (...all) => all.map((l) => JSON.stringify(l)).join('\n');
  const collections = (n) => ({ format: 1, collections: Array.from({ length: n }, (_, i) => ({ name: `c${i}`, fields: [{ name: 'a', type: 'int' }] })) });

  // `data`, however the write comes.
  const past = /the write would take the database past its limit of 20000 bytes: delete rows, or raise the limit$/;
  await over(class extends FennecObject { static limits = { data: 20_000 }; }, async ({ post, begun }) => {
    await begun('create collection t (a int, s text)');
    let r;
    for (let i = 0; i < 30 && r?.status !== 507; i++) r = await post('/query', row(1000));
    full(r, 'bytes', past);
    full(await post('/batch', lines({ query: 'get t count' }, row(3000))), 'bytes', past);
    full(await post('/query', row(3000), { 'idempotency-key': 'k' }), 'bytes', past);
    full(await post('/_schema/apply', collections(30)), 'bytes', past);
    await begun('del t limit 5');
    assert.equal((await post('/query', row(1000))).status, 200);
  });

  // The kept keys, a quarter of it beside it: the token's half, one user's part
  // of the users' half, and all of that half.
  await over(class extends FennecObject {}, async ({ post, begun }) => {
    await begun('create collection t (a int, s text)', 'insert t {s: "one"}', 'create statement wide($s text) public as set t {s: $s} where id = 1 returning s');
    const keys = async (words, send) => {
      let r;
      for (let i = 0; i < 100 && r?.status !== 507; i++) r = await send({ 'idempotency-key': `k${i}` }, i);
      full(r, 'bytes', words);
      // As the page says of these: without a key the same write is made.
      assert.equal((await send({}, 0)).status, 200);
    };
    // Each kept with its answer, 50 KB of it.
    const s = 'y'.repeat(50_000);
    const call = { query: 'call wide $1', params: [{ s }] };
    const by = (sub, key) => post('/query', call, { ...key, 'fennec-claims': JSON.stringify({ sub }) });
    await keys(/^the database's own token keeps 1250000 bytes of Idempotency-Keys, .*: send the write without a key, or raise the limit$/, (key) => post('/query', call, key));
    await keys(/^one caller keeps 125000 bytes of Idempotency-Keys, /, (key) => by('greedy', key));
    await keys(/^callers with claims keep 1250000 bytes of Idempotency-Keys, /, (key, i) => by(`u${i}`, key));
  });

  // The memory, which no quota is: 24 MiB of it, and nothing else said.
  const memory = /^the module's memory, \d+ MiB, has no room for /;
  await over(class extends FennecObject { static limits = { memory: 24 << 20, data: undefined, body: undefined }; }, async ({ actor, post, rows, begun }) => {
    await begun('create collection t (a int, s text)');
    for (const n of [1_000_000, 100_000]) {
      let r;
      // As many as it could hold: how much a refused row of 1 MB leaves for
      // smaller ones goes by where the module's memory last grew.
      for (let i = 0; i < (24 << 20) / n && r?.status !== 507; i++) r = await post('/query', row(n));
      full(r, undefined, memory);
    }
    full(await post('/batch', lines({ query: 'get t count' }, row(1_000_000))), undefined, memory);
    full(await post('/query', row(1_000_000), { 'idempotency-key': 'k' }), undefined, memory);
    full(await post('/query', row(12_000_000)), undefined, /^the module's memory has no room for the request: /);
    full(await post('/batch', lines(...Array(6).fill({ query: 'get t' }))), undefined, /^the module's memory, \d+ MiB, .*: ask for less of it$/);
    full(await post('/_schema/apply', collections(12_000)), undefined, memory);
    assert.equal((await rows('get t select a limit 1')).length, 1, 'less of it is read');
    // The room of the rows deleted is back once the object opened again.
    await begun('del t limit 2');
    actor.reset(new Error('evicted'));
    assert.equal((await post('/query', row(100_000))).status, 200);
  });
});

// Each list such a request is read into doubles past the module's reserve at
// some thousands of entries, and stopped the module where it had not been
// refused before, which how full the memory was decided.
test("a schema or a text past the module's memory is refused in words, however full it was", { skip }, async () => {
  const named = (n, f) => Array.from({ length: n }, (_, i) => f(i));
  const field = (i) => ({ name: `f${i}`, type: 'int' });
  const asked = [
    ['/_schema/apply', { format: 1, collections: named(12_000, (i) => ({ name: `c${i}`, fields: [field(0)] })) }],
    ['/_schema/apply', { format: 1, collections: [{ name: 'c', fields: named(40_000, field) }] }],
    ['/query', { query: named(12_000, (i) => `create collection c${i} (a int, b text)`).join('; ') }],
  ];
  for (const rows of [2, 5, 7]) {
    for (const [path, body] of asked) {
      await over(class extends FennecObject { static limits = { memory: 24 << 20, data: undefined, body: undefined }; }, async ({ post, query, begun }) => {
        await begun('create collection t (s text)');
        for (let i = 0; i < rows; i++) assert.equal((await query('insert t {s: $1}', ['x'.repeat(1_000_000)])).status, 200);
        const r = await post(path, body);
        assert.equal(r.status, 507, `${path} over ${rows} rows: ${r.text.slice(0, 200)}`);
        assert.match(r.json.error, /^the module's memory, \d+ MiB, has no room for /);
        assert.deepEqual((await query('get t count')).json, [{ count: rows }]);
      });
    }
  }
});

test('limits that say nothing sensible are refused in words, and no database is opened', { skip }, async () => {
  for (const [limits, why] of [
    [{ date: 1 }, 'limits: there is no `date`: memory, data, answer, body, rows'],
    [{ data: 0 }, 'limits.data is a whole number from 1, or undefined for none, not 0'],
    [{ data: '10' }, 'limits.data is a whole number from 1, or undefined for none, not 10'],
    [{ rows: 1.5 }, 'limits.rows is a whole number from 1, or undefined for none, not 1.5'],
    [{ memory: 1 }, /^the database did not open: memory is a whole number of bytes from \d+ to 4294967296, not 1$/],
  ]) {
    class Wrong extends Tenant {
      static limits = limits;
    }
    await over(Wrong, async ({ query }) => {
      await quietly(async () => {
        const r = await query('get notes');
        assert.deepEqual([r.status, r.headers['retry-after']], [500, undefined]);
        if (typeof why === 'string') assert.equal(r.json.error, why);
        else assert.match(r.json.error, why);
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
        assert.match(r.json.error, /could not store what it holds \(the storage took nothing\), and nothing of this request was kept/);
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

// As a Worker asks over the binding, with no `front` to say anything for the
// object: what it says itself is what the client goes by.
test('the official client sends a write again that a 503 says was not kept, and hears of one that may be', { skip }, async () => {
  const { connect } = await import('../../web/client.js');
  await quietly(() => over(Tenant, async ({ actor, rows, begun }) => {
    await begun(NOTES);
    const answered = [];
    const db = connect('https://fennec', {
      fetch: async (url, init) => {
        const res = await actor.call((o) => o.fetch(new Request(url, init)));
        answered.push(res.status);
        return res;
      },
    });
    actor.faults.commit = 1;
    await db.run('put notes {n: 1}');
    actor.faults.sync = 1;
    await assert.rejects(db.run('put notes {n: 2}'), (e) => e.status === 500 && e.outcome === 'unknown');
    assert.deepEqual(answered, [503, 200, 500]);
    assert.deepEqual(await rows('get notes select n order n'), [{ n: 1 }, { n: 2 }]);
  }));
});

test('a write into a database taken in from a copy is unknown past its commit as any other', { skip }, async () => {
  const { takeFrom } = await import('./index.js');
  const bucket = await copied('create collection notes (n int)', 'put notes [{n: 1}, {n: 2}]');
  class Taking extends Tenant {
    // The storage a class of the app's has to hand over.
    take = () => this.use((db) => takeFrom(db, this.ctx.storage, bucket, 'copy'));
    add = (n) => this.use((db) => db.run('put notes {n: $1}', [n]));
  }
  await over(Taking, async ({ actor, query, rows }) => {
    assert.equal(await actor.call((o) => o.take()), true);
    await quietly(async () => {
      actor.faults.sync = 1;
      const r = await query('insert notes {n: 3}');
      assert.deepEqual([r.status, r.json.outcome], [500, 'unknown'], r.text);
      assert.deepEqual(await rows('get notes where n = 3 count'), [{ count: 1 }]);
      // And to who calls `use`: past the commit, and before it.
      actor.faults.sync = 1;
      await assert.rejects(actor.call((o) => o.add(4)), (e) => e.outcome === 'unknown');
      actor.faults.commit = 1;
      await assert.rejects(actor.call((o) => o.add(5)), (e) => e.outcome === undefined);
    });
    assert.deepEqual((await rows('get notes select n order n')).map((r) => r.n), [1, 2, 3, 4]);
  });
});

test('a module that stops as an image is made keeps nothing of the write that asked for it', { skip }, async () => {
  for (const [next, before] of [['fennec_snapshot_chunks', true], ['fennec_snapshot_chunks', false], ['fennec_snapshot_chunk', true]]) {
    await over(Tenant, async ({ begun, query, rows }) => {
      await begun(NOTES);
      await quietly(async () => {
        let last;
        let n = 0;
        while (last?.status !== 503) {
          assert.ok(++n < 40, 'no image');
          Object.assign(trap, { next, before });
          last = await query('put notes {n: $1, body: $2}', [n, 'x'.repeat(9000)]);
        }
        assert.match(last.json.error, /nothing of this request was kept/);
        assert.deepEqual(await rows('get notes where n = $1 count', [n]), [{ count: 0 }], next);
        assert.equal((await query('put notes {n: $1}', [n])).status, 200);
        assert.deepEqual(await rows('get notes count'), [{ count: n }], next);
      });
    });
  }
});

test('a poll may begin with a comment', { skip }, async () => {
  await over(Tenant, async ({ begun, query }) => {
    await begun(NOTES, 'create statement every() as get notes select id');
    const polled = (text, params) => query(text, params, { 'if-none-match': '"0"' });
    for (const text of ['-- the rows\nget notes count', '# the rows\n  get notes count', '-- its name\ncall every']) assert.equal((await polled(text)).status, 200, text);
    for (const text of ['-- get notes\nput notes {n: 1}', '-- all\ncreate collection t (n int)']) assert.equal((await polled(text)).status, 400, text);
    assert.equal((await query('get notes count')).text, '[{"count":0}]');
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
      // A write on its way to being durable, and one waiting behind it, hold
      // the database an alarm lets go of.
      disk.held = true;
      const a = query('put notes {n: 1} returning id');
      await turns();
      const behind = query('put notes {n: 2} returning id');
      await turns();
      const schemas = Fennec.prototype.schemas;
      Fennec.prototype.schemas = () => {
        throw new Error('a sweep that failed');
      };
      disk.alarm = 1;
      const ringing = actor.ring(1);
      await turns();
      Fennec.prototype.schemas = schemas;
      const b = query('put notes {n: 3} returning id');
      const c = query('get notes count');
      for (const waits of [a, behind, b, c]) assert.equal(await settledYet(waits), false);
      assert.equal(opened.length, before, 'another was opened while the first held a write');
      disk.held = false;
      disk.confirm();
      // Neither of the first's is refused: it is let go of once they are stored.
      assert.deepEqual([(await a).text, (await behind).text, (await b).text, (await c).status], ['[{"id":1}]', '[{"id":2}]', '[{"id":3}]', 200]);
      await ringing;
      assert.equal(opened.length, before + 1);
      assert.equal(opened[before - 1].closed, true);
      assert.deepEqual(await rows('get notes select id, n order id'), [{ id: 1, n: 1 }, { id: 2, n: 2 }, { id: 3, n: 3 }]);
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

// An index is told as its declaration reads. Read to its closing bracket, a
// `@ttl` that takes an option after its duration one day would be one the alarm
// knows nothing of: none set, its rows never deleted.
test('a @ttl told with an option after its duration sets the alarm, and its rows are deleted', { skip }, async () => {
  const clock = new Clock();
  clock.install();
  const { schemas } = Fennec.prototype;
  let told = 0;
  Fennec.prototype.schemas = function () {
    const named = (f) => (f.index === 'ttl(1h)' ? (told++, { ...f, index: 'ttl(1h, x=1)' }) : f);
    return schemas.call(this).map((c) => ({ ...c, fields: c.fields.map(named) }));
  };
  try {
    await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
      const ago = (hours) => new Date(clock.now - hours * 3600_000).toISOString();
      await begun('create collection seen (at timestamp @ttl(1h))');
      assert.equal((await query('put seen [{at: $1}, {at: $2}]', [ago(2), ago(0)])).status, 200);
      await turns();
      assert.ok(told > 0, 'the schemas were not asked');
      assert.ok(disk.alarm > clock.now && disk.alarm <= clock.now + 60_000, `${disk.alarm && disk.alarm - clock.now} ms`);
      const { rows: stored } = disk;
      clock.now = disk.alarm;
      assert.equal(await actor.ring(clock.now), true);
      assert.ok(disk.rows > stored, 'nothing was stored of the sweep');
      assert.ok(disk.alarm > clock.now + 50 * 60_000, `${disk.alarm && disk.alarm - clock.now} ms`);
      assert.deepEqual(await rows('get seen count'), [{ count: 1 }]);
    });
  } finally {
    Fennec.prototype.schemas = schemas;
    clock.restore();
  }
});

test('an alarm that could not be set is set by the next request, or by the first of the database opened next', { skip }, async () => {
  const clock = new Clock();
  clock.install();
  try {
    await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
      const ago = (hours) => new Date(clock.now - hours * 3600_000).toISOString();
      await begun('create collection seen (at timestamp @ttl(1h))');
      const { setAlarm } = disk;
      const refused = () => {
        disk.setAlarm = async () => {
          throw new Error('no alarm now');
        };
      };
      // Not set: the write stands, and a read sees to it.
      refused();
      await quietly(async () => {
        assert.equal((await query('put seen {at: $1}', [ago(2)])).status, 200);
        await turns();
      });
      disk.setAlarm = setAlarm;
      assert.equal(disk.alarm, null);
      await rows('get seen count');
      await turns();
      assert.ok(disk.alarm > clock.now, 'no alarm by the read after');
      // Lost with its object: the first read of the next sets it, once.
      disk.alarm = null;
      actor.reset(new Error('evicted'));
      const { alarms } = disk;
      for (let i = 0; i < 3; i++) await rows('get seen count');
      await turns();
      assert.ok(disk.alarm > clock.now, 'no alarm by the database opened next');
      assert.equal(disk.alarms, alarms + 1);
      // One that wakes the object is not set again beside what it does: the
      // row is swept, and nothing is due after.
      actor.reset(new Error('evicted'));
      clock.now = disk.alarm;
      assert.equal(await actor.ring(clock.now), true);
      await turns();
      assert.deepEqual([disk.alarm, disk.alarms], [null, alarms + 1]);
      assert.deepEqual(await rows('get seen count'), [{ count: 0 }]);
    });
  } finally {
    clock.restore();
  }
});

test('a module holding more dead records than it is worth is opened again by the alarm', { skip }, async () => {
  const clock = new Clock();
  clock.install();
  try {
    await over(Tenant, async ({ actor, disk, query, rows, begun }) => {
      await begun(NOTES, 'put notes {n: 1}');
      // Ten versions of one row of 900 kB: nine of them dead.
      for (let i = 0; i < 10; i++) assert.equal((await query('put notes {id: 1, n: 1, body: $1}', [String(i).repeat(900_000)])).status, 200);
      await turns();
      assert.ok(disk.alarm > clock.now, 'no alarm for it');
      const before = opened.length;
      clock.now = disk.alarm;
      // A write on its way as the alarm rings is answered, and kept.
      const [, write] = await Promise.all([actor.ring(clock.now), query('put notes {n: 2}')]);
      assert.equal(write.status, 200);
      await turns();
      assert.equal(opened[before - 1].closed, true);
      const got = await rows('get notes select id, n, len(body) as l order id');
      assert.deepEqual(got, [{ id: 1, n: 1, l: 900_000 }, { id: 2, n: 2, l: 0 }]);
      assert.equal(opened.length, before + 1);
    });
  } finally {
    clock.restore();
  }
});

// ------------------------------------------- a memory its database outgrew

/**
 * What `make(db)` leaves of a database of a larger memory, stored on `disk`,
 * every version of a record with it: no image is made after the first, of what
 * `texts`, statements or functions of it, make. Its bytes.
 */
async function outgrown(disk, texts, make) {
  const { open } = await import('./module.js');
  const { persist } = await import('./index.js');
  const db = await open(wasm, { memory: 128 << 20 });
  for (const text of texts) typeof text === 'string' ? db.run(text) : text(db);
  await persist(db, disk);
  const { snapshotChunks } = db;
  db.snapshotChunks = function* () {
    throw new Error('no image');
  };
  await make(db, () => persist(db, disk));
  db.snapshotChunks = snapshotChunks;
  db.close();
  return stored(disk);
}

/** The bytes of the database `disk` holds. */
const stored = (disk) => disk.db.prepare(`SELECT sum(length(data)) AS n FROM "${disk.tables().find((t) => /:[0-9]+$/.test(t))}"`).get().n;

class Small extends Tenant {
  static limits = { memory: 24 << 20, data: undefined };
}

test('a database that no longer opens in its memory is compacted in a larger one, and opens again', { skip }, async () => {
  await over(Small, async ({ actor, disk, query, rows }) => {
    const before = await outgrown(disk, ['create collection t (n int @hash, s text)'], async (db, keep) => {
      db.run('put t $1', [Array.from({ length: 4000 }, (_, n) => ({ n, s: 'a'.repeat(1000) }))]);
      await keep();
      for (const s of 'bcdef') {
        db.run('set t {s: $1}', [s.repeat(1000)]);
        await keep();
      }
    });
    assert.ok(before > 20_000_000, `${before} bytes`);
    const at = opened.length;
    const said = await quietly(async () => {
      assert.deepEqual(await rows('get t count'), [{ count: 4000 }]);
    });
    assert.equal(opened.length - at, 3, 'its own refused, the larger one, and its own');
    assert.equal(said.length, 1);
    assert.match(said[0], /^fennecdb: acme: the database had no room to open in the 24 MiB it is held to, and was opened in 112: compacted to 4\.\d MB, it opens in its own again$/);
    assert.ok(stored(disk) < 5_000_000);
    // As any other from here on: it takes writes, and the next opens it.
    assert.equal((await query('put t {n: 4000, s: $1}', ['g'])).status, 200);
    actor.reset(new Error('evicted'));
    assert.deepEqual(await quietly(async () => assert.deepEqual(await rows('get t where n >= 3999 select n, s order n'), [{ n: 3999, s: 'f'.repeat(1000) }, { n: 4000, s: 'g' }])), []);
    assert.equal(opened.length - at, 4);
  });
});

test('a database whose live rows its memory cannot hold goes on in a larger one, read and deleted from', { skip }, async () => {
  await over(Small, async ({ actor, disk, query, rows }) => {
    await outgrown(disk, ['create collection t (n int @hash, s text)', 'create collection u (n int)'], async (db, keep) => {
      for (let i = 0; i < 20; i++) db.run('put t $1', [Array.from({ length: 1000 }, (_, n) => ({ n: 1000 * i + n, s: 'a'.repeat(1000) }))]);
      await keep();
    });
    const again = async (fn) => {
      const at = opened.length;
      const said = await quietly(fn);
      return [opened.length - at, said.length, said.join()];
    };
    const [made, lines, said] = await again(async () => assert.deepEqual(await rows('get t count'), [{ count: 20_000 }]));
    assert.deepEqual([made, lines], [4, 1], said);
    assert.match(said, /compacted to 2\d\.\d MB, it goes on there$/);
    // What adds is refused as a memory's end is, and nothing else is.
    const add = await query('put u {n: 1}');
    assert.deepEqual([add.status, /memory/.test(add.json.error), add.json.quota], [507, true, undefined], add.text);
    assert.equal((await query('del t where n < 1000')).status, 200);
    assert.deepEqual(await rows('get t where n = 1000 select n'), [{ n: 1000 }]);
    // Opened again with what it was, it is not compacted once more.
    actor.reset(new Error('evicted'));
    await quietly(async () => assert.deepEqual(await rows('get t count'), [{ count: 19_000 }]));
    actor.reset(new Error('evicted'));
    const rowsWritten = disk.rows;
    const next = await again(async () => assert.deepEqual(await rows('get t count'), [{ count: 19_000 }]));
    assert.deepEqual(next.slice(0, 2), [1, 1], next[2]);
    assert.equal(disk.rows, rowsWritten, 'nothing stored to read it');
    // Its way back: deleted from, it opens in its own memory and takes writes.
    assert.equal((await query('del t where n >= 3000')).status, 200);
    actor.reset(new Error('evicted'));
    await quietly(async () => assert.deepEqual(await rows('get t count'), [{ count: 2000 }]));
    assert.equal((await query('put u {n: 1}')).status, 200);
  });
});

test('a compact that stops the module, or ends its event, is not begun again on the same bytes before an hour is over', { skip }, async () => {
  await over(Small, async ({ actor, disk, query, rows }) => {
    await outgrown(disk, ['create collection t (n int @hash, s text)'], async (db, keep) => {
      for (let i = 0; i < 6; i++) {
        db.run('put t $1', [Array.from({ length: 4000 }, (_, n) => ({ id: n + 1, n, s: 'abcdef'[i].repeat(1000) }))]);
        await keep();
      }
    });
    const count = async () => assert.deepEqual(await rows('get t count'), [{ count: 4000 }]);
    await quietly(async (lines) => {
      Object.assign(trap, { next: 'fennec_snapshot_chunks', before: true });
      await count();
      assert.equal(trap.next, null);
      assert.match(lines.at(-1), /: not compacted, it goes on there$/);
      actor.reset(new Error('evicted'));
      const at = opened.length;
      await count();
      assert.match(lines.at(-1), /: a compact of it did not end, and its alarm begins another$/);
      assert.equal(opened.length - at, 1);
      assert.equal((await query('put t {n: -1}')).status, 507);
      // Another write brings an image, all of it alive, and it opens as ever.
      assert.equal((await query('del t where n = 1')).status, 200);
      actor.reset(new Error('evicted'));
      const said = lines.length;
      assert.deepEqual(await rows('get t count'), [{ count: 3999 }]);
      assert.equal(lines.length, said, lines.at(-1));
    });
  });
});

/** On `disk`, 2 000 vectors of 768 dimensions in a graph with twice as many retired, an image their only record: a compact alone gives the room back. */
const wornDown = (disk) => {
  const next = dice(5).next;
  const fill = (db) => {
    for (let i = 0; i < 2000; i += 500) {
      const docs = Array.from({ length: 500 }, (_, j) => ({ id: i + j + 1, n: i + j, e: Array.from({ length: 768 }, () => Math.fround(next() - 0.5)) }));
      db.run('put t $1', [docs]);
    }
  };
  return outgrown(disk, ['create collection t (n int @hash, e vector<768> @hnsw(cosine, m=4, ef_construction=8))', fill, fill, fill], async () => {});
};

// A deploy, a neighbour that fills the isolate or the event's own time ends a
// compact as any await: the next opening began none on the same bytes, ever,
// and a database that compacts to a third of them took no write again.
test('a compact cut off is begun again an hour after, four times at most, and gives the writes back', { skip }, async (t) => {
  await over(Small, async ({ actor, disk, query, rows }) => {
    await wornDown(disk);
    let now = Date.now();
    t.mock.method(Date, 'now', () => now);
    const cut = () => Object.assign(trap, { next: 'fennec_snapshot_chunks', before: true });
    const refused = async () => assert.equal((await query('insert t {n: -1}')).status, 507);
    await quietly(async (lines) => {
      cut();
      await refused();
      assert.equal(trap.next, null);
      /** Opened again, it waits for its alarm; and the alarm begins the next. */
      const again = async () => {
        actor.reset(new Error('evicted'));
        await refused();
        assert.match(lines.at(-1), /: a compact of it did not end, and its alarm begins another$/);
        // An hour after the last was begun, whatever else the alarm rings for before.
        for (let rung = 0; now < before + 3_600_000; rung++) {
          assert.ok(disk.alarm !== null && disk.alarm <= before + 3_600_000 && rung < 5, `${rung}: ${disk.alarm - before} ms on`);
          now = Math.max(now, disk.alarm);
          if (now >= before + 3_600_000) break;
          await actor.ring(now);
        }
      };
      let before = now;
      const copy = disk.db.prepare('SELECT stored, tried, at FROM "fennec:short"').get();
      assert.deepEqual([copy.tried, copy.at], [1, now]);
      for (let tries = 2; tries <= 4; tries++) {
        await again();
        cut();
        await actor.ring(now);
        assert.equal(trap.next, null, `the ${tries}th was not begun`);
        before = now;
      }
      // Given up on: no alarm is set for a fifth, however late.
      actor.reset(new Error('evicted'));
      now += 86_400_000;
      await refused();
      assert.match(lines.at(-1), /: it goes on there$/);
      // As after the first, had the second gone well.
      disk.db.prepare('UPDATE "fennec:short" SET tried = 1').run();
      actor.reset(new Error('evicted'));
      assert.deepEqual(await rows('get t count'), [{ count: 2000 }]);
      assert.match(lines.at(-1), /compacted to \d+\.\d MB, it opens in its own again$/);
      assert.equal((await query('insert t {n: -1}')).status, 200);
    });
  });
});

test('a database whose image its memory has no room for is compacted in a larger one by its alarm', { skip }, async () => {
  await over(Small, async ({ actor, disk, query, rows, begun }) => {
    await begun('create collection t (n int @hash, s text)');
    assert.equal((await query('put t $1', [Array.from({ length: 900 }, (_, n) => ({ n, s: 'a'.repeat(1000) }))])).status, 200);
    // Written over to more than half the image, which the alarm then owes.
    assert.equal((await query('set t {s: $1} where n < 600', ['b'.repeat(1000)])).status, 200);
    const [before, at] = [stored(disk), opened.length];
    const said = await quietly(async () => {
      trap.refuse = 1;
      disk.alarm = Date.now();
      await actor.ring(Date.now());
    });
    assert.equal(trap.refuse, 0);
    assert.match(said.join(), /compacted to \d\.\d MB, it opens in its own again$/);
    assert.ok(stored(disk) < before);
    // In the alarm's own event, not in the next request's.
    assert.equal(opened.length - at, 2);
    assert.deepEqual(await rows('get t where s = $1 count', ['b'.repeat(1000)]), [{ count: 600 }]);
    assert.equal(opened.length - at, 2);
  });
});

test('a compact that would take the rest of an event is left to the alarm', { skip }, async () => {
  class Middling extends Tenant {
    static limits = { memory: 40 << 20, data: undefined };
  }
  await over(Middling, async ({ actor, disk, query, rows }) => {
    // 13 000 vectors in a graph with as many retired, its rows written over
    // since: linked by the opening refused, by the larger and by the compact,
    // some 21 s on Cloudflare by the object's reckoning.
    const n = 13_000;
    const fill = (at) => (db) => {
      for (let i = 0; i < n; i += 1000) db.run('put t $1', [Array.from({ length: 1000 }, (_, j) => ({ id: i + j + 1, n: i + j, s: 'a'.repeat(400), e: [at, i, j, (i * j) % 7] }))]);
    };
    await outgrown(disk, ['create collection t (n int @hash, s text, e vector<4> @hnsw(cosine))', fill(1), fill(2)], async (db, keep) => {
      for (const s of 'bcdef') {
        db.run('set t {s: $1}', [s.repeat(400)]);
        await keep();
      }
    });
    const near = 'get t select n near e [1, 5000, 3, 1] limit 3';
    await quietly(async (lines) => {
      assert.equal((await rows(near)).length, 3);
      assert.match(lines.at(-1), /: its alarm compacts it$/);
      assert.ok(disk.alarm !== null && disk.alarm <= Date.now());
      const at = opened.length;
      await actor.ring(Date.now());
      assert.match(lines.at(-1), /compacted to \d+\.\d MB, to be opened in its own memory again$/);
      assert.deepEqual(await rows('get t count'), [{ count: n }]);
      assert.equal(opened.length - at, 1);
      assert.equal(lines.length, 2, lines.join('\n'));
      assert.equal((await query('put t {n: -1, s: "d", e: [1, 1, 1, 1]}')).status, 200);
      assert.equal((await rows(near)).length, 3);
    });
  });
});

test('an alarm that wakes the object opens it and compacts in the next, and what was due stays so', { skip }, async (t) => {
  class Middling extends Tenant {
    static limits = { memory: 40 << 20, data: undefined };
  }
  await over(Middling, async ({ actor, disk, query, rows }) => {
    const n = 13_000;
    const fill = (at) => (db) => {
      for (let i = 0; i < n; i += 1000) db.run('put t $1', [Array.from({ length: 1000 }, (_, j) => ({ id: i + j + 1, n: i + j, s: 'a'.repeat(400), e: [at, i, j, (i * j) % 7] }))]);
    };
    const expiring = (db) => db.run('insert s {n: 1, at: $1}', [new Date().toISOString()]);
    await outgrown(disk, ['create collection s (n int, at timestamp @ttl(1h))', 'create collection t (n int @hash, s text, e vector<4> @hnsw(cosine))', expiring, fill(1), fill(2)], async (db, keep) => {
      for (const s of 'bcdef') {
        db.run('set t {s: $1}', [s.repeat(400)]);
        await keep();
      }
    });
    let now = Date.now();
    t.mock.method(Date, 'now', () => now);
    await quietly(async (lines) => {
      disk.alarm = now;
      await actor.ring(now);
      assert.equal(lines.length, 1, lines.join('\n'));
      assert.match(lines[0], /: its alarm compacts it$/);
      assert.equal(disk.alarm, now, 'the next is an event of its own');
      await actor.ring(now);
      assert.match(lines.at(-1), /compacted to \d+\.\d MB, to be opened in its own memory again$/);
      // The row past its time is swept with no request to ask.
      for (let rung = 0; rung < 20 && disk.alarm !== null; rung++) await actor.ring((now = Math.max(now, disk.alarm)));
      assert.deepEqual(await rows('get s where expired() count'), [{ count: 0 }]);
      assert.equal((await query('put t {n: -1, s: "d", e: [1, 1, 1, 1]}')).status, 200);
    });
  });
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

// ------------------------------------------------------------ all of it, by seed

/** Numbers from a seed (mulberry32): a seed is one run. */
function dice(seed) {
  let a = seed >>> 0;
  const next = () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = Math.imul(a ^ (a >>> 15), a | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
  return { next, chance: (p) => next() < p, pick: (list) => list[Math.floor(next() * list.length)], upTo: (n) => Math.floor(next() * n) };
}

/** What a stub throws as its object is reset, in the runtime's words. */
const RESETS = [
  "Durable Object's isolate exceeded its memory limit and was reset.",
  'Durable Object exceeded its CPU time limit and was reset.',
  'Network connection lost.',
  'Internal error in Durable Object storage caused object to be reset; reference = 0123456789',
  'Durable Object reset because its code was updated.',
];
const UNSENT = 'Durable Object is overloaded. Requests queued for too long.';

/**
 * One run: clients writing and reading through the Worker, unchanged, over a
 * database of their own or, at times, one taken in from a copy, while the
 * storage fails, the module stops before or after any of its exports, or has
 * no room for an image, the alarm rings, its sweep failing at times with the
 * storage sound, and the object is reset, what it had not confirmed kept or
 * lost. Then everything heals, the database is read, and read again by an
 * object that opens it, and each client's word held to it:
 *
 * - an answer of 200 is a write made, once;
 * - a refusal without `outcome` is a write not made at all;
 * - an outcome unknown is a write made once or not at all, and one sent
 *   again under its key until it is answered was made once;
 * - what a read showed is there, and every write answered before it was sent
 *   is in it;
 * - nothing is left waiting;
 * - and a database whose images are refused for good, more of it dead than
 *   alive, is not opened again for each request.
 */
async function run(seed, counts) {
  const { front } = await import('./front.js');
  const { FennecHttp } = await import('../../web/http.js');
  const { namespace } = await import('./actors.js');
  const d = dice(seed);
  const clock = new Clock();
  const dir = mkdtempSync(join(tmpdir(), 'fennecdb-sim-'));
  const disk = new Disk(sqlite.DatabaseSync, join(dir, 'acme.db'));
  disk.held = true;
  const { takeFrom } = await import('./index.js');
  class Taking extends Tenant {
    take = (bucket) => this.use((db) => takeFrom(db, this.ctx.storage, bucket, 'copy'));
  }
  const actor = new Actor(Taking, disk);
  // The calls whose time is the machine's and not the clock's, waited out:
  // a seed's steps then fall where they fell.
  let real = 0;
  const digest = crypto.subtle.digest;
  const instantiate = WebAssembly.instantiate;
  const timed = (f, self) => async (...a) => {
    real++;
    try {
      return await f.apply(self, a);
    } finally {
      real--;
    }
  };
  crypto.subtle.digest = timed(digest, crypto.subtle);
  WebAssembly.instantiate = timed(instantiate, WebAssembly);
  const settle = async () => {
    for (let idle = 0; idle < 4; idle = real ? 0 : idle + 1) await new Promise(setImmediate);
  };
  const random = Math.random;
  const said = { error: console.error, warn: console.warn };
  const lost = [];
  const unhandled = (e) => lost.push(e);
  const token = 'server-token-of-forty-bytes-or-so-000000';
  const calm = { on: false };
  let unsent = 0;
  // A sweep that fails lets go of a database that works, its writes on their
  // way: the one way to it but a reload, which takes megabytes.
  let unswept = false;
  const { schemas } = Fennec.prototype;
  Fennec.prototype.schemas = function () {
    if (!unswept) return schemas.call(this);
    unswept = false;
    throw new Error('a sweep that failed');
  };
  const TENANT = namespace(() => actor, () => (unsent && !calm.on ? (unsent--, Object.assign(new Error(UNSENT), { overloaded: true })) : null));
  const app = front({ object: 'TENANT', token: () => token, claims: (t) => (t.startsWith('user-') ? { sub: t.slice(5) } : null) });
  const client = (t = token) => new FennecHttp('https://db.example/t/acme', { token: t, fetch: (url, init) => app.fetch(new Request(url, init), { TENANT }) });
  const at = opened.length;
  trap.called.clear();
  try {
    clock.install();
    Math.random = d.next;
    console.error = console.warn = () => {};
    process.on('unhandledRejection', unhandled);

    const pending = new Set();
    const track = (p) => {
      pending.add(p);
      const done = () => pending.delete(p);
      p.then(done, done);
      return p;
    };
    /**
     * When each write under a key that is still out was first sent. A key is
     * kept a day and a request is out for seconds: an alarm set for tomorrow
     * waits for them, or a day went by between two tries of one, 150 ms
     * apart, and the second was made anew (seed 5120).
     */
    const out = new Set();
    const underKey = async (fn) => {
      const sent = { at: clock.now };
      out.add(sent);
      try {
        return await fn();
      } finally {
        out.delete(sent);
      }
    };
    const DAY = 24 * 3600_000;

    /** Drives everything until `until` settles, faults as they come unless calm. */
    const drive = async (until) => {
      let done = false;
      until.then(() => (done = true), () => (done = true));
      for (let step = 0; !done; step++) {
        assert.ok(step < 20_000, `seed ${seed}: something waits for good`);
        await settle();
        if (done) break;
        const f = d.next();
        if (!calm.on && f < 0.02) {
          counts.resets++;
          actor.reset(Object.assign(new Error(d.pick(RESETS)), { remote: true }), { lost: d.chance(0.5) });
        } else if (!calm.on && f < 0.05) actor.faults[d.pick(['commit', 'commit', 'sync', 'read'])] = 1 + d.upTo(2);
        else if (!calm.on && f < 0.065) {
          // The two every write goes through as often as all the others.
          Object.assign(trap, { next: d.pick(d.chance(0.5) ? ['fennec_request', 'fennec_drain'] : [...trap.called]), before: d.chance(0.5) });
          counts.stops++;
        } else if (!calm.on && f < 0.07) {
          trap.refuse = 1 + d.upTo(3);
          counts.refused++;
        }
        else if (!calm.on && f < 0.08) unsent = 1 + d.upTo(3);
        else if (f < 0.14) {
          unswept = !calm.on && d.chance(0.5);
          if (disk.alarm !== null && [...out].every(({ at }) => disk.alarm < at + DAY / 2)) clock.now = Math.max(clock.now, disk.alarm);
          track(actor.ring(clock.now).then((rang) => (counts.alarms += rang)));
          await settle();
          unswept = false;
        }
        else if (disk.awaited && d.chance(0.6)) disk.confirm();
        else if (!clock.next() && !disk.awaited) clock.pass(1000);
      }
    };

    // The schema first, tried until it is there: it may be made and unheard of.
    const home = client();
    const copy = d.chance(0.3) ? await copied('create collection of_the_copy (n int)') : null;
    const setUp = async () => {
      if (copy) {
        for (let n = 0, there = false; !there; n++) {
          assert.ok(n < 50);
          // Told unknown, it may be there: into a database none is taken.
          there = await actor.call((o) => o.take(copy)).catch((e) => /is taken into an empty object/.test(e.message));
        }
        counts.taken++;
      }
      for (const text of [NOTES.replace('n int', 'n int, pad text'), 'create collection counted (n int)', 'insert counted {n: 0}', 'create collection seen (at timestamp @ttl(1h), n int)', ADD]) {
        await underKey(async () => {
          for (let n = 0; ; n++) {
            assert.ok(n < 50);
            const ok = await home.run(text, [], text.startsWith('insert') ? { idempotencyKey: 'the-count' } : {}).then(() => true, (e) => e.status === 409);
            if (ok) break;
          }
        });
      }
    };
    const ready = track(setUp());
    await drive(ready);
    await ready;

    /** What each write was told: `made`, `not`, or `maybe`. */
    const writes = [];
    const reads = [];
    const adds = { made: 0, maybe: 0 };
    const verdict = (e) => {
      if (e.outcome === 'unknown' || e.name === 'AbortError' || e.name === 'TimeoutError') return 'maybe';
      assert.ok(e.status, `seed ${seed}: ${e.stack}`);
      assert.ok([413, 500, 503].includes(e.status), `seed ${seed}: ${e.status} ${e.message}`);
      return 'not';
    };
    const one = {
      async write(k) {
        const w = { k, told: 'maybe', ended: Infinity };
        writes.push(w);
        // Long at times: past 64 KiB of them an image is made.
        w.told = await home.run('insert notes {owner: $1, n: $2, pad: $3}', ['plain', k, 'x'.repeat(d.chance(0.5) ? d.upTo(30_000) : 0)]).then(() => 'made', verdict);
        w.ended = w.told === 'made' ? ++tick : Infinity;
      },
      async keyed(k) {
        const w = { k, told: 'maybe', ended: Infinity };
        writes.push(w);
        // The app's own loop, under one key: until it is answered, or tired.
        await underKey(async () => {
          for (let n = 0; n < 4 && w.told !== 'made'; n++) {
            const e = await home.run('insert notes {owner: $1, n: $2}', ['keyed', k], { idempotencyKey: `key-${k}` }).then(() => null, (e) => e);
            if (!e) w.told = 'made';
            else if (verdict(e) === 'not' && w.told !== 'maybe') w.told = 'not';
            counts.again += n;
          }
        });
        w.ended = w.told === 'made' ? ++tick : Infinity;
      },
      async user(k) {
        const w = { k, told: 'maybe', ended: Infinity };
        writes.push(w);
        const who = client('user-alice');
        w.told = await who.call('add_note', { body: String(k) }).then(() => 'made', verdict);
        w.ended = w.told === 'made' ? ++tick : Infinity;
      },
      async add() {
        const told = await home.run('set counted {n: n + 1}').then(() => 'made', verdict);
        if (told !== 'not') adds[told]++;
      },
      async gone(k) {
        // A client that leaves before it is answered.
        const stop = new AbortController();
        const w = { k, told: 'maybe', ended: Infinity };
        writes.push(w);
        setTimeout(() => stop.abort(), d.upTo(400));
        w.told = await home.run('insert notes {owner: $1, n: $2}', ['gone', k], { signal: stop.signal }).then(() => 'made', verdict);
        w.ended = w.told === 'made' ? ++tick : Infinity;
      },
      async expires(k) {
        await home.run('insert seen {at: $1, n: $2}', [new Date(clock.now - d.upTo(2) * 7200_000).toISOString(), k]).catch(verdict);
      },
      async read() {
        const began = ++tick;
        const rows = await home.rows('get notes select id, n, body limit 5000').catch((e) => (verdict(e), null));
        if (rows) reads.push({ began, rows });
      },
    };
    let tick = 0;
    let k = 0;
    const clients = Array.from({ length: 3 + d.upTo(5) }, async () => {
      for (let n = 8 + d.upTo(12); n > 0; n--) {
        await one[d.pick(['write', 'write', 'keyed', 'keyed', 'user', 'add', 'gone', 'expires', 'read', 'read'])](++k);
        if (d.chance(0.3)) await new Promise((go) => setTimeout(go, d.upTo(3000)));
      }
    });
    await drive(track(Promise.all(clients)));
    await Promise.all(clients);

    // Healed: read by the object as it stands, then by one that opens what is stored.
    Object.assign(calm, { on: true });
    Object.assign(actor.faults, { commit: 0, sync: 0, read: 0 });
    Object.assign(trap, { next: null, before: false, refuse: 0 });
    unsent = 0;
    const all = () => home.rows('get notes select id, n, body order id limit 5000');
    const warm = track(all());
    await drive(warm);
    actor.reset(new Error('evicted'));
    const cold = track(all());
    await drive(cold);
    const rows = await cold;
    assert.deepEqual(rows, await warm, `seed ${seed}: an object that opens the database reads another`);
    const total = track(home.rows('get counted select n'));
    await drive(total);
    await settle();

    const found = new Map();
    for (const r of rows) {
      const key = r.n ?? Number(r.body);
      found.set(key, (found.get(key) ?? 0) + 1);
    }
    assert.equal(new Set(rows.map((r) => r.id)).size, rows.length, `seed ${seed}: an id twice`);
    for (const w of writes) {
      const times = found.get(w.k) ?? 0;
      const right = w.told === 'made' ? times === 1 : w.told === 'not' ? times === 0 : times <= 1;
      assert.ok(right, `seed ${seed}: write ${w.k}, told ${w.told}, is there ${times} times`);
      counts[w.told]++;
    }
    for (const { began, rows: seen } of reads) {
      const had = new Set(seen.map((r) => r.n ?? Number(r.body)));
      for (const n of had) assert.ok(found.has(n), `seed ${seed}: a read showed ${n}, which is gone`);
      for (const w of writes) if (w.ended < began) assert.ok(had.has(w.k), `seed ${seed}: a read missed ${w.k}, answered before it`);
      counts.reads++;
    }
    const [{ n }] = await total;
    assert.ok(n >= adds.made && n <= adds.made + adds.maybe, `seed ${seed}: counted ${n}, told ${adds.made} made and ${adds.maybe} maybe`);

    if (d.chance(0.2)) {
      const ask = async (...a) => {
        const p = track(home.run(...a));
        await drive(p);
        return p;
      };
      trap.refuse = Infinity;
      await ask('create collection heavy (s text)');
      await ask('put heavy {s: $1}', ['x'.repeat(700_000)]);
      for (let n = 0; n < 8; n++) await ask('set heavy {s: $1}', [String(n).repeat(700_000)]);
      const had = opened.length;
      for (let n = 0; n < 6; n++) {
        if (disk.alarm !== null) clock.now = Math.max(clock.now, disk.alarm);
        const rang = track(actor.ring(clock.now));
        await drive(rang);
        await ask('get heavy count');
      }
      assert.ok(opened.length - had <= 1, `seed ${seed}: opened ${opened.length - had} times for six reads`);
      counts.heavy++;
    }
    const left = opened.slice(at).filter((o) => !o.closed).length;
    assert.ok(left <= actor.made, `seed ${seed}: ${left} databases open of ${actor.made} instances`);
    assert.deepEqual(lost, [], `seed ${seed}: a rejection nobody took`);
    counts.opened += opened.length - at;
  } finally {
    process.off('unhandledRejection', unhandled);
    Object.assign(console, said);
    Math.random = random;
    clock.restore();
    WebAssembly.instantiate = instantiate;
    crypto.subtle.digest = digest;
    Fennec.prototype.schemas = schemas;
    Object.assign(trap, { next: null, before: false, refuse: 0 });
    disk.db.close();
    rmSync(dir, { recursive: true, force: true });
  }
}

test('by seed: no write is made twice, lost or made unsaid, whatever fails beside it', { skip, timeout: 3_600_000 }, async () => {
  const from = Number(process.env.SEED ?? 1);
  const seeds = Number(process.env.SEEDS ?? 150);
  const counts = { made: 0, not: 0, maybe: 0, reads: 0, resets: 0, alarms: 0, again: 0, opened: 0, stops: 0, refused: 0, taken: 0, heavy: 0 };
  for (let seed = from; seed < from + seeds; seed++) await run(seed, counts);
  if (process.env.SEEDS) console.log(JSON.stringify({ seeds, ...counts }));
  // A run in which nothing went wrong says nothing.
  if (seeds >= 60) for (const [what, n] of Object.entries(counts)) assert.ok(n > 0, `no ${what}`);
});
