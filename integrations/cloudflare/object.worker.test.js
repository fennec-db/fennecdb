// The object and the Worker in front of it under `wrangler dev`, workerd
// running both (test-object/): the official JavaScript and Python clients,
// unchanged, against them; the storage kept across a restart; the object
// reset at the points a write can be lost or made twice; clients that leave;
// and a page and its signed-in user. Needs ./fennec.wasm (make wasm-object)
// and wrangler (npm ci).

import { after, before, test } from 'node:test';
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { access, mkdtemp, readFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { promisify } from 'node:util';
import { connect } from '../../web/http.js';
import { serve } from './dev.mjs';
import { binaries, start as startServer } from './entry/cluster.mjs';

const there = (file) => access(new URL(file, import.meta.url)).then(() => true, () => false);
const skip = !(await there('./fennec.wasm'))
  ? 'no integrations/cloudflare/fennec.wasm (make wasm-object)'
  : !(await there('./node_modules/.bin/wrangler')) && 'no wrangler (npm ci)';
if (skip && process.env.CI) throw new Error(`object.worker.test.js cannot run: ${skip}`);

const TOKEN = 'f'.repeat(64);
const PAGE = 'https://app.example';
const JWT_SECRET = 'a test secret of no account: 0123456789';
const NOTES = 'create collection notes (owner text @hash, body text, n int)';
const MINE = 'create statement my_notes($n int = 20) claims (sub text) as get notes select id, body where owner = $jwt.sub order by id limit $n';
const ADD = 'create statement add_note($body text) claims (sub text) as insert notes {owner: $jwt.sub, body: $body} returning id';

let state;
let w;
/** A fennec-server beside, where one is built: the clients' tour goes to both, and is answered the same. */
let server = null;
const start = async () => (w = await serve('test-object', state, { FENNEC_HTTP_TOKEN: TOKEN, JWT_SECRET, PAGE }));
const db = (name, token = TOKEN, opts = {}) => connect(`${w.url}/t/${name}`, { token, ...opts });
/** One request as it is, `path` after the database's name. */
const raw = async (name, path, body, headers = {}, method = 'POST') => {
  const res = await fetch(`${w.url}/t/${name}${path}`, { method, body, headers: { authorization: `Bearer ${TOKEN}`, ...headers } });
  const text = await res.text();
  return { status: res.status, headers: res.headers, text, json: text ? JSON.parse(text) : null };
};
const refusal = (p) => p.then((r) => assert.fail(`answered ${JSON.stringify(r)}`), (e) => e);

before(async () => {
  if (skip) return;
  state = await mkdtemp(join(tmpdir(), 'fennecdb-object-'));
  await start();
  const { server: binary } = binaries();
  if (await access(binary).then(() => true, () => false)) server = await startServer(binary, ['--http', '127.0.0.1:0', '--http-token', TOKEN, '--auth-delay', '0']);
  else if (process.env.CI) throw new Error('object.worker.test.js cannot run: no debug fennec-server (cargo build -p fennec-server)');
}, { timeout: 120_000 });
after(async () => {
  await server?.stop();
  await w?.stop();
  if (state) await rm(state, { recursive: true, force: true });
});

/** What the official JavaScript client is answered, call by call, but the histories an object has none of. */
async function tour(url) {
  const c = connect(url, { token: TOKEN });
  const said = [];
  const ask = async (p) => {
    const got = await p.then(
      (r) => r,
      (e) => ({ refused: e.message, ...e }),
    );
    said.push(JSON.parse(JSON.stringify(got, (k, v) => (k === 'history' ? undefined : v))));
    return got;
  };
  await ask(c.run(NOTES));
  await ask(c.run(NOTES));
  await ask(c.run('put notes {owner: $1, body: $2, n: 1} returning id', ['alice', 'a "quoted" line\nand ğ 😀']));
  await ask(c.rows('get notes'));
  await ask(c.from('notes').insert({ owner: 'bob', n: 2 }));
  await ask(c.from('notes').select('n').where('owner', '=', 'alice').rows());
  await ask(c.from('notes').where({ owner: 'bob' }).update({ n: 3 }));
  await ask(c.batch([['put notes {owner: $1, n: 2}', ['bob']], ['get notes count']]));
  await ask(c.batch([['put notes {n: 3}'], ['put nowhere {n: 1}']]));
  await ask(c.batch([c.from('notes').select('id'), c.from('notes').where({ n: 2 })]));
  for (let i = 0; i < 2; i++) await ask(c.run('put notes {n: 4}', [], { idempotencyKey: 'once' }));
  await ask(c.run('put notes {n: 5}', [], { idempotencyKey: 'once' }));
  await ask(c.withIdempotencyKey('twice').from('notes').insert({ n: 6 }));
  await ask(c.run("set notes {n: 9} where owner = 'nobody' require 1 else 'no such owner'"));
  await ask(c.run(MINE));
  await ask(c.statements());
  await ask(c.call('my_notes', {}, { claims: { sub: 'bob' } }));
  await ask(c.call('my_notes', { n: 'x' }, { claims: { sub: 'bob' } }));
  await ask(c.call('my_notes', {}));
  await ask(c.schemas());
  const code = { format: 1, collections: [{ name: 'tasks', fields: [{ name: 'title', type: 'text' }] }] };
  for (const mode of ['follow', 'plan', 'apply', 'apply', 'follow']) await ask(c.checkSchema(code, mode));
  await ask(c.checkSchema({ ...code, collections: [{ name: 'tasks', fields: [{ name: 'title', type: 'int' }] }] }, 'apply'));
  await ask(connect(url, { token: 'x'.repeat(64) }).run('get notes'));
  // A live query that asks again.
  const seen = [];
  const stop = c.live('get notes where owner = $1 select n order n', (rows) => seen.push(rows.map((r) => r.n).join()), { params: ['carol'], poll: 100 });
  const until = async (what) => {
    while (seen.at(-1) !== what) await new Promise((go) => setTimeout(go, 20));
  };
  await until('');
  await c.run("put notes {owner: 'carol', n: 7}");
  await until('7');
  stop();
  return said;
}

test('the official JavaScript client, unchanged, is answered as by a server', { skip, timeout: 120_000 }, async () => {
  const said = await tour(`${w.url}/t/js`);
  assert.deepEqual(said[2], { rows: [{ id: 1 }], seq: 2, replayed: false });
  assert.deepEqual(said[3], [{ id: 1, owner: 'alice', body: 'a "quoted" line\nand ğ 😀', n: 1 }]);
  assert.deepEqual(said.filter((s) => s.refused).map((s) => s.status), [409, 404, 422, 412, 400, 403, 401]);
  if (server) assert.deepEqual(said, await tour(server.url));

  // What an object does not do says so, in words that name what does.
  const c = db('js');
  const streamed = await new Promise((said) => {
    const end = c.live('get notes', () => {}, { collections: ['notes'], onError: (e) => (end(), said(e)) });
  });
  assert.equal(streamed.status, 501);
  assert.match(streamed.message, /each asking is a request: live\(query, cb, \{ poll: 30000 \}\)/);
  const held = await refusal(c.run('del notes where n = 99', [], { wait: 1000 }));
  assert.deepEqual([held.status, held.message.slice(0, 11)], [501, 'Fennec-Wait']);
  const near = await refusal(connect(`${w.url}/t/js`, { token: TOKEN, reads: 'nearest' }).from('notes').rows());
  assert.deepEqual([near.status, near.message.slice(0, 11)], [501, 'Fennec-Read']);
});

test('the official Python client, unchanged, is answered as by a server', { skip, timeout: 120_000 }, async () => {
  const script = `
import json, sys
from fennecdb import Client, FennecError
db = Client(sys.argv[1], token=sys.argv[2])
said = []
def ask(f):
    try:
        said.append([f(), db.replayed])
    except FennecError as e:
        said.append([e.status, str(e), e.at, e.completed, e.reason, e.retry_after])
NOTES, MINE = sys.argv[3:]
ask(lambda: db.query(NOTES))
ask(lambda: db.query("put notes {owner: $1, n: $2} returning id", ["alice", 9007199254740993]))
said.append(db.seq)
ask(lambda: list(db.collection("notes").select("n").where("owner", "alice").rows()))
ask(lambda: db.collection("notes").insert({"owner": "bob", "n": 2}))
ask(lambda: db.batch([("put notes {owner: $1}", ["bob"]), ("get notes count", [])]))
ask(lambda: db.batch([("put notes {n: 1}", []), ("put nowhere {n: 1}", [])]))
for _ in range(2):
    ask(lambda: db.query("put notes {n: 1}", idempotency_key="k"))
ask(lambda: db.query("put notes {n: 2}", idempotency_key="k"))
ask(lambda: db.query(MINE))
ask(lambda: db.call("my_notes", {}, claims={"sub": "bob"}))
ask(lambda: db.query("get nowhere"))
ask(lambda: db.query("nonsense"))
ask(lambda: db.query("set notes {n: 9} where n = 77 require 1 else 'no such note'"))
print(json.dumps(said))
`;
  const tour = async (url) => {
    const { stdout } = await promisify(execFile)('python3', ['-c', script, url, TOKEN, NOTES, MINE], {
      env: { ...process.env, PYTHONPATH: new URL('../python', import.meta.url).pathname, PYTHONDONTWRITEBYTECODE: '1' },
    });
    return stdout;
  };
  const said = await tour(`${w.url}/t/py`);
  // As the text it printed: the int is past what a number here holds.
  assert.match(said, /\[\{"n": 9007199254740993\}\]/);
  assert.match(said, /"no such note"/);
  if (server) {
    // A database of its own there: the last test's is in this one's place.
    const own = await startServer(binaries().server, ['--http', '127.0.0.1:0', '--http-token', TOKEN, '--auth-delay', '0']);
    try {
      assert.equal(said, await tour(own.url));
    } finally {
      await own.stop();
    }
  }
});

test('a page of the app calls named statements as its user, and does nothing else', { skip, timeout: 120_000 }, async () => {
  const b64 = (o) => Buffer.from(typeof o === 'string' ? o : JSON.stringify(o)).toString('base64url');
  const token = (claims, { secret = JWT_SECRET, alg = 'HS256' } = {}) => {
    const text = `${b64({ alg, typ: 'JWT' })}.${b64({ aud: 'pages', exp: Math.floor(Date.now() / 1000) + 60, ...claims })}`;
    return `${text}.${createHmac('sha256', secret).update(text).digest('base64url')}`;
  };
  const owner = db('pages');
  for (const text of [NOTES, MINE, ADD]) await owner.run(text);

  // A browser asks first, and is answered for the app's own origin alone.
  const ask = (origin) =>
    fetch(`${w.url}/t/pages/query`, { method: 'OPTIONS', headers: { origin, 'access-control-request-method': 'POST', 'access-control-request-headers': 'authorization,content-type,idempotency-key' } });
  const yes = await ask(PAGE);
  assert.deepEqual([yes.status, yes.headers.get('access-control-allow-origin')], [204, PAGE]);
  assert.match(yes.headers.get('access-control-allow-headers'), /idempotency-key/);
  const no = await ask('https://elsewhere.example');
  assert.deepEqual([no.status, no.headers.get('access-control-allow-origin')], [401, null]);

  const [alice, bob] = ['alice', 'bob'].map((sub) => db('pages', token({ sub })));
  assert.deepEqual((await alice.call('add_note', { body: 'hers' })).rows, [{ id: 1 }]);
  assert.deepEqual((await bob.call('add_note', { body: 'his' })).rows, [{ id: 2 }]);
  assert.deepEqual((await alice.call('my_notes', {})).rows, [{ id: 1, body: 'hers' }]);
  // Two users' one key is two keys.
  for (const [who, id] of [[alice, 3], [bob, 4], [alice, 3]]) {
    assert.deepEqual((await who.call('add_note', { body: 'k' }, { idempotencyKey: 'k' })).rows, [{ id }]);
  }
  // The five ways round.
  for (const [text, params, status] of [
    ['get notes', [], 403],
    ["call my_notes $1 as {sub: 'bob'}", [{}], 403],
    ['call my_notes $1; get notes', [{}], 400],
    ['call my_notes $1', [{ sub: 'bob' }], 400],
    ['call nothing $1', [{}], 404],
  ]) {
    const e = await refusal(alice.run(text, params));
    assert.equal(e.status, status, `${text}: ${e.message}`);
  }
  assert.equal((await refusal(alice.checkSchema({ format: 1, collections: [] }, 'apply'))).status, 403);
  // Tokens that are nobody's: another secret's, another database's, one past
  // its time, one with no signature, one that is no token.
  for (const bad of [token({ sub: 'alice' }, { secret: 'another' }), token({ sub: 'alice', aud: 'js' }), token({ sub: 'alice', exp: 1 }), `${b64({ alg: 'none' })}.${b64({ sub: 'alice', aud: 'pages', exp: 9e9 })}.`, 'a.b.c', '']) {
    assert.equal((await raw('pages', '/query', '{"query":"call my_notes"}', { authorization: `Bearer ${bad}` })).status, 401, bad);
  }
});

test('an object reset under a request: a write is made once or said unknown, a keyed one and a read go through', { skip, timeout: 120_000 }, async () => {
  const c = db('resets');
  await c.run('create collection d (n int @hash)');
  let n = 0;
  const count = async (k) => (await c.rows('get d count where n = $1', [k]))[0].count;
  // Where it goes: its answer made; its write handed to the storage, and one
  // to three milliseconds on.
  for (const at of ['reset=answered', 'reset=run', 'reset=run&after=1', 'reset=run&after=2', 'reset=run&after=3']) {
    const plain = ++n;
    const lost = await raw('resets', `/query?${at}&n=${plain}`, `{"query":"put d {n: ${plain}}"}`);
    assert.deepEqual([lost.status, lost.json.outcome, lost.headers.get('retry-after')], [500, 'unknown', null], lost.text);
    assert.match(lost.json.error, /^the database was reset before it answered \(reset by the test\): the request may have run\. Read it back/);
    const there = await count(plain);
    assert.ok(at === 'reset=answered' ? there === 1 : there <= 1, `${at}: ${there}`);
    const once = ++n;
    const kept = await raw('resets', `/query?${at}&n=${once}`, `{"query":"put d {n: ${once}}"}`, { 'idempotency-key': `k${once}` });
    assert.deepEqual([kept.status, kept.text], [200, '{"affected":1}']);
    if (at === 'reset=answered') assert.equal(kept.headers.get('idempotent-replayed'), 'true');
    assert.equal(await count(once), 1, at);
    const read = await raw('resets', `/query?${at}&n=${++n}`, '{"query":"get d count"}');
    assert.deepEqual([read.status, read.json.length], [200, 1]);
  }
});

test('over its binding the official client sends a read of its builder and a keyed write again, and nothing else', { skip, timeout: 120_000 }, async () => {
  const ask = async (call, n, reset) => {
    const res = await fetch(`${w.url}/over-binding`, { method: 'POST', body: JSON.stringify({ name: 'bound', call, n, reset }) });
    return res.json();
  };
  assert.deepEqual(await ask('begin'), { sent: 1, answer: { message: 'collection `notes` created' } });
  assert.deepEqual(await ask('note', 1), { sent: 2, answer: [{ id: 1, title: 'note 1' }] });
  // The object reset once each first try had run, its answer lost: the write
  // under a key and the builder's read go again, and one note is made.
  assert.deepEqual(await ask('note', 2, 'answered'), { sent: 4, answer: [{ id: 2, title: 'note 2' }, { id: 1, title: 'note 1' }] });
  // Anything else goes once, and what is thrown is the runtime's own: no
  // status, and no word of whether the request ran, which the write did.
  for (const call of ['text', 'write']) assert.deepEqual(await ask(call, 3, 'answered'), { sent: 1, thrown: { message: 'reset by the test' } }, call);
  assert.deepEqual(await db('bound').rows('get notes where title = "note 3" count'), [{ count: 1 }]);
  const [code, readme] = await Promise.all(['example-object/binding.js', 'README.md'].map((f) => readFile(new URL(f, import.meta.url), 'utf8')));
  assert.ok(readme.includes(code.slice(code.indexOf('import '))), 'README.md does not hold example-object/binding.js');
});

test('writers through resets lose nothing they were answered for, and make nothing twice', { skip, timeout: 180_000 }, async () => {
  const c = db('storm');
  await c.run('create collection d (n int @hash)');
  const writes = [];
  let n = 0;
  let left = 0;
  // Each write in a hundred resets the object it lands on, at some moment of
  // its own; others leave before they are answered.
  await Promise.all(
    Array.from({ length: 8 }, async (_, who) => {
      for (let i = 0; i < 60; i++) {
        const w1 = { n: ++n, told: 'maybe', keyed: who % 2 === 1 };
        writes.push(w1);
        const at = i % 12 === who ? `?reset=${i % 5 ? 'run' : 'answered'}&after=${i % 4}&n=${w1.n}` : '';
        const leaves = i % 7 === 3;
        try {
          const res = await fetch(`${w.url}/t/storm/query${at}`, {
            method: 'POST',
            body: `{"query":"put d {n: ${w1.n}}"}`,
            headers: { authorization: `Bearer ${TOKEN}`, ...(w1.keyed && { 'idempotency-key': `k${w1.n}` }) },
            ...(leaves && { signal: AbortSignal.timeout(1 + (i % 9)) }),
          });
          const said = await res.json();
          w1.told = res.status === 200 ? 'made' : said.outcome === 'unknown' ? 'maybe' : 'not';
          if (w1.told === 'not') assert.ok(res.status === 503 && said.retry_after > 0, `${res.status} ${said.error}`);
        } catch (e) {
          if (!leaves) throw e;
          left++;
        }
      }
    }),
  );
  const found = new Map();
  for (const { n: k } of await c.rows('get d select n limit 100000')) found.set(k, (found.get(k) ?? 0) + 1);
  for (const { n: k, told, keyed } of writes) {
    const times = found.get(k) ?? 0;
    assert.ok(told === 'made' ? times === 1 : told === 'not' ? times === 0 : times <= 1, `write ${k}, ${keyed ? 'keyed' : 'plain'}, told ${told}, is there ${times} times`);
  }
  const told = (what) => writes.filter((x) => x.told === what).length;
  assert.ok(told('made') > 300 && told('maybe') > left, `${told('made')} made, ${told('maybe')} unknown, ${left} left`);
});

test('a database past its memory refuses what it has no room for, and answers on', { skip, timeout: 180_000 }, async () => {
  const c = db('small', TOKEN, { retry: false });
  await c.run('create collection d (n int, body text)');
  const made = [];
  let refused = 0;
  // Two and a half times what its memory may grow to.
  for (let i = 0; i < 160; i++) {
    const e = await c.run('put d {n: $1, body: $2}', [i, String.fromCharCode(97 + (i % 26)).repeat(400_000)]).then(() => (made.push(i), null), (e) => e);
    if (!e) continue;
    refused++;
    assert.ok([500, 503, 507].includes(e.status) && e.outcome === undefined, `${e.status} ${e.outcome} ${e.message}`);
  }
  assert.ok(made.length >= 5 && refused > 0, `${made.length} made, ${refused} refused`);
  assert.deepEqual((await c.rows('get d select n order n')).map((r) => r.n), made);
});

test("the example's Worker is a database a tenant behind one token, and is the README's", { skip, timeout: 120_000 }, async () => {
  const dir = await mkdtemp(join(tmpdir(), 'fennecdb-object-'));
  const own = await serve('example-object', dir, { FENNEC_HTTP_TOKEN: TOKEN });
  try {
    const at = (name, token = TOKEN) => connect(`${own.url}/t/${name}`, { token });
    await at('acme').run('create collection notes (title text @text, n int)');
    await at('acme').from('notes').insert({ title: 'a first note', n: 1 });
    assert.deepEqual((await at('acme').rows('get notes match title "note"')).map((r) => [r.id, r.title, r.n]), [[1, 'a first note', 1]]);
    assert.equal((await refusal(at('globex').rows('get notes'))).status, 404);
    assert.equal((await refusal(at('acme', 'x'.repeat(64)).rows('get notes'))).status, 401);
  } finally {
    await own.stop();
    await rm(dir, { recursive: true, force: true });
  }
  const [code, readme] = await Promise.all(['example-object/worker.js', 'README.md'].map((f) => readFile(new URL(f, import.meta.url), 'utf8')));
  const pasted = code.slice(code.indexOf('import ')).replace("'../object.js'", "'@fennecdb/cloudflare/object'");
  assert.ok(readme.includes(pasted), `README.md does not hold the example:\n${pasted}`);
});

test('what the objects stored is there after a restart', { skip, timeout: 180_000 }, async () => {
  const read = async () => ({
    js: await db('js').rows('get notes order id'),
    py: (await raw('py', '/query', '{"query":"get notes order id"}')).text,
    schema: (await raw('pages', '/_schema', undefined, {}, 'GET')).text,
    storm: (await db('storm').rows('get d count'))[0].count,
    keyed: (await raw('js', '/query', '{"query":"put notes {n: 4}","params":[]}', { 'idempotency-key': 'once' })).headers.get('idempotent-replayed'),
    statements: (await db('pages').statements()).map((s) => s.name),
    empty: (await raw('nobody', '/query', '{"query":"collections"}')).text,
  });
  const before = await read();
  assert.deepEqual([before.js.length > 0, before.keyed, before.statements, before.empty], [true, 'true', ['add_note', 'my_notes'], '[]']);
  await w.stop();
  await start();
  assert.deepEqual(await read(), before);
  assert.equal((await raw('js', '/_health', undefined, {}, 'GET')).text, '{"ok":true}');
});
