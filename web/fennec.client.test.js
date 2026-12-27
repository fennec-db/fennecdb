// `@fennecdb/web/client` (web/client.js): the HTTP client and the builder
// without the engine. A bundler's output for a page that imports it is the
// modules it reaches, so those are held to the three of the client --
// none of them the module's glue, persistence, files or the sync layer --
// and its live queries to a server's subscription stream, scripted here
// (web/fennec.sync.test.js runs them against a real fennec-server).

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import { inspect } from 'node:util';
import * as client from './client.js';
import * as fennec from './fennec.js';

/** Every module `entry` reaches through its static imports, by file name. */
async function graph(entry) {
  const seen = new Map();
  const visit = async (name) => {
    if (seen.has(name)) return;
    const text = await readFile(new URL(`./${name}`, import.meta.url), 'utf8');
    seen.set(name, text);
    for (const m of text.matchAll(/^(?:import|export)\b[^;]*?\bfrom\s+'\.\/([^']+)'/gm)) await visit(m[1]);
    for (const m of text.matchAll(/\bimport\s*\(\s*['"]\.\/([^'"]+)['"]/g)) await visit(m[1]);
  };
  await visit(entry);
  return seen;
}

test('the client reaches the builder and the HTTP client, and nothing of the engine', async () => {
  const modules = await graph('client.js');
  assert.deepEqual([...modules.keys()].sort(), ['builder.js', 'client.js', 'http.js']);
  for (const [name, text] of modules) {
    // Comments may name them; the code may not.
    const code = text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');
    for (const word of ['WebAssembly', 'fennec_query', 'fennec_open', 'FennecSync', 'indexedDB', 'getDirectory', 'fennec.wasm', 'class Fennec ']) {
      assert.ok(!code.includes(word), `${name} holds ${word}`);
    }
  }
  // And fennec.js reaches the same two, so the classes are one.
  assert.deepEqual([...(await graph('fennec.js')).keys()].sort(), ['builder.js', 'fennec.js', 'http.js']);
});

test("fennec.js's one static block is Fennec's, so an app bundling connect through it drops the rest", async () => {
  // A static block runs as the module loads: a bundler keeps it, its class
  // and all that reaches. FennecFile's look at a name its worker keeps was
  // one, which kept the class in an app that opens no file (esbuild: 2.0 KB).
  const code = (await readFile(new URL('./fennec.js', import.meta.url), 'utf8'))
    .replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');
  // Each block by the class declared last before it.
  const blocks = [...code.matchAll(/^\s*static\s*\{/gm)].map(
    (m) => [...code.slice(0, m.index).matchAll(/^(?:export\s+)?class\s+(\w+)/gm)].at(-1)?.[1],
  );
  assert.deepEqual(blocks, ['Fennec']);
});

test('the client exports what fennec.js does of it, the same objects', () => {
  assert.deepEqual(Object.keys(client).sort(), [
    'Call', 'FennecError', 'FennecHttp', 'Param', 'Query', 'and', 'bucket', 'call', 'connect', 'countDistinct', 'distance', 'expr', 'first', 'from', 'inc', 'last', 'not', 'or', 'param', 'raw', 'sseEvents',
  ]);
  for (const [name, value] of Object.entries(client)) assert.equal(value, fennec[name], name);
  assert.equal(client.from('docs').where('year', 2024).toFennecQL()[0], 'get docs where year = $1');
});

/**
 * A server's subscription streams, scripted: `fetch` answers `/query` from
 * `rows()`, and each `GET /<c>/changes` with a stream `emit` writes events
 * into. A `this` other than the global object is refused, as a browser's
 * own `fetch` refuses it.
 */
function scripted(rows) {
  const streams = [];
  const queries = [];
  function fetch(url, init = {}) {
    if (this !== undefined && this !== globalThis) throw new TypeError('Illegal invocation');
    const u = new URL(url);
    if (init.method === 'POST') {
      queries.push(JSON.parse(init.body));
      return Promise.resolve(new Response(JSON.stringify(rows()), { status: 200 }));
    }
    let push;
    const body = new ReadableStream({
      start(c) {
        push = c;
      },
    });
    const s = {
      path: u.pathname,
      search: u.search,
      auth: init.headers?.authorization,
      emit: (name, data) => push.enqueue(new TextEncoder().encode(`event: ${name}\ndata: ${JSON.stringify(data)}\n\n`)),
      end: () => push.close(),
    };
    init.signal?.addEventListener('abort', () => {
      s.aborted = true;
      try {
        push.error(new DOMException('aborted', 'AbortError'));
      } catch {
        /* closed */
      }
    });
    streams.push(s);
    return Promise.resolve(new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } }));
  }
  return { fetch, streams, queries };
}

const tick = () => new Promise((r) => setTimeout(r, 5));
const until = async (f, tries = 200) => {
  for (let i = 0; i < tries && !f(); i++) await tick();
  assert.ok(f(), 'timed out');
};

test('a live query over HTTP runs once every stream is seeded, and again on a write', async () => {
  let n = 1;
  const server = scripted(() => [{ id: 1, n }]);
  const db = client.connect('http://db.test/', { token: 't', fetch: server.fetch });
  const seen = [];
  const q = db.from('docs').where('n', '>', 0).lookup('notes', { on: 'doc' });
  const stop = db.live(q, (rows) => seen.push(rows[0].n));
  await until(() => server.streams.length === 2);
  // A stream a collection the query reads, of a shape that holds nothing.
  assert.deepEqual(server.streams.map((s) => s.path).sort(), ['/docs/changes', '/notes/changes']);
  for (const s of server.streams) {
    assert.equal(s.search, '?select=id&where=false');
    assert.equal(s.auth, 'Bearer t');
  }
  // The first rows wait for both seeds.
  server.streams[0].emit('seed', { seq: 1, rows: [] });
  await tick();
  assert.deepEqual(seen, []);
  server.streams[1].emit('seed', { seq: 1, rows: [] });
  await until(() => seen.length === 1);
  // A write to either runs it again; a burst while it runs, once more.
  n = 2;
  server.streams[1].emit('change', { seq: 2, puts: [], dels: [7], schema: false });
  await until(() => seen.length === 2);
  n = 3;
  server.streams[0].emit('change', { seq: 3, puts: [], dels: [1], schema: false });
  server.streams[0].emit('change', { seq: 4, puts: [], dels: [2], schema: false });
  server.streams[1].emit('change', { seq: 5, puts: [], dels: [3], schema: false });
  await until(() => seen.at(-1) === 3);
  await tick();
  assert.ok(seen.length <= 4, `a burst ran it ${seen.length - 2} times`);
  assert.equal(server.queries[0].query, q.toFennecQL()[0]);
  stop();
  await until(() => server.streams.every((s) => s.aborted));
  const before = seen.length;
  n = 4;
  server.queries.length = 0;
  await tick();
  assert.equal(seen.length, before);
});

test('a stream that ends is opened again, and its seed runs the query', async () => {
  let n = 1;
  const server = scripted(() => [{ id: 1, n }]);
  const db = client.connect('http://db.test', { fetch: server.fetch });
  const seen = [];
  const errors = [];
  const stop = db.live('get docs', (rows) => seen.push(rows[0].n), { collections: ['docs'], onError: (e) => errors.push(e) });
  await until(() => server.streams.length === 1);
  server.streams[0].emit('seed', { seq: 1, rows: [] });
  await until(() => seen.length === 1);
  // The server says why it ends a stream: that goes to onError, and the
  // stream is opened again, its seed running the query once more.
  server.streams[0].emit('error', { error: 'the tenant was closed on this node' });
  await until(() => errors.length === 1 && server.streams.length === 2);
  assert.match(errors[0].message, /tenant was closed/);
  n = 2;
  server.streams[1].emit('seed', { seq: 9, rows: [] });
  await until(() => seen.at(-1) === 2);
  stop();
});

// The server ends a stream at its token's `exp` with a 401 and its code,
// `token_expired`: the live query says so as an auth error and stops --
// opened again with the same token it was refused at every attempt, each
// refusal waiting longer -- for the app to open it again with a fresh one,
// told an expiry by the code alone (`errorCode`).
test("a stream ended at its token's exp is an auth error, and is not opened again", async () => {
  const server = scripted(() => [{ id: 1 }]);
  const db = client.connect('http://db.test', { token: 'old', fetch: server.fetch });
  const errors = [];
  db.live('get docs', () => {}, { collections: ['docs'], onError: (e) => errors.push(e) });
  await until(() => server.streams.length === 1);
  server.streams[0].emit('seed', { seq: 1, rows: [] });
  server.streams[0].emit('error', { error: 'the token has expired', status: 401, code: 'token_expired' });
  await until(() => errors.length === 1);
  assert.ok(errors[0] instanceof client.FennecError);
  assert.equal(errors[0].status, 401);
  assert.equal(errors[0].errorCode, 'token_expired');
  assert.match(errors[0].message, /expired/);
  await new Promise((r) => setTimeout(r, 400));
  assert.equal(server.streams.length, 1, 'opened again with the token refused');
});

