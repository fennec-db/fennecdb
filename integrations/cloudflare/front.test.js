// The Worker in front of a database's object (front.js), over stubs that
// answer, refuse and are reset as Cloudflare's are, the JavaScript client
// (web/http.js) among its callers: what counts is how often a write ran.
// Neither a module nor workerd: object.worker.test.js runs it under both.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { FennecHttp } from '../../web/http.js';
import { front } from './front.js';
import { onlyReads } from './answers.js';

const TOKEN = 'a'.repeat(64);
const HOST = 'https://db.example';

/** The console's lines of `level` while `fn` runs. */
async function logged(level, fn) {
  const was = console[level];
  const lines = [];
  console[level] = (...a) => lines.push(a.join(' '));
  try {
    await fn();
  } finally {
    console[level] = was;
  }
  return lines;
}

/**
 * A Worker over one namespace whose objects run `handler(request, name)`;
 * `seen` is every request that reached one. A handler that throws is a stub
 * that did: broken from then on, as Cloudflare's is.
 */
function worker(handler, options = {}, env = {}) {
  const seen = [];
  const stubs = [];
  const TENANT = {
    idFromName: (name) => ({ name }),
    get({ name }) {
      const stub = {
        broken: null,
        async fetch(url, init) {
          if (stub.broken) throw stub.broken;
          const request = new Request(url, init);
          seen.push({ name, request, body: init.body && new TextDecoder().decode(init.body) });
          try {
            return await handler(request, name, seen.length);
          } catch (e) {
            stub.broken = e;
            throw e;
          }
        },
      };
      stubs.push(stub);
      return stub;
    },
  };
  const app = front({ object: 'TENANT', token: (e) => e.TOKEN, ...options });
  const all = { TENANT, TOKEN, ...env };
  const fetch = (url, init) => app.fetch(new Request(url, init), all);
  return {
    seen,
    stubs,
    fetch,
    post: (path, body, headers = {}) =>
      fetch(`${HOST}${path}`, { method: 'POST', body, headers: { authorization: `Bearer ${TOKEN}`, ...headers } }),
    client: (opts = {}) => new FennecHttp(`${HOST}/t/acme`, { token: TOKEN, fetch, ...opts }),
  };
}

const json = (body, headers = {}, status = 200) => new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json; charset=utf-8', ...headers } });

/** What a stub throws, as the runtime makes it (workerd's jsg/util.c++). */
const thrown = (message, flags) => Object.assign(new Error(message), flags);

/** Resets: the request was handed over, and may have run. */
const RESETS = [
  // Met on Cloudflare on 24 December 2026, each with these flags.
  thrown("Durable Object's isolate exceeded its memory limit and was reset.", { remote: true, durableObjectReset: true }),
  thrown('Durable Object exceeded its CPU time limit and was reset.', { remote: true, overloaded: true }),
  thrown('Network connection lost.', { retryable: true }),
  thrown('Internal error in Durable Object storage caused object to be reset; reference = 0123456789', { remote: true }),
  thrown('Durable Object reset because its code was updated.', { retryable: true, durableObjectReset: true }),
  // Cloudflare's "Troubleshooting" page.
  thrown('Durable Object storage operation exceeded timeout which caused object to be reset.', { overloaded: true, durableObjectReset: true }),
  // The object's own code.
  thrown('undefined is not a function', { remote: true }),
];

/** The one of them that running the request again would bring again. */
const SPENT = RESETS[1];

/** Errors that say the request never reached the object. */
const UNSENT = [
  'Durable Object is overloaded. Too many requests queued.',
  'Durable Object is overloaded. Too much data queued.',
  'Durable Object is overloaded. Requests queued for too long.',
  'Durable Object is overloaded. Too many requests for the same object within a 10 second window.',
  'Your account is generating too much load on Durable Objects. Please back off and try again later.',
].map((m) => thrown(m, { overloaded: true, retryable: true }));

test('the token is checked as a server checks it, and a request with none reaches no object', async () => {
  const w = worker(() => json([]));
  const ask = (authorization) => w.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: '{}', headers: authorization === undefined ? {} : { authorization } });
  for (const bad of [undefined, '', 'Bearer', 'Bearer ', `bearer ${TOKEN}`, `Basic ${TOKEN}`, TOKEN, `Bearer ${TOKEN}a`, `Bearer ${TOKEN.slice(1)}`, `Bearer  ${TOKEN}`]) {
    const res = await ask(bad);
    assert.equal(res.status, 401, String(bad));
    assert.equal(res.headers.get('www-authenticate'), 'Bearer');
    assert.deepEqual(await res.json(), { error: 'invalid or missing token' });
  }
  assert.equal(w.seen.length, 0);
  assert.equal((await ask(`Bearer ${TOKEN}`)).status, 200);
  assert.equal(w.seen.length, 1);
});

test('a token that is empty, missing or short lets nobody in, and its owner is told in the log alone', async () => {
  const lines = await logged('error', async () => {
    for (const own of ['', undefined, null, 'short', 'x'.repeat(31), 42]) {
      const w = worker(() => json([]), { token: () => own });
      for (const given of ['', String(own), TOKEN]) {
        const res = await w.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: '{}', headers: { authorization: `Bearer ${given}` } });
        assert.equal(res.status, 401, `${own} given ${given}`);
        assert.deepEqual(await res.json(), { error: 'invalid or missing token' });
      }
      assert.equal(w.seen.length, 0);
    }
  });
  // Once an isolate, not once a request.
  assert.equal(lines.length, 1);
  assert.match(lines[0], /lets nobody in: set one \(openssl rand -hex 32\)/);
  // 32 bytes are enough, and each database may have its own.
  const w = worker(() => json([]), { token: async (env, name) => name.repeat(8) });
  const ask = (name, token) => w.fetch(`${HOST}/t/${name}/query`, { method: 'POST', body: '{}', headers: { authorization: `Bearer ${token}` } });
  assert.equal((await ask('acme', 'acme'.repeat(8))).status, 200);
  assert.equal((await ask('ecma', 'acme'.repeat(8))).status, 401);
});

test('a path names its database, and what is no database or no name is refused before any object', async () => {
  const w = worker((request, name) => json([{ name, path: new URL(request.url).pathname + new URL(request.url).search }]));
  assert.deepEqual(await (await w.post('/t/acme/query', '{}')).json(), [{ name: 'acme', path: '/query' }]);
  assert.deepEqual(await (await w.post('/t/a-b_9/_schema/plan?mode=follow', '{}')).json(), [{ name: 'a-b_9', path: '/_schema/plan?mode=follow' }]);
  assert.deepEqual(await (await w.post('/t/acme', '')).json(), [{ name: 'acme', path: '/' }]);
  const reached = w.seen.length;
  for (const path of ['/', '/query', '/t', '/tenants/acme/query', '/x/t/acme/query']) {
    const res = await w.post(path, '{}');
    assert.equal(res.status, 404, path);
    assert.match((await res.json()).error, /a database is at \/t\/<name>/);
  }
  for (const name of ['', 'Acme', 'a.b', 'a%2Fb', '%61cme', 'a'.repeat(65), 'm%C3%BC']) {
    const res = await w.post(`/t/${name}/query`, '{}');
    assert.equal(res.status, 400, name);
    assert.match((await res.json()).error, /^invalid database name `.*`: \[a-z0-9_-\], 1 to 64 characters$/);
  }
  // Shown whole up to 40 characters, cut past them as a server cuts a number.
  for (const [name, shown] of [
    ['A'.repeat(40), 'A'.repeat(40)],
    ['A'.repeat(41), `${'A'.repeat(40)}... (41 characters)`],
    [`Acme${'x'.repeat(15_000)}`, `Acme${'x'.repeat(36)}... (15004 characters)`],
  ]) {
    const res = await w.post(`/t/${name}/query`, '{}');
    assert.deepEqual([res.status, (await res.json()).error], [400, `invalid database name \`${shown}\`: [a-z0-9_-], 1 to 64 characters`]);
  }
  assert.equal(w.seen.length, reached);
});