// A database in a Durable Object has no streams, and says so (501): each
// loop asked it again every 15 s for good, `onError` told every time. A
// refusal that names a wait, or none, is still asked again (a 503, a 500).
test('a server without streams is told to onError once, and not asked again', async (t) => {
  const clock = backoffs(t);
  let status = 501;
  const asked = [];
  const fetch = async (url) => {
    asked.push(new URL(url).pathname);
    return new Response('{"error":"change streams are a fennec-server\'s"}', { status, headers: { 'content-type': 'application/json' } });
  };
  const db = client.connect('http://db.test', { fetch, retry: false });
  const never = () => assert.fail('called back');
  const loops = {
    live: (onError) => db.live(db.from('docs').lookup('notes', { on: 'doc' }), never, { onError }),
    subscribe: (onError) => db.subscribe('docs', {}, never, { onError, onState: never }),
    poll: (onError) => db.live('get docs', never, { poll: 250, onError }),
  };
  for (const [name, start] of Object.entries(loops)) {
    asked.length = clock.waits.length = 0;
    const errors = [];
    t.after(start((e) => errors.push(e)));
    await until(() => errors.length > 0);
    for (let i = 0; i < 20; i++) await tick();
    assert.equal(errors.length, 1, `${name} told ${errors.length} times`);
    assert.ok(errors[0] instanceof client.FennecError);
    assert.equal(errors[0].status, 501);
    assert.match(errors[0].message, /change streams are a fennec-server's$/);
    // live's two streams were asked at once, each once.
    assert.deepEqual(asked, { live: ['/docs/changes', '/notes/changes'], subscribe: ['/docs/changes'], poll: ['/query'] }[name]);
    // The poll's own round, which finds it stopped.
    assert.deepEqual(clock.waits, name === 'poll' ? [250] : []);
  }
  for (status of [500, 503]) {
    const errors = [];
    const stop = db.subscribe('docs', {}, never, { onError: (e) => errors.push(e) });
    t.after(stop);
    await until(() => errors.length > 2);
    stop();
  }
});

// Between two tries each loop waited its whole wait out, stopped or not: a
// program that was done with its live query ran on for up to 15 s more, or as
// long as the server's `Retry-After` or its own `poll` said. Here an hour.
test('a program ends once its live queries are stopped, whatever they were waiting for', async () => {
  const program = `
    const { connect } = await import(${JSON.stringify(new URL('./client.js', import.meta.url).href)});
    const fetch = async (url, init) =>
      init?.method === 'POST' ? new Response('[]') : new Response('{"error":"busy"}', { status: 503, headers: { 'retry-after': '3600' } });
    const db = connect('http://db.test', { fetch, retry: false });
    for (const start of [
      (told) => db.live('get docs', () => {}, { collections: ['docs'], onError: told }),
      (told) => db.subscribe('docs', {}, () => {}, { onError: told }),
      (told) => db.live('get docs', told, { poll: 3600000 }),
    ]) {
      let stop;
      await new Promise((told) => (stop = start(told)));
      // The loop goes on to its wait before a timer fires.
      await new Promise((r) => setTimeout(r));
      stop();
    }
    console.log('stopped');`;
  const child = spawn(process.execPath, ['--input-type=module', '-e', program], { stdio: ['ignore', 'pipe', 'inherit'] });
  let said = '';
  child.stdout.on('data', (d) => (said += d));
  const late = setTimeout(() => child.kill('SIGKILL'), 30000);
  const [code, signal] = await once(child, 'close');
  clearTimeout(late);
  assert.equal(said, 'stopped\n');
  assert.deepEqual([code, signal], [0, null], 'it ran on once all three were stopped');
});

// A shape's subscription through the client: Trellis and its tests each
// carried a reader of their own, the client keeping its own to itself.
test('subscribe hands a shape its seed and changes, opens it again, and stops at a 401', async () => {
  const server = scripted(() => []);
  const db = client.connect('http://db.test', { token: 't', fetch: server.fetch });
  const events = [];
  const errors = [];
  const states = [];
  const stop = db.subscribe('tasks', { team: 'eq.design', select: ['id', 'title'] }, (ev) => events.push(ev), {
    onError: (e) => errors.push(e),
    onState: (s) => states.push(s),
  });
  await until(() => server.streams.length === 1);
  assert.equal(server.streams[0].path, '/tasks/changes');
  assert.equal(server.streams[0].search, '?team=eq.design&select=id%2Ctitle');
  assert.equal(server.streams[0].auth, 'Bearer t');
  server.streams[0].emit('seed', { seq: 3, rows: [{ id: 1, title: 'a' }] });
  server.streams[0].emit('change', { seq: 4, puts: [{ id: 2, title: 'b' }], dels: [1], schema: false });
  await until(() => events.length === 2);
  assert.deepEqual(events, [
    { type: 'seed', seq: 3, rows: [{ id: 1, title: 'a' }], part: 0, more: false },
    { type: 'change', seq: 4, puts: [{ id: 2, title: 'b' }], dels: [1], schema: false },
  ]);
  // The server says why a stream ends: told, and the stream opened again.
  server.streams[0].emit('error', { error: 'the tenant was closed on this node' });
  await until(() => server.streams.length === 2);
  assert.match(errors[0].message, /tenant was closed/);
  // A long seed in parts: each handed on with its number, `open` once.
  server.streams[1].emit('seed', { seq: 9, rows: [{ id: 2, title: 'b' }], more: true });
  server.streams[1].emit('seed', { seq: 9, part: 1, rows: [{ id: 3, title: 'c' }] });
  await until(() => events.length === 4);
  assert.deepEqual(events.slice(2), [
    { type: 'seed', seq: 9, rows: [{ id: 2, title: 'b' }], part: 0, more: true },
    { type: 'seed', seq: 9, rows: [{ id: 3, title: 'c' }], part: 1, more: false },
  ]);
  assert.deepEqual(states, ['open', 'retry', 'open']);
  // Ended at its token's exp: an auth error, and not opened again.
  server.streams[1].emit('error', { error: 'the token has expired', status: 401, code: 'token_expired' });
  await until(() => errors.length === 2);
  assert.equal(errors[1].status, 401);
  assert.equal(errors[1].errorCode, 'token_expired');
  assert.equal(errors[0].errorCode, undefined, 'a stream ended for the tenant names no code');
  await new Promise((r) => setTimeout(r, 400));
  assert.equal(server.streams.length, 2);
  stop();
  assert.throws(() => db.subscribe('tasks', { since: '3' }, () => {}), /since/);
  assert.throws(() => db.subscribe('tasks', {}, null), /onEvent/);
});

/**
 * The waits a stream's loop asks for (250 ms to 15 s), each written down and
 * run at once, and `performance.now` moved on by `skew` ms: a stream's count
 * of attempts starts again once it stayed open `PROVED_MS` by that clock.
 */
function backoffs(t) {
  const real = globalThis.setTimeout;
  const clock = { waits: [], skew: 0 };
  globalThis.setTimeout = (fn, ms, ...args) => {
    if (!(ms >= 250 && ms <= 15000)) return real(fn, ms, ...args);
    clock.waits.push(ms);
    return real(fn, 0, ...args);
  };
  const now = performance.now.bind(performance);
  performance.now = () => now() + clock.skew;
  t.after(() => {
    globalThis.setTimeout = real;
    delete performance.now;
  });
  return clock;
}

test('a stream that seeds and ends at once is opened again later each time; one open past a keep-alive starts the count again', async (t) => {
  const clock = backoffs(t);
  const server = scripted(() => []);
  const db = client.connect('http://db.test', { fetch: server.fetch });
  const stops = [db.live('get docs', () => {}, { collections: ['docs'] }), db.subscribe('tasks', {}, () => {})];
  // Each of the two, seeded and ended at once three times: 250, 500, 1000.
  // Started again at the seed, as before, each waited 250 ms for good.
  const each = (c) => server.streams.filter((s) => s.path === `/${c}/changes`);
  for (let n = 1; n <= 3; n++) {
    await until(() => each('docs').length === n && each('tasks').length === n);
    for (const c of ['docs', 'tasks']) {
      each(c)[n - 1].emit('seed', { seq: n, rows: [] });
      each(c)[n - 1].end();
    }
  }
  await until(() => each('docs').length === 4 && each('tasks').length === 4);
  assert.deepEqual(clock.waits.sort((a, b) => a - b), [250, 250, 500, 500, 1000, 1000]);
  // Open past one keep-alive, whatever it was sent: 250 again.
  clock.skew += 20000;
  clock.waits.length = 0;
  for (const c of ['docs', 'tasks']) each(c)[3].end();
  await until(() => each('docs').length === 5 && each('tasks').length === 5);
  assert.deepEqual(clock.waits, [250, 250]);
  for (const stop of stops) stop();
});

test("a callback that throws is the page's error, never the stream's: opened again after onError threw, not after onEvent did", async (t) => {
  const reported = [];
  // Node has none: a throw handed on would be an uncaught exception.
  globalThis.reportError = (e) => reported.push(e);
  t.after(() => delete globalThis.reportError);
  const server = scripted(() => []);
  const db = client.connect('http://db.test', { fetch: server.fetch });
  const bug = () => {
    throw new Error("the app's own bug");
  };
  // live(): an onError that threw stopped the collection's stream for good.
  const stop = db.live('get docs', () => {}, { collections: ['docs'], onError: bug });
  await until(() => server.streams.length === 1);
  server.streams[0].emit('error', { error: 'the tenant was closed on this node' });
  await until(() => server.streams.length === 2);
  assert.equal(reported.length, 1);
  stop();
  // subscribe(): an onEvent or onState that threw was taken for the
  // stream's error, the stream opened and seeded again.
  const errors = [];
  const events = [];
  let once = true;
  const onEvent = (ev) => {
    events.push(ev.type);
    if (once) (once = false), bug();
  };
  const stop2 = db.subscribe('tasks', {}, onEvent, { onError: (e) => errors.push(e), onState: bug });
  await until(() => server.streams.length === 3);
  server.streams[2].emit('seed', { seq: 1, rows: [] });
  server.streams[2].emit('change', { seq: 2, puts: [], dels: [1], schema: false });
  await until(() => events.length === 2);
  await tick();
  assert.deepEqual(errors, []);
  assert.equal(server.streams.length, 3, 'not opened again');
  assert.ok(!server.streams[2].aborted);
  assert.equal(reported.length, 3, "onState's 'open', then onEvent");
  stop2();
});

test('sseEvents reads the events of a stream cut anywhere', async () => {
  const text = 'event: seed\r\ndata: {"seq":1}\r\n\r\n: keepalive\n\nevent: change\ndata: {"seq":2}\n\n';
  const bytes = new TextEncoder().encode(text);
  const body = new ReadableStream({
    start(c) {
      for (let i = 0; i < bytes.length; i += 5) c.enqueue(bytes.slice(i, i + 5));
      c.close();
    },
  });
  const got = [];
  for await (const ev of client.sseEvents(new Response(body))) got.push(ev);
  assert.deepEqual(got, [
    { name: 'seed', data: '{"seq":1}' },
    { name: 'change', data: '{"seq":2}' },
  ]);
});

test('sseEvents reads an event of 128 MiB and ends the stream at one past it, cancelled, the events before it read', async () => {
  const most = 128 * 2 ** 20;
  const mebibyte = new Uint8Array(2 ** 20).fill(0x78);
  // `head`, then `n` bytes of x, then `end`, a mebibyte a piece.
  const stream = (head, n, end) => {
    const s = { cancelled: false };
    const pieces = [new TextEncoder().encode(head)];
    for (; n >= mebibyte.length; n -= mebibyte.length) pieces.push(mebibyte);
    pieces.push(mebibyte.subarray(0, n), new TextEncoder().encode(end));
    s.body = new ReadableStream(
      {
        pull(c) {
          if (pieces.length) c.enqueue(pieces.shift());
          else c.close();
        },
        cancel() {
          s.cancelled = true;
        },
      },
      { highWaterMark: 0 },
    );
    return s;
  };
  // Its text the figure, its framing and all.
  const whole = [];
  for await (const ev of client.sseEvents(stream('event: seed\ndata: ', most - 20, '\n\n'))) whole.push(ev);
  assert.deepEqual(whole.map((e) => [e.name, e.data.length]), [['seed', most - 20]]);
  // A line one byte past it, which never ends.
  const past = stream('event: seed\ndata: {}\n\nevent: change\ndata: ', most + 1, '');
  const got = [];
  await assert.rejects(
    async () => {
      for await (const ev of client.sseEvents(past)) got.push(ev.name);
    },
    (e) => e instanceof client.FennecError && e.message === 'an event past 128 MiB',
  );
  assert.deepEqual(got, ['seed']);
  assert.ok(past.cancelled, 'the stream was cancelled');
});

test('sseEvents yields an event its lone \\r ended before it reads the next piece', async () => {
  // A source writing `data: a\r\r` and then nothing for a while: the event
  // is whole, and EventSource dispatches it at once.
  const pieces = ['data: a\r\r', 'data: b\r', '\r', 'data: c\r\n\r', '\n'];
  const got = [];
  const asked = []; // the events yielded when each piece was asked for
  const body = new ReadableStream(
    {
      pull(c) {
        asked.push(got.length);
        if (pieces.length) c.enqueue(new TextEncoder().encode(pieces.shift()));
        else c.close();
      },
    },
    { highWaterMark: 0 },
  );
  for await (const ev of client.sseEvents({ body })) got.push(ev.data);
  assert.deepEqual(got, ['a', 'b', 'c']);
  assert.deepEqual(asked, [0, 1, 1, 2, 3, 3]);
});

test('sseEvents reads the same events at every cut: \\r\\n, \\n and lone \\r endings, \\r | \\n and \\n | \\n splits', async () => {
  const texts = [
    'event: seed\r\ndata: {"seq":1}\r\n\r\n: keepalive\r\n\r\nevent: change\r\ndata: a\r\ndata: b\r\n\r\n',
    'event: x\ndata: 1\n\n\n\nevent: y\ndata: 2\n\nevent: z\n\n',
    'event: x\r\ndata: 1\n\r\nevent: y\ndata: 2\n\n',
    // WHATWG's: lone \r endings, a nameless event, one space stripped and
    // the rest kept, a field of no colon, a stream ended at a \r.
    'event: a\rdata: 1\r\rdata: plain\r\r: c\rdata:  two\rdata\r\rid: 7\rdata:last\r\r',
  ];
  const read = async (cuts, bytes) => {
    const body = new ReadableStream({
      start(c) {
        let at = 0;
        for (const end of [...cuts, bytes.length]) {
          if (end > at) c.enqueue(bytes.slice(at, end));
          at = Math.max(at, end);
        }
        c.close();
      },
    });
    const got = [];
    for await (const ev of client.sseEvents(new Response(body))) got.push(ev);
    return got;
  };
  for (const text of texts) {
    const bytes = new TextEncoder().encode(text);
    const whole = await read([], bytes);
    assert.ok(whole.length >= 2, text);
    for (let a = 1; a < bytes.length; a++) {
      assert.deepEqual(await read([a], bytes), whole, `cut at ${a} of ${JSON.stringify(text)}`);
      assert.deepEqual(await read([a, a + 1], bytes), whole, `cuts at ${a} and ${a + 1}`);
    }
    assert.deepEqual(await read([...bytes.keys()].slice(1), bytes), whole, 'a byte a piece');
  }
  // Two data lines are joined by a \n.
  assert.deepEqual(await read([], new TextEncoder().encode(texts[0])), [
    { name: 'seed', data: '{"seq":1}' },
    { name: 'change', data: 'a\nb' },
  ]);
  // An event with no data line is none.
  assert.deepEqual(await read([], new TextEncoder().encode(texts[1])), [
    { name: 'x', data: '1' },
    { name: 'y', data: '2' },
  ]);
  assert.deepEqual(await read([], new TextEncoder().encode(texts[3])), [
    { name: 'a', data: '1' },
    { name: 'message', data: 'plain' },
    { name: 'message', data: ' two\n' },
    { name: 'message', data: 'last' },
  ]);
  // An event the stream ends in the middle of is none.
  assert.deepEqual(await read([], new TextEncoder().encode('data: 1\n\ndata: 2\n')), [{ name: 'message', data: '1' }]);
  // A \r ending one piece and the \n starting the next are one line ending.
  const split = await read([20], new TextEncoder().encode('event: a\r\ndata: 1\r\n\r\n'));
  assert.deepEqual(split, [{ name: 'a', data: '1' }]);
});

test('a whole number from 2^53 to 2^63 goes out as every digit of it, anything else as JSON.stringify writes it', async () => {
  const { jsonOf, from, bodyOf } = await import('./builder.js');
  assert.equal(JSON.stringify(2 ** 60), '1152921504606847000');
  assert.equal(jsonOf(2 ** 60), '1152921504606846976');
  assert.equal(jsonOf(-(2 ** 60)), '-1152921504606846976');
  assert.equal(jsonOf(2 ** 53), '9007199254740992');
  assert.equal(jsonOf(2 ** 63 - 1024), '9223372036854774784');
  // From 2^63 on the server reads the digits as the float they say.
  for (const v of [2 ** 63, -(2 ** 63), 1e21, 1e300, 2 ** 53 - 1, 1.5, 0, -0, NaN, 'x', null, true, [], {}]) {
    assert.equal(jsonOf(v), JSON.stringify(v), String(v));
  }
  const v = { a: [1, 2 ** 60, { b: -(2 ** 54), c: 'text', d: new Date(0) }], e: 0.1, f: undefined };
  assert.equal(jsonOf(v), '{"a":[1,1152921504606846976,{"b":-18014398509481984,"c":"text","d":"1970-01-01T00:00:00.000Z"}],"e":0.1}');
  assert.deepEqual(JSON.parse(jsonOf(v)), JSON.parse(JSON.stringify(v)));
  // A text or a key that starts as the mark does leaves the text as
  // JSON.stringify writes it.
  for (const odd of [['\u0000fennec-int:5', 2 ** 60], { '\u0000fennec-int:5': 2 ** 60 }]) {
    assert.equal(jsonOf(odd), JSON.stringify(odd));
  }
  assert.throws(() => {
    const cycle = [2 ** 60];
    cycle.push(cycle);
    jsonOf(cycle);
  }, TypeError);
  // A request's parameters are looked through as they are made, and a
  // builder's text's walked: those holding no such number are written as
  // JSON.stringify writes them, and the others with every digit -- a typed
  // array's too.
  for (const [n, text] of [[7, '7'], [2 ** 60, '1152921504606846976']]) {
    const [, params] = from('t').toInsert({ m: { a: [n] } });
    assert.equal(jsonOf({ params }), `{"params":[{"a":[${text}]}]}`);
    assert.equal(bodyOf('q', [{ a: [n] }]), `{"query":"q","params":[{"a":[${text}]}]}`);
    assert.equal(bodyOf('q', [new Float64Array([n])]), `{"query":"q","params":[[${text}]]}`);
  }
});

// `JSON.stringify` throws at a BigInt, "Do not know how to serialize a
// BigInt", wherever it stood.
test('a BigInt goes out as its digits, and one past 64 bits is refused before anything is sent', async () => {
  const { from, inc, raw, param, call } = await import('./builder.js');
  const { db, sent } = noted();
  const big = 2n ** 53n + 1n;
  const t0 = db.from('t');
  const min = -(2n ** 63n);
  for (const [name, run, want] of [
    ['a text', () => db.run('put t {a: $1, b: $2, c: $3}', [5n, big, min]), '[5,9007199254740993,-9223372036854775808]'],
    ['a document', () => db.run('put t $1', [[{ a: -5n, j: { deep: [big, 0.1, 'x', null] } }]]), '[[{"a":-5,"j":{"deep":[9007199254740993,0.1,"x",null]}}]]'],
    // A number beside it is written as it always is.
    ['a number beside', () => db.run('put t {a: $1}', [[big, 2 ** 60]]), '[[9007199254740993,1152921504606846976]]'],
    ['a typed array', () => db.run('put t {a: $1}', [new BigInt64Array([1n, big])]), '[[1,9007199254740993]]'],
    ['an insert', () => t0.insert({ a: 5n, b: big, c: new BigInt64Array([big]) }), '[5,9007199254740993,[9007199254740993]]'],
    ['an update', () => t0.where('a', 'in', [1n, big]).update({ b: inc(big), a: inc(1n) }), '[9007199254740993,1,1,9007199254740993]'],
    ['a condition', () => t0.where({ a: { gte: big } }).where(raw('b > ?', 7n)).where('c', param(big)).delete(), '[9007199254740993,7,9007199254740993]'],
    ['a call', () => db.call('f', { a: 5n, b: big }), '[{"a":5,"b":9007199254740993}]'],
    ['a batch', () => db.batch([['put t {a: $1}', [big]]]), '[9007199254740993]'],
  ]) {
    await run();
    assert.equal(sentParams(sent.pop()), want, name);
  }
  // Numbers where one holds it, so what a caller does with a statement's
  // parameters goes on.
  assert.deepEqual(from('t').where('a', 5n).toFennecQL()[1], [5]);
  assert.deepEqual(call('f', { a: 5n }).toCall()[1], [{ a: 5 }]);

  const past = 2n ** 63n;
  const words = (what, v) => ({ name: 'Error', message: `${what} is ${v}, past a 64-bit int, the widest integer fennecdb holds` });
  await assert.rejects(db.run('put t {a: $1}', [past]), words('value', past));
  await assert.rejects(db.run('put t $1', [{ a: { b: [0, -past - 1n] } }]), words('b[1]', -past - 1n));
  assert.throws(() => db.from('t').toInsert({ a: past }), words('a', past));
  assert.throws(() => db.from('t').toInsert({ a: new BigUint64Array([1n, past]) }), words('a[1]', past));
  assert.throws(() => db.from('t').where('a', past).toFennecQL(), words('a', past));
  assert.throws(() => inc('5'), { message: 'inc() takes a number: "5"' });
  assert.equal(sent.length, 0);
});

// Up to 1.0's first candidate the one way to send a BigInt was to give the
// type a `toJSON`, as MDN shows, so an app whose ids pass 2^53 holds what that
// wrote: digits for it, no filter found a row of theirs, and no text field
// took another.
test('a BigInt goes out as the app has the type write itself', async (t) => {
  const { inc } = await import('./builder.js');
  const { db, sent } = noted();
  const big = 2n ** 53n + 1n;
  const past = 2n ** 64n;
  t.after(() => delete BigInt.prototype.toJSON);
  const all = async (toJSON, [five, odd, far]) => {
    BigInt.prototype.toJSON = toJSON;
    const t0 = db.from('t');
    for (const [name, run, want] of [
      ['a text', () => db.run('put t {a: $1, b: $2}', [5n, past]), `[${five},${far}]`],
      // A number beside one goes as every digit of its int, as it always does.
      ['a document', () => db.run('put t $1', [[{ a: 5n, j: { deep: [big, 2 ** 60] } }]]), `[[{"a":${five},"j":{"deep":[${odd},1152921504606846976]}}]]`],
      ['a typed array', () => db.run('put t {a: $1}', [new BigInt64Array([5n, big])]), `[[${five},${odd}]]`],
      ['an insert', () => t0.insert({ a: 5n, c: new BigInt64Array([big]) }), `[${five},[${odd}]]`],
      ['an update', () => t0.where('a', 'in', [5n, big]).update({ b: past }), `[${far},${five},${odd}]`],
      ['a batch', () => db.batch([['put t {a: $1}', [big]]]), `[${odd}]`],
      // What `inc` adds is a number, whatever writes it.
      ['an inc', () => t0.where('a', 5n).update({ b: inc(1) }), `[1,${five}]`],
    ]) {
      await run();
      assert.equal(sentParams(sent.pop()), want, name);
    }
  };
  await all(function () { return this.toString(); }, ['"5"', '"9007199254740993"', '"18446744073709551616"']);
  // MDN's own, read back by a reviver.
  await all(function () { return { $bigint: this.toString() }; }, ['{"$bigint":"5"}', '{"$bigint":"9007199254740993"}', '{"$bigint":"18446744073709551616"}']);
  // By a number: rounded where none holds it, the app's own choice.
  await all(function () { return Number(this); }, ['5', '9007199254740992', '18446744073709552000']);
});

/** The parameters of a request `noted` kept, as their JSON was written. */
const sentParams = ({ body }) => /"params":(.*)\}$/.exec(body)[1];