test('the health answer takes no token and wakes no object', async () => {
  const w = worker(() => json([]));
  const res = await w.fetch(`${HOST}/_health`);
  assert.deepEqual([res.status, await res.text(), res.headers.get('content-type')], [200, '{"ok":true}', 'application/json; charset=utf-8']);
  const head = await w.fetch(`${HOST}/_health`, { method: 'HEAD' });
  assert.deepEqual([head.status, await head.text()], [200, '']);
  // A database's own is asked of its object, with its token.
  assert.equal((await w.fetch(`${HOST}/t/acme/_health`)).status, 401);
  assert.equal(w.seen.length, 0);
});

test('the object is handed what it reads or refuses, and never the token, a cookie or an address', async () => {
  const w = worker(() => json([]));
  await w.post('/t/acme/query', '{"query":"get d"}', {
    'content-type': 'application/json', 'idempotency-key': 'k', 'fennec-wait': '5', 'if-match': '"1"', 'x-request-id': 'mine-1',
    cookie: 'session=1', 'cf-connecting-ip': '203.0.113.7', 'user-agent': 'x', 'x-forwarded-for': '203.0.113.7',
  });
  const [{ request, body }] = w.seen;
  assert.equal(body, '{"query":"get d"}');
  assert.deepEqual([...request.headers].filter(([k]) => k !== 'content-length'), [
    ['content-type', 'application/json'], ['fennec-wait', '5'], ['idempotency-key', 'k'], ['if-match', '"1"'], ['x-request-id', 'mine-1'],
  ]);
});

test('every answer carries its id: the client\'s, or one made', async () => {
  const w = worker(() => json([]));
  assert.equal((await w.post('/t/acme/query', '{}', { 'x-request-id': 'abc 1' })).headers.get('x-request-id'), 'abc 1');
  for (const bad of ['', 'x'.repeat(129), 'é']) {
    assert.match((await w.post('/t/acme/query', '{}', { 'x-request-id': bad })).headers.get('x-request-id'), /^[0-9a-f]{16}$/);
  }
  assert.match((await w.fetch(`${HOST}/nowhere`)).headers.get('x-request-id'), /^[0-9a-f]{16}$/);
});

test('a user the app checked is named to the object by claims no client can write', async () => {
  const users = { [`alice.${'x'.repeat(40)}`]: { sub: 'alice', name: 'Ayşe 😀' } };
  const w = worker((request) => json([JSON.parse(request.headers.get('fennec-claims') ?? 'null')]), {
    claims: (token, name) => {
      if (token === 'throws') throw new Error('signature verification failed');
      return name === 'acme' ? users[token] : null;
    },
  });
  const as = (token, path = '/t/acme/query', headers = {}) => w.fetch(`${HOST}${path}`, { method: 'POST', body: '{}', headers: { authorization: `Bearer ${token}`, ...headers } });
  const [alice] = Object.keys(users);
  assert.deepEqual(await (await as(alice)).json(), [{ sub: 'alice', name: 'Ayşe 😀' }]);
  // The database's own token has none: it may do everything.
  assert.deepEqual(await (await as(TOKEN)).json(), [null]);
  // Another database's, one nobody knows, one the app's check threw at.
  const warned = await logged('warn', async () => {
    for (const [token, path] of [[alice, '/t/globex/query'], ['nobody'], ['throws']]) assert.equal((await as(token, path)).status, 401, token);
  });
  assert.match(warned.join(), /a token was refused: signature verification failed/);
  // An int no number holds is named by its digits, a BigInt or not, and a
  // text of digits stays one.
  const big = worker((request) => new Response(request.headers.get('fennec-claims')), { claims: () => ({ sub: 9007199254740993n, of: [-(2n ** 63n), 2 ** 60], n: 1e21, s: '9007199254740993' }) });
  const said = await big.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: '{}', headers: { authorization: 'Bearer x' } });
  assert.equal(await said.text(), '{"sub":9007199254740993,"of":[-9223372036854775808,1152921504606846976],"n":1e+21,"s":"9007199254740993"}');
  // Claims a client writes itself are refused, whoever it is.
  const reached = w.seen.length;
  for (const token of [alice, TOKEN]) {
    const res = await as(token, '/t/acme/query', { 'Fennec-Claims': '{"sub":"bob"}' });
    assert.equal(res.status, 400);
    assert.match((await res.json()).error, /^Fennec-Claims is the word of the Worker/);
  }
  assert.equal(w.seen.length, reached);
  // What is no object of claims is the app's mistake, not a user let in.
  const odd = worker(() => json([]), { claims: () => 'alice' });
  await logged('error', async () => {
    assert.equal((await odd.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: '{}', headers: { authorization: 'Bearer x' } })).status, 500);
  });
  assert.equal(odd.seen.length, 0);
});

test('a page of an allowed origin is answered its preflight, one of another is not', async () => {
  const page = 'https://app.example';
  const w = worker(() => json([], { 'fennec-seq': '7' }), { origins: [page] });
  const preflight = (origin, app = w) =>
    app.fetch(`${HOST}/t/acme/query`, { method: 'OPTIONS', headers: { origin, 'access-control-request-method': 'POST', 'access-control-request-headers': 'authorization,content-type' } });
  const yes = await preflight(page);
  assert.equal(yes.status, 204);
  assert.equal(yes.headers.get('access-control-allow-origin'), page);
  assert.equal(yes.headers.get('vary'), 'Origin');
  assert.match(yes.headers.get('access-control-allow-headers'), /authorization/);
  for (const origin of ['https://evil.example', 'http://app.example', 'https://app.example.evil.example', 'null']) {
    const no = await preflight(origin);
    assert.equal(no.status, 401, origin);
    assert.equal(no.headers.get('access-control-allow-origin'), null);
  }
  assert.equal(w.seen.length, 0);
  // The call itself, and a refusal: the page may read both.
  const call = await w.post('/t/acme/query', '{}', { origin: page });
  assert.deepEqual([call.status, call.headers.get('access-control-allow-origin'), call.headers.get('fennec-seq')], [200, page, '7']);
  assert.match(call.headers.get('access-control-expose-headers'), /fennec-seq/);
  const refused = await w.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: '{}', headers: { origin: page } });
  assert.deepEqual([refused.status, refused.headers.get('access-control-allow-origin')], [401, page]);
  // Another page's call says nothing to its browser.
  assert.equal((await w.post('/t/acme/query', '{}', { origin: 'https://evil.example' })).headers.get('access-control-allow-origin'), null);
  // None allowed by default; any with '*'; or as the environment says.
  assert.equal((await preflight(page, worker(() => json([])))).status, 401);
  assert.equal((await preflight(page, worker(() => json([]), { origins: '*' }))).headers.get('access-control-allow-origin'), '*');
  const staged = worker(() => json([]), { origins: (env) => env.PAGES.split(',') }, { PAGES: `https://staging.example,${page}` });
  assert.equal((await preflight(page, staged)).status, 204);
});

test("the CORS headers are the server's, word for word", () => {
  const rust = readFileSync(new URL('../../crates/fennec-http/src/cors.rs', import.meta.url), 'utf8');
  const worded = (name) => new RegExp(`"${name}",\\s*"((?:[^"\\\\]|\\\\\\s*)*)"`, 'i').exec(rust)[1].replace(/\\\s*/g, '');
  const w = worker(() => json([]), { origins: '*' });
  return w.fetch(`${HOST}/_health`, { headers: { origin: 'https://a.example' } }).then((res) => {
    for (const name of ['Access-Control-Allow-Methods', 'Access-Control-Allow-Headers', 'Access-Control-Expose-Headers', 'Access-Control-Max-Age']) {
      assert.equal(res.headers.get(name), worded(name), name);
    }
  });
});