/** A client whose requests are noted and answered as a write's are. */
function noted(opts = {}) {
  const sent = [];
  const fetch = async (url, init) => {
    init.signal?.throwIfAborted();
    sent.push({ path: new URL(url).pathname, headers: init.headers, body: init.body });
    return new Response('{"affected":1}', { headers: { 'fennec-seq': '7' } });
  };
  return { db: client.connect('http://db.test', { fetch, retry: false, ...opts }), sent };
}

// The types gave a builder's write an `idempotencyKey` which no request
// carried: sent again after a lost answer, it was made twice. And an insert
// went out though its signal had given it up.
test("a builder's write goes under its key, its signal and its wait", async () => {
  const { db, sent } = noted();
  const docs = db.from('docs');
  const writes = [
    (o) => docs.insert({ n: 1 }, o),
    (o) => docs.insertNew({ n: 1 }, o),
    (o) => docs.upsert({ id: 1, n: 1 }, { n: 2 }, o),
    (o) => docs.where('id', 1).update({ n: 2 }, o),
    (o) => docs.where('id', 1).delete(o),
  ];
  for (const write of writes) {
    assert.equal(await write({ idempotencyKey: 'k7' }), 1);
    assert.equal(sent.pop().headers['idempotency-key'], 'k7');
    // Its own before the client's; none given, the client's, or none.
    for (const none of [undefined, {}, { idempotencyKey: undefined }, { idempotencyKey: null }]) {
      await write(none);
      assert.ok(!('idempotency-key' in sent.pop().headers));
    }
    await assert.rejects(write({ signal: AbortSignal.abort() }), { name: 'AbortError' });
    await assert.rejects(write({ idempotencyKey: '' }), { message: 'an Idempotency-Key is 1 to 255 bytes' });
    assert.deepEqual(sent, []);
  }
  const under = db.withIdempotencyKey('all').from('docs');
  await under.insert({ n: 1 }, { idempotencyKey: 'one' });
  await under.insert({ n: 1 });
  assert.deepEqual(sent.splice(0).map((r) => r.headers['idempotency-key']), ['one', 'all']);
  for (const write of writes.slice(3)) {
    await write({ wait: 250 });
    assert.equal(sent.pop().headers['fennec-wait'], '250');
  }
});