test("a body past what the Worker holds is refused before the object is asked, naming the object's own ceiling too", async () => {
  const w = worker(() => json([]));
  const past = (16 << 20) + 1;
  const named = await w.post('/t/acme/query', new Uint8Array(past), { 'content-length': String(past) });
  // Alone, 16 MiB was read as what a database takes, which is 1 MB unless its class says so.
  const whose = " at the Worker in front of the database; the database's own is `limits.body`, 1000000 unless its class sets it";
  assert.deepEqual([named.status, (await named.json()).error], [413, `the body is ${past} bytes, the ceiling is ${16 << 20}${whose}`]);
  // One that names no length is let go of at the piece that passes it.
  let pulled = 0;
  const endless = new ReadableStream({
    pull(c) {
      pulled++;
      c.enqueue(new Uint8Array(1 << 20));
    },
  });
  const res = await w.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: endless, duplex: 'half', headers: { authorization: `Bearer ${TOKEN}` } });
  assert.deepEqual([res.status, (await res.json()).error], [413, `the body passes the ceiling of ${16 << 20} bytes${whose}`]);
  assert.ok(pulled <= 19, `${pulled} MiB were read`);
  assert.equal(w.seen.length, 0);
  // Whole pieces, joined.
  const pieces = new ReadableStream({
    start(c) {
      for (const p of ['{"query":', '"get d', '"}']) c.enqueue(new TextEncoder().encode(p));
      c.close();
    },
  });
  await w.fetch(`${HOST}/t/acme/query`, { method: 'POST', body: pieces, duplex: 'half', headers: { authorization: `Bearer ${TOKEN}` } });
  assert.equal(w.seen[0].body, '{"query":"get d"}');
});

test('a write whose object was reset under it is sent once, by the Worker and by the client, and its outcome said unknown', async () => {
  for (const reset of RESETS) {
    const w = worker(() => {
      throw reset;
    });
    await logged('error', async () => {
      const e = await w.client().run('insert d {n: 1}').then(() => assert.fail('answered'), (e) => e);
      assert.equal(e.status, 500, reset.message);
      assert.equal(e.outcome, 'unknown');
      assert.ok(e.message.includes(reset.message));
      assert.match(e.message, /may have run\. Read it back before sending it again/);
      assert.equal(e.retryAfter, undefined);
      // Texts that may hide a write are no reads.
      for (const text of ['-- get\ninsert d {n: 1}', 'call add $1', 'with x as (get d) insert d {n: 1}', 'gets d']) {
        const n = w.seen.length;
        assert.equal((await w.client().run(text).catch((e) => e)).outcome, 'unknown', text);
        assert.equal(w.seen.length, n + 1, text);
      }
    });
    assert.equal(w.seen.length, 5, reset.message);
  }
});

test('a read or a keyed write goes again to a new stub, and its client is told nothing of the reset', async () => {
  for (const reset of RESETS.filter((r) => r !== SPENT)) {
    const tries = reset === RESETS[0] ? 3 : 2;
    const w = worker((request, name, n) => {
      if (n < tries) throw reset;
      return json([{ n }]);
    });
    assert.deepEqual((await w.client().run('get d')).rows, [{ n: tries }], reset.message);
    assert.equal(w.stubs.length, tries, 'a stub that threw is broken');
  }
  // A keyed write: the object makes it once, whatever the tries (its key).
  const made = new Set();
  let runs = 0;
  const w = worker((request) => {
    runs++;
    const key = request.headers.get('idempotency-key');
    const replayed = made.has(key);
    made.add(key);
    if (runs === 1) throw RESETS[0];
    return json({ affected: 1 }, { 'fennec-seq': '4', ...(replayed && { 'idempotent-replayed': 'true' }) });
  });
  const got = await w.client().run('insert d {n: 1}', [], { idempotencyKey: 'k1' });
  assert.deepEqual([got.count, got.seq, got.replayed, runs], [1, 4, true, 2]);
  assert.deepEqual(w.seen.map((s) => s.request.headers.get('idempotency-key')), ['k1', 'k1']);
});

test('a path with a spare slash is the path without it, in what is sent again too', async () => {
  for (const [path, kind] of [['/t/acme/query', '/query'], ['/t/acme//query', '/query'], ['/t/acme/query/', '/query'], ['/t/acme//batch//', '/batch']]) {
    const w = worker((request, name, n) => {
      if (n === 1) throw RESETS[0];
      return json({ affected: 1 });
    });
    const init = { method: 'POST', body: '{"query":"insert d {n: 1}"}', headers: { authorization: `Bearer ${TOKEN}`, 'idempotency-key': 'k1' } };
    assert.equal((await w.fetch(`${HOST}${path}`, init)).status, 200, path);
    assert.deepEqual(w.seen.map((s) => new URL(s.request.url).pathname), [kind, kind], path);
  }
});

test('a request that took all the CPU time there is runs once, and its client is not told to come back', async () => {
  const w = worker(() => {
    throw SPENT;
  });
  await logged('error', async () => {
    const read = await w.client().run('get d').catch((e) => e);
    assert.deepEqual([read.status, read.outcome, read.retryAfter], [500, undefined, undefined]);
    assert.match(read.message, /asks for too much at once/);
    assert.equal(w.seen.length, 1);
    const keyed = await w.client().run('insert d {n: 1}', [], { idempotencyKey: 'k' }).catch((e) => e);
    assert.deepEqual([keyed.status, keyed.outcome, w.seen.length], [500, 'unknown', 2]);
  });
});

test('a poll goes again whatever it calls: the object refuses one that writes', async () => {
  let n = 0;
  const w = worker(() => {
    if (++n === 1) throw RESETS[0];
    return json([{ n }]);
  });
  const body = '{"query":"call my_notes $1","params":[{}]}';
  assert.deepEqual(await (await w.post('/t/acme/query', body, { 'if-none-match': '"0"' })).json(), [{ n: 2 }]);
  n = 0;
  await logged('error', async () => {
    assert.equal((await w.post('/t/acme/query', body)).status, 500);
  });
});

test('past its tries a read is told to come back, and a keyed write to be sent again with its key', async () => {
  const w = worker(() => {
    throw RESETS[2];
  });
  await logged('error', async () => {
    const read = await w.post('/t/acme/query', '{"query":"get d","params":[]}');
    assert.equal(read.status, 503);
    assert.equal(read.headers.get('retry-after'), '1');
    assert.equal((await read.json()).retry_after, 1);
    assert.equal(w.seen.length, 3);
    const keyed = await w.post('/t/acme/query', '{"query":"insert d {n: 1}"}', { 'idempotency-key': 'k' });
    assert.equal(keyed.status, 500);
    assert.equal(keyed.headers.get('retry-after'), null);
    const { error, outcome } = await keyed.json();
    assert.equal(outcome, 'unknown');
    assert.match(error, /Send it again with the same Idempotency-Key/);
    assert.equal(w.seen.length, 6);
    // A key says nothing where no key is kept.
    const applied = await w.post('/t/acme/_schema/apply', '{}', { 'idempotency-key': 'k' });
    assert.deepEqual([applied.status, w.seen.length], [500, 7]);
    // What reads by its path.
    assert.equal((await w.post('/t/acme/_schema/plan?mode=follow', '{}')).status, 503);
    assert.equal(w.seen.length, 10);
  });
});