// `{ require: 1 }` beside a text was passed over, and two rows deleted where
// one was to be; the types took it, two interfaces of one name being one.
test('run, batch and call are held to how a statement is sent', async () => {
  const { db, sent } = noted();
  const text = 'del docs where x = 9 limit 2';
  const takes = '`idempotencyKey`, `signal`, `wait`, `read` and `after`';
  const says = ': the statement itself says it, `... require 1`';
  for (const name of ['require', 'reason', 'returning', 'all', 'ifAbsent']) {
    await assert.rejects(db.run(text, [], { [name]: 1 }), { message: `run takes ${takes}, not \`${name}\`${says}` });
    await assert.rejects(db.batch([text], { [name]: 5 }), { message: `batch takes ${takes}, not \`${name}\`${says}` });
  }
  for (const name of ['timeout', 'headers']) await assert.rejects(db.run(text, [], { [name]: 1 }), { message: `run takes ${takes}, not \`${name}\`` });
  for (const name of ['idempotencykey', 'key']) await assert.rejects(db.run(text, [], { [name]: 'k' }), { message: `run takes ${takes}, not \`${name}\` -- did you mean \`idempotencyKey\`?` });
  await assert.rejects(db.call('stamp', {}, { claim: { sub: 'a' } }), /call takes .* and `claims`, not `claim` -- did you mean `claims`\?$/);
  await assert.rejects(db.run(text, [], 'k'), { message: 'run takes its options as an object, { idempotencyKey, signal, wait, read, after }, not a string' });
  // What a caller sends as raw parameters, by the way its values go.
  await assert.rejects(db.run('del docs where owner != $1', [() => 'ada']), { message: 'value is a function -- did you mean to call it?' });
  await assert.rejects(db.run('put docs $1', [[{ id: 1, price: NaN }]]), { message: "price is NaN, a number JSON cannot carry -- did you mean 'null'?" });
  for (const [v, what] of [[client.inc(1), 'an inc()'], [client.expr('now()'), 'an expr()'], [client.or({ a: 1 }), 'a condition']]) {
    const words = `this object cannot be used as a fennecdb value (${what} where a plain value goes)`;
    await assert.rejects(db.run('put docs $1', [[{ id: 1, meta: [v] }]]), { message: words });
    await assert.rejects(db.batch([['set docs {meta: $1}', [v]]]), { message: words });
  }
  await assert.rejects(db.batch([['put docs {v: $1}', [Float32Array.of(1, Infinity)]]]), { message: 'value[1] is Infinity, a number JSON cannot carry' });
  await assert.rejects(db.run('put docs {j: $1}', [[1, , 2]]), { message: 'value[1] is undefined' });
  await assert.rejects(db.run('put docs {j: $1, k: $2}', [, 2]), { message: "value is undefined -- did you mean 'null'?" });
  for (const [v, what] of [['ada', 'a string'], [{ 0: 'ada' }, 'an Object'], [null, 'null']]) {
    await assert.rejects(db.run('get docs where owner = $1', v), { message: `the parameters are a list, $1 first, not ${what}` });
  }
  assert.deepEqual(sent, []);
  // One that says how it is written goes as that (dinero.js's money).
  await db.run('put docs $1', [[{ id: 1, price: { getAmount: () => 5, toJSON: () => ({ amount: 5, wide: 2 ** 60 }) } }]]);
  assert.equal(sent.pop().body, '{"query":"put docs $1","params":[[{"id":1,"price":{"amount":5,"wide":1152921504606846976}}]]}');
  const signal = new AbortController().signal;
  await db.run(text, [], { idempotencyKey: 'k', signal, wait: 100, read: false, after: { seq: 1, history: null } });
  await db.batch([text], { idempotencyKey: 'k', wait: undefined });
  await db.call('stamp', {}, { claims: { sub: 'a' }, idempotencyKey: 'k' });
  await db.run(text, [], null);
  assert.deepEqual(sent.map((r) => r.headers['idempotency-key']), ['k', 'k', 'k', undefined]);
});