test('a request that never reached its object is a 503 any client comes back after', async () => {
  for (const unsent of UNSENT) {
    // Refused at the stub: the object sees nothing of it.
    let refusals = 0;
    const full = worker(() => json({ affected: 1 }, { 'fennec-seq': '1' }), {
      object: (env) => {
        const stub = env.TENANT.get({ name: 'acme' });
        return {
          fetch: (url, init) => {
            if (refusals++ === 0) return Promise.reject(unsent);
            return stub.fetch(url, init);
          },
        };
      },
    });
    const res = await full.post('/t/acme/query', '{"query":"insert d {n: 1}"}');
    assert.equal(res.status, 503, unsent.message);
    assert.equal(res.headers.get('retry-after'), '1');
    const body = await res.json();
    assert.deepEqual([body.retry_after, body.outcome], [1, undefined]);
    assert.ok(body.error.includes(unsent.message));
    // The Worker adds no try of its own to an object that has too many.
    assert.deepEqual([refusals, full.seen.length], [1, 0]);
    if (unsent !== UNSENT[0]) continue;
    refusals = 0;
    assert.equal((await full.client().run('insert d {n: 1}')).count, 1);
    assert.equal(full.seen.length, 1, 'the client sent it again, and it ran once');
  }
});

test('an object overloaded after a try that may have run leaves the outcome unknown', async () => {
  let n = 0;
  const w = worker(() => {
    throw n++ === 0 ? RESETS[0] : UNSENT[0];
  });
  const keyed = await w.post('/t/acme/query', '{"query":"insert d {n: 1}"}', { 'idempotency-key': 'k' });
  assert.equal(keyed.status, 500);
  assert.equal((await keyed.json()).outcome, 'unknown');
  n = 0;
  assert.equal((await w.post('/t/acme/query', '{"query":"get d"}')).status, 503);
});

test('an answer cut after its head is no answer', async () => {
  let n = 0;
  const cut = () => {
    if (n++ > 0) return json([{ whole: true }]);
    const body = new ReadableStream({
      start(c) {
        c.enqueue(new TextEncoder().encode('[{"n":1},'));
      },
      pull(c) {
        c.error(RESETS[2]);
      },
    });
    return new Response(body, { status: 200, headers: { 'content-type': 'application/json' } });
  };
  const w = worker(cut);
  assert.deepEqual((await w.client().run('get d')).rows, [{ whole: true }]);
  n = 0;
  await logged('error', async () => {
    const e = await w.client().run('insert d {n: 1}').catch((e) => e);
    assert.deepEqual([e.status, e.outcome], [500, 'unknown']);
  });
});

test("an object's own answers go back as they came", async () => {
  const w = worker((request) => {
    const { pathname } = new URL(request.url);
    if (pathname === '/query') return json({ error: 'the data is full', quota: 'bytes' }, { 'fennec-quota': 'bytes' }, 507);
    if (pathname === '/batch') return json({ error: 'come back', retry_after: 2 }, { 'retry-after': '2' }, 503);
    return new Response(null, { status: 200, headers: { 'x-fennecdb-version': '9.9.9' } });
  });
  const full = await w.post('/t/acme/query', '{"query":"insert d {n: 1}"}');
  assert.deepEqual([full.status, full.headers.get('fennec-quota'), await full.text()], [507, 'bytes', '{"error":"the data is full","quota":"bytes"}']);
  const wait = await w.post('/t/acme/batch', '');
  assert.deepEqual([wait.status, wait.headers.get('retry-after')], [503, '2']);
  // The object's 503 is its word, not a reset: the client comes back, not the Worker.
  assert.equal(w.seen.length, 2);
  const head = await w.fetch(`${HOST}/t/acme/_schema`, { method: 'HEAD', headers: { authorization: `Bearer ${TOKEN}` } });
  assert.deepEqual([head.status, head.headers.get('x-fennecdb-version'), await head.text()], [200, '9.9.9', '']);
});