// An id not filled in left the write unprotected, sent under no key at all.
test('an empty idempotency key is refused before anything is sent', async () => {
  const words = { message: 'an Idempotency-Key is 1 to 255 bytes' };
  const { db, sent } = noted();
  await assert.rejects(db.run('put docs {n: 1}', [], { idempotencyKey: '' }), words);
  await assert.rejects(db.batch(['put docs {n: 1}'], { idempotencyKey: '' }), words);
  await assert.rejects(db.call('stamp', {}, { idempotencyKey: '' }), words);
  const all = noted({ idempotencyKey: '' });
  await assert.rejects(all.db.from('docs').insert({ n: 1 }), words);
  // `cond && key`, a NaN and an object went under no key, or as their text.
  for (const [v, what] of [[false, 'a boolean'], [true, 'a boolean'], [NaN, 'NaN'], [Infinity, 'Infinity'], [{}, 'an Object'], [() => 'k', 'a function'], [Promise.resolve('k'), 'a Promise']]) {
    const not = { message: `an Idempotency-Key is 1 to 255 bytes, not ${what}` };
    await assert.rejects(db.run('put docs {n: 1}', [], { idempotencyKey: v }), not);
    await assert.rejects(db.batch(['put docs {n: 1}'], { idempotencyKey: v }), not);
    await assert.rejects(db.from('docs').insert({ n: 1 }, { idempotencyKey: v }), not);
  }
  assert.deepEqual([...sent, ...all.sent], []);
  // An order's number is its key, the first one's too.
  for (const v of [0, 7, 10n]) {
    await db.run('put docs {n: 1}', [], { idempotencyKey: v });
    assert.equal(sent.pop().headers['idempotency-key'], String(v));
  }
});

// `owner=eq.ada,eq.bo` was one equality with a text no row holds, a stream
// that says nothing; and a URLSearchParams showed no field, every row's.
test('subscribe takes one condition a field, and a plain object of them', () => {
  const server = scripted(() => []);
  const db = client.connect('http://db.test', { fetch: server.fetch });
  const words = (f, message) => assert.throws(f, (e) => e instanceof client.FennecError && (assert.equal(e.message, message), true));
  words(() => db.subscribe('docs', { owner: ['eq.ada', 'eq.bo'] }, () => {}), "subscribe: owner takes one condition; a list is select's");
  const not = (what) => `expected an object of fields as the shape of a subscription, not a ${what}`;
  for (const [v, what] of [
    [new URLSearchParams('owner=eq.ada'), 'URLSearchParams'],
    [new Map([['owner', 'eq.ada']]), 'Map'],
    [Promise.resolve({ owner: 'eq.ada' }), 'Promise: await it first'],
    ['owner=eq.ada', 'string'],
    [['owner=eq.ada'], 'list'],
  ]) words(() => db.subscribe('docs', v, () => {}), not(what));
  words(() => db.subscribe('docs', { [Symbol('owner')]: 'eq.ada' }, () => {}), "expected an object of fields as the shape of a subscription: Symbol(owner) is no field's name");
  // Written as its text, each was a wrong filter: the row whose owner is
  // '[object Object]', 'undefined' or 'null'.
  for (const [v, what] of [[{ eq: 'ada' }, 'an Object'], [undefined, 'undefined'], [null, 'null'], [() => 'eq.ada', 'a function'], [Promise.resolve('eq.ada'), 'a Promise'], [new Date(0), 'a Date']]) {
    words(() => db.subscribe('docs', { owner: v }, () => {}), `subscribe: owner is a text, { owner: 'eq.ada' }, not ${what}`);
  }
  assert.equal(server.streams.length, 0);
  const stops = [undefined, null, {}, { owner: 'in.(ada,bo)', select: ['id', 'owner'] }, { where: false, select: 'id' }].map((v) => db.subscribe('docs', v, () => {}));
  assert.deepEqual(server.streams.map((s) => decodeURIComponent(s.search)), ['', '', '', '?owner=in.(ada,bo)&select=id,owner', '?where=false&select=id']);
  for (const stop of stops) stop();
});

// `migrate: process.env.MIGRATE` is a text, and `'false'` applied the code's
// schema to the server; given no schema, nothing was checked, in silence.
test("connect applies a schema at migrate's true alone, and takes neither without one", async () => {
  const paths = [];
  const fetch = async (url) => {
    paths.push(new URL(url).pathname + new URL(url).search);
    return new Response('{"applied":false,"refusals":[]}');
  };
  const schema = 'create collection docs (n int)';
  const words = (f, message) => assert.throws(f, (e) => e instanceof client.FennecError && (assert.equal(e.message, message), true));
  for (const v of ['false', 'true', 1, 0]) words(() => client.connect('http://db.test', { fetch, schema, migrate: v }), `migrate is true or false: ${JSON.stringify(v)}`);
  words(() => client.connect('http://db.test', { fetch, migrate: true }), '{ migrate } goes with a schema: { schema, migrate }');
  words(() => client.connect('http://db.test', { fetch, Schema: schema, migrate: true, migrations: [{}] }), '{ migrations } goes with a schema: { schema, migrations }');
  assert.deepEqual(paths, []);
  for (const migrate of [undefined, null, false, true]) await client.connect('http://db.test', { fetch, schema, migrate });
  assert.deepEqual(paths, ['/_schema/plan?mode=follow', '/_schema/plan?mode=follow', '/_schema/plan?mode=follow', '/_schema/apply']);
  assert.ok(client.connect('http://db.test', { fetch, migrate: false }) instanceof client.FennecHttp);
});

test('a text says what it reads, or a live query over HTTP is refused', () => {
  const db = client.connect('http://db.test', { fetch: scripted(() => []).fetch });
  assert.throws(() => db.live('get docs', () => {}), /name the collections a text reads/);
  assert.throws(() => db.live(client.from('docs').where(client.raw('id in (get other select id)')), () => {}), /name the collections/);
  assert.throws(() => db.live(db.from('docs'), null), /cb must be a function/);
});

test('a query from an endpoint carries it, for useLiveQuery to find', () => {
  const db = client.connect('http://db.test', { fetch: scripted(() => []).fetch });
  assert.equal(db.from('docs').context, db);
});

// ------------------------------------------------------ retries and timeouts
//
// The client sends again only what cannot have run -- an answer naming a
// wait, a connection refused -- or may run twice -- a read the builder made
// or sent near, a write under a key -- and bounds every request in time
// (docs/design/js-client.md#retries).

/**
 * A server answering from `plan`, one item a request: a `Response`; 'reset',
 * a connection dropped after the request went; 'refused', one refused before
 * anything was sent; 'hang', no answer until the request's signal aborts it;
 * 'stall', a head and then a body that never ends; 'trickle', a head and
 * then `[{"id":1}]` a byte every 20 ms. Each request is noted with the time
 * it came, the key it carried and its signal.
 */
function planned(...plan) {
  const calls = [];
  const failed = (code) => new TypeError('fetch failed', { cause: Object.assign(new Error(code), { code }) });
  function fetch(url, init = {}) {
    if (this !== undefined && this !== globalThis) throw new TypeError('Illegal invocation');
    calls.push({ url, at: performance.now(), key: init.headers?.['idempotency-key'], signal: init.signal });
    const next = plan.shift();
    const aborted = (no) => init.signal?.addEventListener('abort', () => no(init.signal.reason));
    if (next === 'reset') return Promise.reject(failed('ECONNRESET'));
    if (next === 'refused') return Promise.reject(failed('ECONNREFUSED'));
    if (next === 'hang') return new Promise((_, no) => aborted(no));
    if (next === 'stall') {
      const body = new ReadableStream({ start: (c) => aborted((e) => c.error(e)) });
      return Promise.resolve(new Response(body, { status: 200, headers: { 'content-type': 'text/event-stream' } }));
    }
    if (next === 'trickle') {
      const bytes = new TextEncoder().encode('[{"id":1}]');
      let i = 0;
      const body = new ReadableStream({
        start: (c) => aborted((e) => c.error(e)),
        pull: async (c) => {
          await new Promise((r) => setTimeout(r, 20));
          if (i < bytes.length) c.enqueue(bytes.subarray(i, ++i));
          else c.close();
        },
      });
      return Promise.resolve(new Response(body, { status: 200, headers: { 'content-type': 'application/json' } }));
    }
    return Promise.resolve(next);
  }
  return { fetch, calls };
}

const answer = (status, body, headers = {}) =>
  new Response(JSON.stringify(body), { status, headers: { 'content-type': 'application/json', ...headers } });

test('a 503 naming its wait is sent again, no sooner than the wait', async () => {
  const server = planned(
    answer(503, { error: 'the tenant is being moved; retry shortly', retry_after: 1 }, { 'retry-after': '1' }),
    answer(200, { affected: 1 }),
  );
  const db = client.connect('http://db.test', { fetch: server.fetch });
  // A write without a key: nothing ran, so it goes again all the same.
  assert.deepEqual(await db.run('put notes {n: 1}'), { kind: 'affected', count: 1, seq: null, history: null, replayed: false });
  assert.equal(server.calls.length, 2);
  // `Retry-After: 1`. Node's timers count from the loop's time, taken as
  // its turn began: one may fire a few ms before a second by the clock.
  const took = server.calls[1].at - server.calls[0].at;
  assert.ok(took >= 990, `${took} ms`);
  // A quota's 429 says it to the millisecond, before its whole seconds.
  const quota = planned(
    answer(429, { error: 'past its quota of 2 writes a second', quota: 'writes', retry_after: 1, retry_after_ms: 300 }, { 'retry-after': '1' }),
    answer(200, { affected: 1 }),
  );
  await client.connect('http://db.test', { fetch: quota.fetch }).run('put notes {n: 2}');
  assert.equal(quota.calls.length, 2);
  const ms = quota.calls[1].at - quota.calls[0].at;
  assert.ok(ms >= 290, `${ms} ms`);
});

test('a refusal naming no wait is never sent again', async () => {
  // A quota waiting makes no room for -- `held`'s 429, a 507 -- a 4xx, a
  // write's unknown outcome, and a 503 that names no wait.
  for (const refusal of [
    answer(429, { error: 'past its quota of 4 held requests', quota: 'held' }),
    answer(507, { error: 'past its quota of 5 rows', quota: 'rows' }),
    answer(409, { error: 'a value taken' }),
    answer(500, { error: 'the write landed', outcome: 'unknown', seq: 7 }),
    answer(503, { error: 'no wait named' }),
  ]) {
    const server = planned(refusal, answer(200, []));
    const err = await client.connect('http://db.test', { fetch: server.fetch }).from('docs').rows().catch((e) => e);
    assert.ok(err instanceof client.FennecError, `${refusal.status}`);
    assert.equal(err.status, refusal.status);
    assert.equal(server.calls.length, 1, `${refusal.status} sent again`);
  }
});

// What stands before a server answers a page of its own: a proxy's, or a
// host's for an address it does not serve yet.
test('an answer that is no JSON is refused with its status', async () => {
  for (const status of [404, 502, 200]) {
    const page = new Response('<h1>There is nothing here yet</h1>', { status, headers: { 'content-type': 'text/html' } });
    const server = planned(page);
    const err = await client.connect('http://db.test', { fetch: server.fetch }).from('docs').rows().catch((e) => e);
    assert.ok(err instanceof client.FennecError);
    assert.equal(err.message, `server did not return JSON (${status}): <h1>There is nothing here yet</h1>`);
    assert.equal(err.status, status);
  }
});