test("a database the app does not know is 404, and the app's own mistakes are said to it alone", async () => {
  const names = new Set(['acme']);
  const w = worker(() => json([]), { object: async (env, name) => (names.has(name) ? env.TENANT.get({ name }) : null) });
  assert.equal((await w.post('/t/acme/query', '{"query":"get d"}')).status, 200);
  const none = await w.post('/t/acmee/query', '{"query":"get d"}');
  assert.deepEqual([none.status, (await none.json()).error], [404, 'no database named `acmee`']);
  for (const [options, env] of [
    [{ object: 'NOWHERE' }, {}],
    [{ object: () => { throw new Error('secret-in-a-message'); } }, {}],
    [{ token: () => { throw new Error('secret-in-a-message'); } }, {}],
    [{ origins: () => 'https://a.example' }, {}],
  ]) {
    const bad = worker(() => json([]), options, env);
    const lines = await logged('error', async () => {
      const res = await bad.post('/t/acme/query', '{"query":"insert d {n: 1}"}', { 'x-request-id': 'find-me' });
      assert.equal(res.status, 500);
      const text = await res.text();
      assert.doesNotMatch(text, /secret|NOWHERE/);
      assert.match(text, /before it sent the request on/);
      assert.equal(res.headers.get('x-request-id'), 'find-me');
    });
    assert.match(lines.join('\n'), /find-me/);
    assert.equal(bad.seen.length, 0);
  }
});

test('options that say nothing sensible are refused as the Worker loads', () => {
  const token = () => TOKEN;
  for (const [options, why] of [
    [undefined, /`object` is a binding's name/],
    [{ token }, /`object` is a binding's name/],
    [{ object: 'TENANT' }, /says who may come in/],
    [{ object: 'TENANT', token: TOKEN }, /`token` is a function/],
    [{ object: 'TENANT', token, claims: {} }, /`claims` is a function/],
    [{ object: 'TENANT', token, origins: 'https://a.example' }, /`origins` is a list of origins/],
    [{ object: 'TENANT', token, origin: ['https://a.example'] }, /no option `origin`/],
  ]) {
    assert.throws(() => front(options), why);
  }
});

test('only what is plainly a read is taken for one', () => {
  const body = (o) => new TextEncoder().encode(typeof o === 'string' ? o : JSON.stringify(o));
  const reads = (o, path = '/query') => onlyReads('POST', path, body(o));
  assert.ok(reads({ query: 'get d where n = $1', params: [1] }));
  assert.ok(reads({ query: '\n  SELECT * FROM d', params: [] }));
  assert.ok(reads('{ "query" : "get d where t = \'a \\"b\\" \\\\\'", "params": []}'));
  assert.ok(reads('{"query":"get d"}\n\n{"query":"select n from d"}\n', '/batch'));
  assert.ok(reads({ params: [], query: 'get d' }));
  assert.ok(reads({ sql: 'get d' }));
  for (const query of ['-- a note\nget d', '# a note\n\n  -- and one\r\n\tselect * from d']) assert.ok(reads({ query }), query);
  for (const query of ['collections', 'statements', 'describe d', 'explain get d']) assert.ok(reads({ query }), query);
  for (const [o, path] of [
    [{ query: 'put d {n: 1}' }],
    [{ query: 'getaway' }],
    [{ query: 'call read_only $1', params: [{}] }],
    // A comment that names a read, and one the lexer knows none of.
    [{ query: '-- get d\nput d {n: 1}' }],
    [{ query: '# get d' }],
    [{ query: '/* a note */ get d' }],
    [{ query: 'with x as (get d) insert d {n: 1}' }],
    [{ query: 7 }],
    [{ params: [] }],
    // The server takes `query` over `sql`, and refuses either given twice.
    [{ sql: 'get d', query: 'del d' }],
    ['{"q\\u0075ery":"del d"}'],
    ['{"query":"get d'],
    ['null'],
    ['not JSON'],
    [''],
    ['{"query":"get d"}\n{"query":"del d"}', '/batch'],
    ['\n\n', '/batch'],
    [{ query: 'get d' }, '/_schema/apply'],
    [{ query: 'get d' }, '/elsewhere'],
  ]) {
    assert.equal(reads(o, path), false, JSON.stringify(o));
  }
  assert.ok(onlyReads('GET', '/_schema'));
});