// A 401 for a token past its `exp` names its code, `errorCode` as every
// SDK names it; any other 401 names none, and a code the client does not
// know -- a later server's -- is passed on as it came.
test('a 401 for a token past its exp names its code, token_expired; any other none', async () => {
  for (const [body, code] of [
    [{ error: 'the token has expired', code: 'token_expired' }, 'token_expired'],
    [{ error: "the token's signature does not match" }, undefined],
    [{ error: 'refused', code: 'a_later_code' }, 'a_later_code'],
    [{ error: 'refused', code: 7 }, undefined],
  ]) {
    const server = planned(answer(401, body, { 'www-authenticate': 'Bearer' }), answer(200, []));
    const err = await client.connect('http://db.test', { token: 't', fetch: server.fetch }).from('docs').rows().catch((e) => e);
    assert.ok(err instanceof client.FennecError);
    assert.equal(err.status, 401);
    assert.equal(err.errorCode, code);
    assert.equal(server.calls.length, 1, 'a refused token is sent again');
  }
});

// A token read whole from a file ends in a line break, and one of two lines
// holds one: Node's `fetch` threw `Headers.append: "Bearer <all of it>" is an
// invalid header value`, a good token in the log. Its own `fetch` here, over
// a socket, and the header as it came.
test('the white space around a token is none of it, and one no request carries is refused where it is given, never shown', async () => {
  const came = [];
  const server = createServer((req, res) => {
    came.push(req.headers.authorization);
    res.setHeader('content-type', 'application/json');
    res.end('[]');
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const url = `http://127.0.0.1:${server.address().port}`;
  try {
    for (const token of ['s3cr3t', 's3cr3t\n', 's3cr3t\r\n', ' \t\f s3cr3t \n\n', Buffer.from('s3cr3t\n')]) {
      const db = client.connect(url, { token });
      await db.run('get t');
      await db.withIdempotencyKey('k').run('put t {n: 1}');
      assert.deepEqual(came.splice(0), ['Bearer s3cr3t', 'Bearer s3cr3t'], JSON.stringify(token));
    }
    // White space inside is the token's own, as the server reads it.
    await client.connect(url, { token: 'two\twords here' }).run('get t');
    assert.deepEqual(came.splice(0), ['Bearer two\twords here']);
    // None, as an empty one is none.
    for (const token of ['', '\n', ' \r\n', null, undefined, false]) {
      await client.connect(url, { token }).run('get t');
      assert.deepEqual(came.splice(0), [undefined], JSON.stringify(token));
    }
    const control = 'the token holds a line break or another control character, which no request can send';
    const letter = 'the token holds a letter outside ASCII, which `fetch` cannot send';
    for (const [token, words] of [
      ['s3cr3t\nof two lines', control], ['s3c\rr3t', control], ['s3c\0r3t', control], ['s3c\x1br3t', control], ['s3cr3t\x7f', control],
      ['s3cr3t-é', letter], ['s3cr3t-ş', letter], ['s3cr3t\u00a0', letter], ['\ufeffs3cr3t', letter],
    ]) {
      const e = (() => {
        try {
          return client.connect(url, { token });
        } catch (err) {
          return err;
        }
      })();
      assert.ok(e instanceof client.FennecError, JSON.stringify(token));
      assert.equal(e.message, words);
      assert.doesNotMatch(inspect(e, { depth: null, showHidden: true }), /s3c|r3t/, 'the token shown');
    }
    assert.deepEqual(came, [], 'nothing was sent');
  } finally {
    server.close();
    server.closeAllConnections();
  }
});

// A new member arrives without notice, and a client in someone's hands is
// not mended: read as a count alone, one that came with rows lost them.
test('an answer is its rows, whatever a later server says beside them', async () => {
  const rows = [{ n: 1 }, { n: 2 }];
  const facets = { brand: [{ value: 'acme', count: 2 }] };
  for (const body of [{ rows, next: 'opaque' }, { rows, facets, total: 2 }, { affected: 9, rows }]) {
    const server = planned(...Array.from({ length: 4 }, () => answer(200, body)), answer(200, { ok: 1, results: [body], ms: 3 }));
    const db = client.connect('http://db.test', { fetch: server.fetch });
    assert.deepEqual((await db.run('get t')).rows, rows);
    assert.deepEqual((await db.call('page')).rows, rows);
    for (const got of [await db.rows('get t'), await db.from('t').rows()]) {
      assert.deepEqual([...got], rows);
      assert.deepEqual(got.facets, body.facets);
    }
    assert.deepEqual((await db.batch(['get t'])).results, [body]);
  }
  const count = planned(answer(200, { affected: 3, ms: 3 }));
  assert.equal((await client.connect('http://db.test', { fetch: count.fetch }).run('put t {n: 1}')).count, 3);
});

// A call whose body writes may end in a read that counts facets. Its answer is
// an object where a list of rows is one alone, and was handed on as it came:
// the change its head named was lost, and with it that it was a replay.
test('rows beside their facets say the change they came with, as rows alone do', async () => {
  const rows = [{ brand: 'acme' }];
  const facets = { brand: [{ value: 'acme', count: 1 }] };
  const at = { seq: 7, history: '1-00000000000000ab', replayed: true };
  const head = { 'fennec-seq': '7', 'fennec-history': at.history, 'idempotent-replayed': 'true' };
  const server = planned(answer(200, rows, head), answer(200, { rows, facets }, head), answer(200, { rows, facets }));
  const db = client.connect('http://db.test', { fetch: server.fetch });
  assert.deepEqual(await db.call('restock', {}, { idempotencyKey: 'k' }), { rows, ...at });
  assert.deepEqual(await db.call('restock', {}, { idempotencyKey: 'k' }), { rows, facets, ...at });
  assert.deepEqual(await db.run('get products facet brand'), { rows, facets }, 'a read names no change');
});

// An apply over rows the code's schema cannot hold answers 409 in a
// statement's words, which `connect` read as a plan: a TypeError. A plan
// that says them too, as every other refusal does, is the plan still.
test("an apply's 409 is the plan where it names a difference, and a refusal as any other's where it names none", async () => {
  const schema = 'create collection users (email text @unique)';
  const error = '`users.email` cannot be unique: documents 1 and 2 both hold "a@b.c"';
  const refusals = [{ kind: 'type_changed', collection: 'users', field: 'email', message: 'text there, int here', fix: 'a migration' }];
  const plan = { applied: false, ran: false, migrations: [], statements: [], refusals };
  const asked = (body, opts) => client.connect('http://db.test', { fetch: planned(answer(409, body)).fetch, ...opts });
  const apply = (body) => asked(body).checkSchema({ format: 1, fennecql: schema, migrations: [] }, 'apply');
  for (const body of [{ error }, { error, refusals: [] }]) {
    for (const said of [asked(body, { schema, migrate: true }), apply(body)]) {
      const e = await said.then(() => null, (e) => e);
      assert.ok(e instanceof client.FennecError, String(e));
      assert.deepEqual([e.status, e.message, e.refusals], [409, error, undefined]);
    }
  }
  for (const body of [plan, { ...plan, error, code: 'schema_refused' }]) {
    await assert.rejects(asked(body, { schema, migrate: true }), (e) => (assert.deepEqual(e.refusals, refusals), /nothing was applied/.test(e.message)));
    assert.deepEqual(await apply(body), body);
  }
});

test('a write is sent again after a dropped connection only under a key; a read where the builder made it or it went near', async () => {
  const bare = planned('reset', answer(200, { affected: 1 }));
  const err = await client.connect('http://db.test', { fetch: bare.fetch }).run('put notes {n: 1}').catch((e) => e);
  assert.equal(err.cause.code, 'ECONNRESET', 'the network error, as fetch threw it');
  assert.equal(bare.calls.length, 1, 'a write that may have landed is never made twice');
  assert.equal(bare.calls[0].key, undefined, 'the client makes no key of its own');

  const keyed = planned('reset', answer(200, { affected: 1 }, { 'idempotent-replayed': 'true' }));
  const k = client.connect('http://db.test', { fetch: keyed.fetch });
  assert.equal((await k.run('put notes {n: 1}', [], { idempotencyKey: 'n-1' })).replayed, true);
  assert.deepEqual(keyed.calls.map((c) => c.key), ['n-1', 'n-1']);
  const copy = planned('reset', answer(200, { affected: 1 }));
  await client.connect('http://db.test', { fetch: copy.fetch }).withIdempotencyKey('n-2').from('notes').insert({ n: 2 });
  assert.deepEqual(copy.calls.map((c) => c.key), ['n-2', 'n-2']);

  // A read the builder made goes again, a batch of its queries alone too.
  // A text, said to read or not, is the caller's: said home, it is a claim
  // nothing checks -- a call to `history` stops being a read once the
  // statement is made to log a row -- and goes once.
  const reads = planned(
    'reset',
    answer(200, [{ id: 1 }]),
    'reset',
    answer(200, { results: [{ rows: [] }] }),
    'reset',
    'reset',
    'reset',
  );
  const r = client.connect('http://db.test', { fetch: reads.fetch });
  assert.deepEqual(await r.from('docs').rows(), [{ id: 1 }]);
  assert.equal((await r.batch([r.from('docs')])).results.length, 1);
  assert.equal(await r.rows('get docs').catch((e) => e.cause.code), 'ECONNRESET');
  assert.equal(await r.run('get docs', [], { read: true }).catch((e) => e.cause.code), 'ECONNRESET');
  assert.equal(await r.call('history', {}, { read: true }).catch((e) => e.cause.code), 'ECONNRESET');
  assert.equal(reads.calls.length, 7);

  // Said to read on a client reading near, a text goes marked
  // (`Fennec-Read: replica`), which every server runs read-only: it goes
  // again.
  const near = planned('reset', answer(200, [{ id: 2 }]));
  const n = client.connect('http://db.test', { fetch: near.fetch, reads: 'nearest' });
  assert.deepEqual((await n.run('get docs', [], { read: true })).rows, [{ id: 2 }]);
  assert.equal(near.calls.length, 2);

  // A connection refused sent nothing: any request goes again.
  const refused = planned('refused', answer(200, { affected: 1 }));
  assert.equal((await client.connect('http://db.test', { fetch: refused.fetch }).run('put notes {n: 3}')).count, 1);
  assert.equal(refused.calls.length, 2);
});

test('the tries are bounded: attempts, and their waits within maxWait', async () => {
  const busy = () => answer(503, { error: 'too many connections', retry_after: 1, retry_after_ms: 5 });
  const server = planned(busy(), busy(), busy(), busy(), answer(200, []));
  const err = await client.connect('http://db.test', { fetch: server.fetch }).from('docs').rows().catch((e) => e);
  assert.equal(server.calls.length, 3, 'three tries unless told');
  // The last answer, with what the server said.
  assert.equal(err.status, 503);
  assert.equal(err.retryAfter, 0.005);

  const four = planned(busy(), busy(), busy(), answer(200, [{ id: 1 }]));
  const db = client.connect('http://db.test', { fetch: four.fetch, retry: { attempts: 4 } });
  assert.deepEqual(await db.from('docs').rows(), [{ id: 1 }]);
  assert.equal(four.calls.length, 4);

  // A wait past what is left of maxWait is not waited: the refusal at once.
  const long = planned(answer(429, { error: 'past', quota: 'writes', retry_after_ms: 5000 }), answer(200, []));
  const late = await client
    .connect('http://db.test', { fetch: long.fetch, retry: { maxWait: 1000 } })
    .run('put notes {n: 1}')
    .catch((e) => e);
  assert.equal(late.retryAfter, 5);
  assert.equal(long.calls.length, 1);

  // Off: one try whatever the answer.
  const off = planned(busy(), answer(200, []));
  const once = await client.connect('http://db.test', { fetch: off.fetch, retry: false }).from('docs').rows().catch((e) => e);
  assert.equal(once.status, 503);
  assert.equal(off.calls.length, 1);
  assert.throws(() => client.connect('http://db.test', { fetch: off.fetch, retry: { attempts: 0 } }), /retry/);
  assert.throws(() => client.connect('http://db.test', { fetch: off.fetch, timeout: 0 }), /timeout/);
});

test('a request is given up at its timeout and never sent again; its body is timed between its pieces', async () => {
  const hung = planned('hang', answer(200, { affected: 1 }));
  const db = client.connect('http://db.test', { fetch: hung.fetch, timeout: 50 });
  const t0 = performance.now();
  const err = await db.run('put notes {n: 1}').catch((e) => e);
  assert.equal(err.name, 'TimeoutError');
  assert.match(err.message, /no answer within 50 ms/);
  assert.ok(performance.now() - t0 >= 40);
  assert.equal(hung.calls.length, 1, 'a write with no key that timed out may have landed');

  // Past the client's own timeout a request may still run -- a `compact`, a
  // `create index` -- and three tries of a long read ran it three times:
  // a read the builder made is not sent again either, nor a write under a
  // key.
  const read = planned('hang', answer(200, [{ id: 1 }]));
  const late = await client.connect('http://db.test', { fetch: read.fetch, timeout: 50 }).from('docs').rows().catch((e) => e);
  assert.equal(late.name, 'TimeoutError');
  assert.equal(read.calls.length, 1);
  const keyed = planned('hang', answer(200, { affected: 1 }));
  const k = client.connect('http://db.test', { fetch: keyed.fetch, timeout: 50 });
  assert.equal((await k.run('put notes {n: 1}', [], { idempotencyKey: 'n-1' }).catch((e) => e)).name, 'TimeoutError');
  assert.equal(keyed.calls.length, 1);

  // A head that came, and a body that stops: given up the timeout after its
  // last piece.
  const stalled = planned('stall', answer(200, [{ id: 1 }]));
  const r = client.connect('http://db.test', { fetch: stalled.fetch, timeout: 50 });
  assert.equal((await r.from('docs').rows().catch((e) => e)).name, 'TimeoutError');
  assert.equal(stalled.calls.length, 1);
  assert.ok(stalled.calls[0].signal.aborted);

  // A body that keeps coming is read for as long as it does: 10 pieces 20
  // ms apart, 200 ms whole against a timeout of 50.
  const slow = planned('trickle');
  const t1 = performance.now();
  const rows = await client.connect('http://db.test', { fetch: slow.fetch, timeout: 50 }).from('docs').rows();
  assert.deepEqual(rows, [{ id: 1 }]);
  assert.ok(performance.now() - t1 >= 150, 'read whole, past the timeout');
  assert.equal(slow.calls.length, 1);
});

test('a batch whose statements landed is never sent again whole, whatever its stop says', async () => {
  // A batch holding a `compact` runs a statement at a time; a stop after
  // one landed, sent again whole, made it twice. The server answers such a
  // stop with neither, and the client holds to it whatever it is told.
  for (const stop of [
    answer(503, { error: 'the tenant is being moved; retry shortly', completed: 1, at: 1, retry_after: 1 }, { 'retry-after': '1' }),
    answer(429, { error: 'too many runs', completed: 2, at: 2, retry_after: 1 }, { 'retry-after': '1' }),
  ]) {
    const server = planned(stop, answer(200, { results: [] }));
    const db = client.connect('http://db.test', { fetch: server.fetch });
    const err = await db.batch(['compact notes', 'put notes {n: 1}', 'put notes {n: 2}']).catch((e) => e);
    assert.equal(err.status, stop.status);
    assert.ok(err.completed > 0);
    assert.equal(server.calls.length, 1, `${stop.status} after a landing sent again`);
  }
});

test("the caller's signal gives a request up, never sent again", async () => {
  const hung = planned('hang', answer(200, []));
  const stop = new AbortController();
  setTimeout(() => stop.abort(), 20);
  const err = await client
    .connect('http://db.test', { fetch: hung.fetch })
    .run('get docs', [], { read: true, signal: stop.signal })
    .catch((e) => e);
  assert.equal(err.name, 'AbortError');
  assert.equal(hung.calls.length, 1, 'a read the caller gave up is not sent again');

  // Given up as it waits to go again.
  const busy = planned(answer(503, { error: 'moved', retry_after: 5 }), answer(200, []));
  const quit = new AbortController();
  setTimeout(() => quit.abort(), 20);
  const late = await client
    .connect('http://db.test', { fetch: busy.fetch })
    .run('get docs', [], { read: true, signal: quit.signal })
    .catch((e) => e);
  assert.equal(late.name, 'AbortError');
  assert.equal(busy.calls.length, 1);
});

test('a stream is timed to its head, and opened again no sooner than a 503 says', async () => {
  // 800 ms, past the 500 its second try's backoff would wait.
  const server = planned('hang', answer(503, { error: 'too many subscriptions', retry_after: 1, retry_after_ms: 800 }), 'stall');
  const db = client.connect('http://db.test', { fetch: server.fetch, timeout: 50 });
  const errors = [];
  const stop = db.subscribe('tasks', {}, () => {}, { onError: (e) => errors.push(e) });
  await until(() => server.calls.length === 3, 2000);
  assert.equal(errors[0].name, 'TimeoutError', 'no head within the timeout');
  assert.equal(errors[1].status, 503);
  const took = server.calls[2].at - server.calls[1].at;
  assert.ok(took >= 790, `${took} ms`);
  // Open, and quiet past the timeout: a stream's body is not timed.
  await new Promise((r) => setTimeout(r, 150));
  assert.equal(server.calls[2].signal.aborted, false);
  assert.equal(errors.length, 2);
  stop();
  await until(() => server.calls[2].signal.aborted);
});

