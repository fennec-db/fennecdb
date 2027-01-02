// What a Durable Object's module answers the body of a request
// (`Fennec.request`, crates/fennec-wasm/src/object.rs) is what fennec-server
// answers it: one list of requests goes to both, each from the same empty
// database, and every answer is held to the server's -- the status, the
// bytes, the change it names (`Fennec-Seq`) and whether it was the one kept
// for its key (`Idempotent-Replayed`). The module writes its answers with a
// writer of its own, so this list is what holds the two together: a form of
// answer, a refusal or a limit either gains is a line here. A `match`'s
// scores are held to their last digit, the server's logarithm being the
// module's (docs/design/text.md#one-ln-on-every-target).
//
// Bodies are written out rather than made by `JSON.stringify`, which rounds
// an int past 2^53 and writes 1.0 as 1.
//
// Needs the module (`make wasm-object`) and the debug fennec-server (`cargo
// build -p fennec-server`, or FENNEC_SERVER); skipped without them, and in
// CI a failure (`make cloudflare-test` builds both).

import { after, before, describe, test } from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createHmac } from 'node:crypto';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Fennec } from './runtime.mjs';

const here = (path) => fileURLToPath(new URL(path, import.meta.url));
const SERVER = process.env.FENNEC_SERVER ?? here('../../target/debug/fennec-server');
const WASM = here('fennec.wasm');
const missing = !existsSync(WASM) ? 'fennec.wasm: make wasm-object' : !existsSync(SERVER) ? 'the debug fennec-server: cargo build -p fennec-server' : null;
if (missing && process.env.CI) throw new Error(`parity.test.js needs ${missing}`);
const skip = missing ? `needs ${missing}` : false;
const wasm = missing ? null : new WebAssembly.Module(readFileSync(WASM));

const TOKEN = 'parity-test-server-token';
const SECRET = 'parity-test-jwt-secret-of-at-least-32-bytes';

const servers = new Set();
after(() => servers.forEach((s) => s.stop()));

/** A fennec-server over a file of its own, or over the image `file`. */
async function serve({ extra = [], policy, file } = {}) {
  const dir = mkdtempSync(join(tmpdir(), 'fennec-parity-'));
  writeFileSync(join(dir, 'jwt.secret'), SECRET);
  if (file) writeFileSync(join(dir, 'data.fennec'), file);
  if (policy) writeFileSync(join(dir, 'policy.txt'), policy);
  const args = [
    '--file', join(dir, 'data.fennec'), '--http', '127.0.0.1:0', '--http-token', TOKEN,
    '--auth-delay', '0', '--sync', 'off', '--no-checkpoint',
    ...(policy ? ['--jwt-secret-file', join(dir, 'jwt.secret'), '--policy', join(dir, 'policy.txt')] : []),
    ...extra,
  ];
  const child = spawn(SERVER, args, { stdio: ['ignore', 'ignore', 'pipe'] });
  const server = {
    url: null,
    /** Its file, the server ended as an operator ends it. */
    async file() {
      const ended = new Promise((resolve) => child.once('exit', resolve));
      child.kill('SIGTERM');
      await ended;
      const bytes = new Uint8Array(readFileSync(join(dir, 'data.fennec')));
      server.stop();
      return bytes;
    },
    stop() {
      servers.delete(server);
      child.kill('SIGKILL');
      rmSync(dir, { recursive: true, force: true });
    },
  };
  servers.add(server);
  let log = '';
  server.url = await new Promise((resolve, reject) => {
    child.stderr.on('data', (d) => {
      log += d;
      const at = /listening on: (http:\/\/\S+)/.exec(log);
      if (at) resolve(at[1]);
    });
    child.on('exit', () => reject(new Error(`fennec-server exited: ${log}`)));
  });
  return server;
}

const text = (bytes) => new TextDecoder().decode(bytes);

/** What the server answers: `Fennec.request`'s form, but `wrote`, which no answer of a server says. */
async function asked(server, kind, body, { key, token = TOKEN } = {}) {
  const headers = { authorization: `Bearer ${token}`, 'accept-encoding': 'identity' };
  if (key !== undefined) headers['idempotency-key'] = key;
  const res = await fetch(`${server.url}/${kind}`, { method: 'POST', headers, body });
  const seq = res.headers.get('fennec-seq');
  return {
    status: res.status,
    body: new Uint8Array(await res.arrayBuffer()),
    seq: seq === null ? null : Number(seq),
    replayed: res.headers.get('idempotent-replayed') === 'true',
  };
}

/**
 * What a limit is called in its refusal, by a server and by an object: a flag,
 * of which an object has none, and its class's limit, or that none sets it.
 * Let differ by these words and under their status alone: where the server
 * says its own there, the module has to say the object's.
 */
const CALLED = {
  413: [["this server's ceiling (--http-max-answer-bytes)", "this object's ceiling (limits.answer)"]],
  400: [['rows (--request-max-rows)', 'rows (limits.rows)'], ['rows (--call-max-rows)', 'rows (whatever limits.rows says)']],
};
/** The server's answer `want`, a limit in it called as an object calls it. */
const ours = (want) => (CALLED[want.status] ?? []).reduce((said, names) => said.replace(...names), text(want.body));

/** A database in each, over the image `file` where one is given, and `ask`, which sends both the same and holds the module's answer to the server's. */
async function pair(opts = {}) {
  const server = await serve(opts);
  const db = await Fennec.open(wasm, { memory: 64 << 20 });
  if (opts.file) db.load(opts.file);
  const ask = async (kind, body, { key, claims, token } = {}) => {
    const said = `${kind} ${key === undefined ? '' : `under ${key} `}${typeof body === 'string' ? body : `${body.length} bytes`}`;
    const want = await asked(server, kind, body, { key, token });
    const before = db.changeSeq;
    const { wrote, ...got } = db.request(kind, body, claims ? { key, claims } : { key });
    assert.equal(text(got.body), ours(want), said);
    assert.deepEqual([got.status, got.seq, got.replayed], [want.status, want.seq, want.replayed], said);
    if (db.changeSeq !== before) assert.ok(wrote, said);
    return { ...got, wrote, text: text(got.body), json: () => JSON.parse(text(got.body)) };
  };
  return {
    server,
    db,
    ask,
    /** A statement and its parameters, each the JSON it is written as. */
    q: (query, params, opts) => ask('query', line(query, params), opts),
    batch: (lines, opts) => ask('batch', lines.map((l) => (Array.isArray(l) ? line(...l) : line(l))).join('\n'), opts),
    stop: () => server.stop(),
  };
}

/** A `/query`'s body; `params` its JSON as it is sent. */
const line = (query, params) => `{"query":${JSON.stringify(query)}${params === undefined ? '' : `,"params":${params}`}}`;

/** A token of `claims` as an identity provider signs one. */
function minted(claims) {
  const part = (v) => Buffer.from(typeof v === 'string' ? v : JSON.stringify(v)).toString('base64url');
  const head = `${part({ alg: 'HS256', typ: 'JWT' })}.${part(claims)}`;
  return `${head}.${createHmac('sha256', SECRET).update(head).digest('base64url')}`;
}

/**
 * The number a request is kept under beside its key: FNV-1a over its method,
 * its path and its body, as a server hashes it, and `reads`, the claims its
 * statement reads, which the module hashes too.
 */
function hashed(kind, body, ...reads) {
  let h = 0xcbf29ce484222325n;
  for (const part of ['POST', `/${kind}`, body, ...reads]) {
    for (const b of [...Buffer.from(part), 0xff]) h = BigInt.asUintN(64, (h ^ BigInt(b)) * 0x100000001b3n);
  }
  return BigInt.asIntN(64, h);
}

// A schema of every kind of field, index and option, and rows of it.
const SCHEMA = [
  'create collection docs (title text required @text, lang text @hash, code text @unique, n int @sorted, at timestamp @ttl(30d), tags [text], meta json, name text collate tr, emb vector<4> @hnsw(cosine, quant=int8), email text nocase @unique @text)',
  'create index on docs (meta.src) @hash',
  'create collection notes (doc int @hash, body text, stars int @sorted, words sparse<1000> @inverted, spot geo @geo, ok bool, ratio float, raw bytes, days [int], shares [float])',
  'create index on notes (doc, stars desc) @sorted',
];
const DOCS = Array.from({ length: 30 }, (_, i) => ({
  title: `document ${i} about ${['deserts', 'foxes', 'vectors'][i % 3]}`,
  lang: ['en', 'tr', 'de'][i % 3],
  code: `D-${i}`,
  n: i,
  at: new Date(Date.UTC(2035, 0, 1) + i * 3_600_000).toISOString(),
  tags: ['a', 'b'].slice(0, (i % 2) + 1),
  meta: { src: i % 2 ? 'web' : 'app', items: [i, 0.5], deep: { list: [[1, 2], [3.25]] } },
  name: ['çay', 'ırmak', 'Istanbul', 'ilk'][i % 4],
  emb: [Math.cos(i), Math.sin(i), 0.5, i % 3],
}));

async function filled(p) {
  for (const s of SCHEMA) assert.equal((await p.q(s)).status, 200, s);
  assert.equal((await p.q('put docs $1', JSON.stringify([DOCS]))).text, '{"affected":30}');
  const notes = [
    'insert notes {doc: 1, body: "a note", stars: 3, words: "{3:0.5,7:1.25}/1000", spot: [28.97, 41.01], ok: true, ratio: 0.1, raw: "hi", days: [1, 2], shares: [1, 2.5]}',
    'insert notes [{doc: 1, body: "another", stars: 5, words: "{3:0.1}/1000", spot: [29, 41]}, {doc: 2, body: null, ok: false, ratio: -0.0}]',
  ];
  for (const s of notes) assert.equal((await p.q(s)).status, 200, s);
}

describe('a request answered in the module, and by fennec-server', { skip }, () => {
  let p;
  before(async () => {
    p = await pair();
    await filled(p);
  });
  after(() => p?.stop());

  test('reads', async () => {
    for (const [query, params] of [
      ['get docs'],
      ['get docs limit 5'],
      ['get docs limit 0'],
      ['get docs order id desc limit 3 offset 2'],
      ['get docs limit $1 offset $2', '[2, 1]'],
      ['get docs select title, n, meta where n > $1 and lang = $2 order n desc limit 3', '[10, "tr"]'],
      ['get docs select id, meta.src, meta.items, meta.deep.list where id = 3'],
      ['get docs select title match title "foxes" limit 4'],
      ['get docs select code near emb $1 exact limit 3', '[[1, 0, 0.5, 1]]'],
      ['get docs select code match title "fox" fuzzy prefix limit 3'],
      ['get docs select code near emb [1, 0, 0.5, 1] where lang = "tr" limit 3'],
      ['get docs select code match title "deserts" near emb $1 fuse limit 3', '[[1, 0, 0.5, 1]]'],
      ['get docs select highlight(title) match title "vectors" limit 2'],
      ['get docs where n < 20 limit 0 facet lang, tags top 3'],
      ['get docs where n < 20 limit 2 facet lang'],
      ['get docs select name order name collate tr limit 4'],
      ['get docs select lang, count(*) as c, avg(n) as mean, min(n), max(n), sum(n) group lang order c desc, lang'],
      ['get docs select bucket(at, 1d) as day, approx_count_distinct(lang) as langs group day having count(*) > 5'],
      ["get docs select bucket(at, 1mo, 'Europe/Istanbul') as m, count(*) as c group m"],
      ['get docs count'],
      ['get docs where n > 1000 count'],
      ['get docs select code where id <= 2 lookup notes on doc select body'],
      ['get docs select code where id <= 2 lookup notes on doc select body order stars desc limit 1'],
      ['get docs select code lookup notes on doc required select body, stars'],
      ['get docs where meta.src = "web" count'],
      ['get docs select id where id in $1 order id', '[[3, 1, 2]]'],
      ['get docs select id where id in (get notes select doc)'],
      ['get docs select id, n * 2 as twice, upper(lang) as l where n between 3 and 5'],
      ['get docs select n / 4 as q, n / 4.0 as f, 0 - n as minus, greatest(n, 3) as g, len(title) as l where n < 6'],
      ['get notes'],
      ['get notes select words, spot, raw, ratio, days, shares'],
      ['get notes select body near words $1 limit 2', '["{3:1.0}/1000"]'],
      ['get notes select body, distance(spot, [29, 41]) as m near spot [29, 41] limit 1'],
      ['get notes select body where within(spot, [28, 40, 30, 42])'],
      ['get notes where body = null'],
      ['get notes select id, case when stars > 3 then "many" else null end as much, coalesce(body, "none") as b'],
      ['SELECT id, title FROM docs WHERE n >= 3 AND lang = \'en\' ORDER BY n LIMIT 2'],
      ['SELECT d.code, n.body FROM docs d JOIN notes n ON n.doc = d.id'],
      ['SELECT lang, COUNT(*) AS c FROM docs GROUP BY lang HAVING COUNT(*) > 1 ORDER BY c DESC, lang'],
      ['explain get docs where lang = "en" and n >= 3 order n limit 5'],
      ['explain get docs near emb $1 limit 3', '[[1, 0, 0.5, 1]]'],
      ['collections'],
      ['describe docs'],
      ['describe notes'],
    ]) {
      const a = await p.q(query, params);
      assert.equal(a.status, 200, `${query}: ${a.text}`);
      // A read says no change, and nothing to store.
      assert.equal(a.seq, null, query);
      assert.equal(a.wrote, false, query);
    }
  });

  // A term that fails, a field no collection has, fails at the first row
  // tested: which rows an index or an id leaves to be tested is what the
  // statement answers, and not only how long it takes.
  test('which rows a filter tests, where one of its terms fails at a row', async () => {
    const terms = [
      ['n = "x"'], ['n != "x"'], ['n = $1', '["x"]'], ['at = true'], ['n between 40 and 50'], ['n = 9007199254740993'],
      ['code = "none"'], ['lang in ("none", "neither")'], ['meta.src = 5'], ['id = 99'], ['id in (98, 99)'],
      ['id > 30'], ['id > 29'], ['id >= 31'], ['id > $1', '[30]'], ['31 <= id'], ['id > 30.5'], ['id > 30 and n > 3'], ['id between 40 and 50'], ['id < 1'],
    ];
    for (const [term, params] of terms) {
      for (const query of [`get docs where nope != 1 and ${term}`, `get docs where nope != 1 and ${term} count`, `get docs where ${term}`, `get docs where ${term} order lang limit 2`]) {
        await p.q(query, params);
        await p.q(`explain ${query}`, params);
      }
    }
    for (const term of ['doc = 1 and stars = "x"', 'doc = 1 and stars != "x"', 'doc = 1 and stars > 9007199254740993', 'doc = "x"', 'doc in (1, "x") and stars > 2', 'stars = true', 'stars = 9007199254740993', 'ratio = "x"']) {
      for (const query of [`get notes where nope != 1 and ${term}`, `get notes where ${term} order id`]) {
        await p.q(query);
        await p.q(`explain ${query}`);
      }
    }
  });

  test('numbers, texts and values, in a text, in parameters and in an answer', async () => {
    await p.q('create collection v (i int, f float, t text, b bool, ts timestamp, j json, xs [int], fs [float], e vector<3>, h vector<2, f16>)');
    let took = 0;
    for (const params of [
      '[{"i": 9007199254740993}]',
      '[{"i": -9007199254740993}]',
      '[{"i": 9223372036854775807}]',
      '[{"i": -9223372036854775808}]',
      '[{"i": 9223372036854775808}]',
      '[{"i": 1e3}]',
      '[{"i": 1.0}]',
      '[{"i": 1.5}]',
      '[{"f": 1}]',
      '[{"f": 1.0}]',
      '[{"f": 0.1}]',
      '[{"f": -0.0}]',
      '[{"f": 1e308}]',
      '[{"f": 1e309}]',
      '[{"f": 5e-324}]',
      '[{"f": 9007199254740993}]',
      '[{"f": 1e21}]',
      '[{"f": 123456789012345680000}]',
      '[{"t": "é ü ñ 漢字 🦊 \\ud83e\\udd8a \\u0000 \\" \\\\ \\/ \\n\\t"}]',
      '[{"t": "\\ud83e"}]',
      '[{"t": ""}]',
      '[{"b": true, "ts": "2026-12-25T10:20:30.123Z"}]',
      '[{"ts": 1798194030123}]',
      '[{"ts": "2026-12-25"}]',
      '[{"ts": "nonsense"}]',
      '[{"j": null}]',
      '[{"j": 9007199254740993}]',
      '[{"j": [1, 2, 3]}]',
      '[{"j": [1.0, 2.50, 1e2]}]',
      '[{"j": [9007199254740993, 0.1]}]',
      '[{"j": [[0.1, 0.2], [16777217, 3]]}]',
      '[{"j": {"a": [0.1, 1], "b": {"c": [16777217]}, "a b": null, "": 1}}]',
      '[{"j": "text"}]',
      '[{"j": {"a": 1, "a": 2}}]',
      '[{"xs": [16777217, 9007199254740993, -1]}]',
      '[{"xs": [1.5]}]',
      '[{"xs": []}]',
      '[{"fs": [0.1, 16777217, 1e300]}]',
      '[{"e": [0.1, 0.2, 0.3], "h": [0.1, 1000.5]}]',
      '[{"e": [0.1, 0.2]}]',
      '[{"e": [0.1, 0.2, 1e39]}]',
      '[{"h": [70000, 0]}]',
      '[{"e": "x"}]',
      '[{"nope": 1}]',
      '[[{"i": 1}, {"i": 2}]]',
      '[{"i": null, "f": null, "t": null, "b": null, "ts": null, "j": null, "xs": null, "fs": null, "e": null, "h": null}]',
    ]) {
      if ((await p.q('insert v $1 returning *', params)).status === 200) took++;
    }
    assert.ok(took > 25, `${took} of them written`);
    for (const query of [
      'insert v {i: 9007199254740993} returning i',
      'insert v {i: 9223372036854775807, f: 0.1, xs: [9007199254740993]} returning *',
      'insert v {i: 9223372036854775808}',
      'insert v {j: {a: [0.1, 16777217, 1.0], b: [[1, 2], [3.5]]}} returning j',
      'insert v {j: [1.0, 2]} returning j',
      'get v select i where i = 9007199254740993',
      'get v select i where i > 9007199254740992 order i',
      'get v select sum(i), avg(f), max(i), min(i)',
      'get v select i + 1 where i = 9007199254740993',
      'get v select i + 1 where i = 9223372036854775807',
      'get v select i * 1.0 where i = 9007199254740993',
      'get v select j where j.a = 2',
      'get v select 1.0, 1, -0.0, 1e21, 1e-7, 0.1 + 0.2, null, true, "é" limit 1',
      'get v order id',
    ]) {
      await p.q(query);
    }
    for (const [query, params] of [
      ['get v select i where i = $1', '[9007199254740993]'],
      ['get v select i where i in $1 order i', '[[9007199254740993, 9223372036854775807]]'],
      ['get v select id where j = $1', '[[1.0, 2.50, 1e2]]'],
      ['set v {j: $1} where i = 9007199254740993 returning i, j', '[[0.1, 16777217]]'],
      ['set v {i: i + 1} where i = $1 returning i', '[9007199254740993]'],
      ['get v select $1 as a, $2 as b, $3 as c, $4 as d limit 1', '[1, 1.0, "é", null]'],
      ['get v select f where f = $1', '0.1'],
      ['get v select id where t = $1', '{"a": 1}'],
      ['get v select id where i = $1', '[]'],
      ['get v select id where i = $1', '[1, 2]'],
      ['get v select id where i = $1', 'null'],
      ['get v select id where i = $1'],
    ]) {
      await p.q(query, params);
    }
  });

  test('writes: the count, the rows and the change each leaves the database at', async () => {
    for (const [query, params] of [
      ['insert notes {doc: 9, body: "x"}'],
      ['insert notes {doc: 9, body: "y"} returning id, body'],
      ['insert notes $1 returning *', '[[{"doc": 9, "body": "z"}, {"doc": 9, "body": "é", "ratio": 1.0}]]'],
      ['put notes {id: 1000, doc: 9, body: "put"} returning *'],
      ['put notes {id: 1000, doc: 9, body: "again"}'],
      ['insert docs {title: "x", code: "D-1"} if absent'],
      ['insert docs {title: "x", code: "D-1", n: 7} if absent else set {n: n + 1} returning code, n'],
      ['set notes {stars: 1} where doc = 9 returning id, stars'],
      ['set notes {stars: stars + 1} where doc = 9'],
      ['set notes {stars: 0} where doc = 9 order id desc limit 1 returning id'],
      ['set notes {stars: 0} where doc = 12345'],
      ['set notes {stars: 0} where doc = 9 order id limit 3 require 3'],
      ['set notes {stars: 0} where doc = 9 require 5'],
      ["set notes {stars: 0} where doc = 9 require 6 else 'too few notes'"],
      ["get notes where doc = 77 require 1 else 'no such doc'"],
      ['del notes where doc = 9 order id limit 1 returning id'],
      ['del notes where doc = 9'],
      ['del notes where doc = 9'],
      ['alter collection notes add field extra int'],
      ['alter collection notes rename field extra to more'],
      ['alter collection notes drop field more'],
      ['create collection if not exists notes (doc int)'],
      ['create collection tmp (a int, b text)'],
      ['insert tmp [{a: 1, b: "x"}, {a: 2, b: "x"}]'],
      ['create index on tmp (a) @hash'],
      ['create index on tmp (a) @hash'],
      ['create index on tmp (b) @unique'],
      ['create index on tmp (a, b) @unique'],
      ['create index on tmp (a, b) @unique'],
      ['drop index on tmp (a, b)'],
      ['drop index on tmp (a, b)'],
      ['drop index on tmp (a)'],
      ['drop collection tmp'],
      ['drop collection tmp'],
      ['drop collection if exists tmp'],
    ]) {
      const a = await p.q(query, params);
      assert.equal(a.seq !== null, a.status < 300, query);
    }
  });

  test('refusals: every kind, in the words and the status', async () => {
    const met = new Set();
    for (const [query, params] of [
      ['get nope limit 1'],
      ['get docs where'],
      ['get docs where nope = 1'],
      ['gett docs'],
      [''],
      ['   '],
      ['-- nothing'],
      ['get docs; get notes'],
      ['get docs;'],
      ['get docs where title = "unended'],
      ['get docs limit 99999999999999999999'],
      ['get docs near emb [1, 2] limit 1'],
      ['get docs near title [1, 2] limit 1'],
      ['get docs near emb $1 limit 1', '["x"]'],
      ['get docs near emb $1 limit 20000', '[[1, 0, 0, 0]]'],
      ['get docs where n = "x"'],
      ['get docs where title > 5'],
      ['insert docs {title: "x", code: $1}', '["D-1"]'],
      ['insert docs {code: "none"}'],
      ['insert docs {title: "x", nope: 1}'],
      ['insert docs {id: 1, title: "x"}'],
      ['put docs {n: "not a number"}'],
      ['set docs {n: "x"} where id = 1'],
      ['set docs {n: 1} where code = "none" require 1'],
      ["set docs {n: 1} where code = 'none' require 1 else 'no such code'"],
      ["del docs where code = 'none' require 1 else 'a \"quoted\" reason é'"],
      ['set docs {code: "D-2"} where code = "D-1"'],
      ['get docs select code, distance(emb, $1) as d near emb $1 limit 3', '[[1, 0, 0.5, 1]]'],
      ['create collection docs (a int)'],
      ['create collection _mine (a int)'],
      ['create collection x (a nope)'],
      ['create collection x (a int, a text)'],
      ['create collection x (e vector<0>)'],
      ['create index on docs (lang) @sorted'],
      ['create index on docs (nope) @hash'],
      ['drop index on docs (title, n)'],
      ['alter collection docs add field n int'],
      ['put _idempotency {key: "x"}'],
      ['del _statements where id = 1'],
      ['drop collection _idempotency'],
      ['compact _idempotency'],
      ['alter collection _policy add field x int'],
      ['insert _x {a: 1}'],
      ['call nope'],
      ['call nope $1', '[{}]'],
      ['describe statement nope'],
      ['drop statement nope'],
      ['get docs select nope(n)'],
      ['get docs select n / 0 where id = 1'],
      ['get docs select highlight(title)'],
      ['describe nope'],
      [`get docs where ${'('.repeat(600)}n = 1${')'.repeat(600)}`],
      // A text that is no time, written, compared, and in a list beside one that is.
      ['put docs {title: "x", at: "yesterday"}'],
      ['put docs $1', '[{"title": "x", "at": "2026-13-01"}]'],
      ['get docs where at > "yesterday" count'],
      ['get docs where at = $1 count', '["2026-02-30T00:00:00Z"]'],
      ['get docs where at in ("2026-01-01T00:00:00Z", "soon") count'],
      ['get docs where at in $1 count', '[["2026-01-01T00:00:00Z", "soon"]]'],
    ]) {
      const a = await p.q(query, params);
      met.add(a.status);
      assert.equal(a.wrote, false, query);
    }
    assert.deepEqual([...met].sort(), [200, 400, 403, 404, 409, 412], 'the statuses this list is for');
    // A 404 says that it is not there and a 409 that it is there already, each kind once.
    const said = async (query, opts) => {
      const a = await p.q(query, undefined, opts);
      return [a.status, a.json().error];
    };
    assert.deepEqual(await said('get nope limit 1'), [404, 'not found: collection `nope`']);
    assert.deepEqual(await said('create collection docs (a int)'), [409, 'already exists: collection `docs`']);
    assert.deepEqual(await said('create collection x (a int, a text)'), [400, 'query error: duplicate field `a`']);
    assert.deepEqual(await said('put docs {title: "x", at: "yesterday"}'), [400, 'field `at`: invalid timestamp: `yesterday`, not like `2026-12-25T07:00:00Z`']);
  });

  // The file a server left, a statement of its broken: its call is refused in
  // a sentence, which says what it is without a kind.
  test('a statement that is broken, in the words of both', async () => {
    const left = await pair({ file: new Uint8Array(readFileSync(here('../../crates/fennec-core/tests/statements.fennec'))) });
    try {
      const a = await left.q('call stale');
      assert.equal(a.status, 409);
      assert.match(a.json().error, /^statement `stale` is broken: its text reads as another statement /);
      for (const query of ['call nope', 'call stale {}', 'describe statement stale', 'drop statement nope']) await left.q(query);
    } finally {
      left.stop();
    }
  });

  // A text's own list holds a value for each place it names and none besides
  // but an empty list (`fennec_ql::held`), counted before anything else is
  // asked of it: a `del` whose `'$1'` was a text took every row, and a list of
  // documents handed as many parameters wrote the first of them.
  test('a value for each place a text names, and none besides', async () => {
    const rows = await p.q('get docs order id');
    const keyed = { key: 'miscounted' };
    // Past the 32 places a server keeps beside a text.
    const wide = `get docs where n in [${Array.from({ length: 39 }, (_, i) => `$${i + 2}`)}] count`;
    const forty = (first) => `[${first}${', 1'.repeat(39)}]`;
    for (const [query, params, opts] of [
      ['put docs $1', '[{"title": "a"}, {"title": "b"}]'],
      ['put docs $1', '[{"title": "a"}, {"title": "b"}]', keyed],
      ['insert docs $1', '[{"title": "a"}, {"title": "b"}, {"title": "c"}]'],
      ["del docs where lang != '$1'", '["en"]'],
      ["del docs where lang != '$1'", '["en"]', keyed],
      ["del docs where lang != '$1' and n > $2", '["en", 0]'],
      ['insert docs {title: $1, n: $3}', '["a", 1, 2]'],
      ['set docs {n: $1} where lang = "none"', '[1, 2]'],
      ['get docs where n > $1 limit 1', '[1, 2]'],
      ['get docs where n > $1 limit 1', '[]'],
      ['get docs where n > $1 limit 1', 'null'],
      ['get docs where n > $1 limit 1', '{}'],
      ['get docs where n > $1 limit 1'],
      // Over no row that asks for it.
      ['del docs where lang = "none" and n > $1', '[]'],
      ['del docs where lang = $1 and n > $2', '["none"]'],
      ['get docs limit 1', '[1]'],
      ['get docs limit 1 -- $1', '[1]'],
      ['get docs limit $1 offset $3', '[1, 2, 0]'],
      ['get docs where id = $0', '[1]'],
      // Whatever the statement, and before what it would be refused for.
      ['collections', '[1]'],
      ['describe docs', '[1]'],
      ['statements', '[1]'],
      ['explain get docs', '[1]'],
      ['create collection x (a int)', '[1]'],
      ['create collection docs (a int)', '[1]'],
      ['create index on docs (n) @sorted', '[1]'],
      ['create statement s($a int) as get docs select id where n = $a', '[1]'],
      ['drop collection docs', '[1]'],
      ['compact', '[1]'],
      ['compact', '[1]', keyed],
      ['get nope where a = $1', '[1, 2]'],
      ['insert _mine {a: $1}', '[1, 2]'],
      ['call nope', '[{}]'],
      ['call nope $1', '[{}, {}]'],
      ['call nope $1', '[]'],
      ['gett docs', '[1]'],
      // One too many beside an empty list, told by its own place; and what is
      // nothing and no list.
      ['set docs {n: $3} where lang = $2', '[0, "none", 1]'],
      ['set docs {n: $3} where lang = $2', '[null, "none", 1]'],
      ['set docs {n: $3} where lang = $2', '["", "none", 1]'],
      ['set docs {n: $3} where lang = $2', '[{}, "none", 1]'],
      ['set docs {n: $3} where lang = $2', '[[[]], "none", 1]'],
      ['set docs {n: $3} where lang = $2', '[[], "none", 1, null]'],
      ['set docs {n: $3} where lang = $2', '[[], "none", 1, [], "memo"]'],
      ['set docs {n: $3} where lang = $2', '[[], "none"]'],
      ['put docs $1', '[{"title": "a"}, [], {"title": "b"}]'],
      ["get docs select id where lang = '$1'", '[[0]]'],
      [wide, forty('0')],
      [wide, forty('[]').replace(/1]$/, '1, 1]')],
    ]) {
      const a = await p.q(query, params, opts);
      assert.equal(a.status, 400, `${query}: ${a.text}`);
      assert.equal(a.wrote, false, query);
    }
    assert.equal((await p.q('get docs order id')).text, rows.text);
    for (const [query, params] of [
      ['get docs select id where id = $2 and n = $1', '[0, 1]'],
      ['get docs select id where id = $1 and n < $1', '[1]'],
      ['get docs limit 1', '[]'],
      ['get docs limit 1', '{}'],
      ['put docs $1', '[[]]'],
      ["get docs select id where lang = '$1' or n = $1", '[3]'],
      // An empty list to spare holds nothing, wherever it stands.
      ['set docs {n: $3} where lang = $2', '[[], "none", 1]'],
      ['set docs {n: $3} where lang = $2', '[[], "none", 1, [], []]'],
      ['get docs limit 1', '[[]]'],
      ['put docs $1', '[[], []]'],
      ['collections', '[[]]'],
      ["get docs select id where lang = '$1'", '[[]]'],
      [wide, forty('[]')],
    ]) {
      assert.equal((await p.q(query, params)).status, 200, query);
    }
    assert.equal((await p.q('get docs order id')).text, rows.text);
  });

  // Two sides never of one kind have no order between them but by their
  // kinds, every row on one side or none (`Database::kinds_held`): `del docs
  // where n < $1` handed `"5"`, as a form sends it, took them all.
  test('a comparison with another kind, wherever a statement makes one', async () => {
    const rows = await p.q('get docs order id');
    const keyed = { key: 'kinds' };
    for (const [query, params, opts] of [
      ['get docs select id where n < "5"'],
      ['get docs select id where n < "5"', undefined, keyed],
      ['get docs select id where title > 5'],
      ['get docs select id where 5 < title'],
      ['get docs select id where id < $1', '["5"]'],
      ['get docs select id where n < true'],
      ['get docs select id where n between $1 and 5', '["1"]'],
      ['get docs select id where n between 1 and $1', '["5"]'],
      ['get docs select id where tags < "a"'],
      ['get notes select id where ok < 1'],
      ['get notes select id where ratio >= "1"'],
      ['get notes select id where raw < 5'],
      ['get notes select id where days < 5'],
      ['get notes select id where spot < 5'],
      // A text beside a time is the time it names, or no time.
      ['get docs select id where at > "yesterday"'],
      ['get docs select id where at < $1', '["soon"]'],
      ['get docs select id where at < $1', '["1735689600000"]'],
      ['get docs select id where at < $1', '["2035-01-01T00:00:00+99:00"]'],
      ['get docs select id where at < $1', '["28-02-26"]'],
      ['get docs select id where at < $1', '["-000001-01-01T00:00:00Z"]'],
      ['del docs where at < "soon"'],
      // Equality, a list no value of which may be met, and under a `not` any
      // that may not.
      ['get docs select id where n = "5"'],
      ['del docs where n != $1', '["5"]'],
      ['get docs select id where n in $1', '[["5"]]'],
      ['get docs select id where not n in $1', '[[5, "5"]]'],
      ['get docs select id where title in (get notes select stars)'],
      // What a filter left out leaves, handed what is no time.
      ["get docs select id where $1 = '' or at >= $1", '["soon"]'],
      // What is worked out of a field, and two fields.
      ['get docs select id where n * 2 < $1', '["5"]'],
      ['get docs select id where n < coalesce($1, 5)', '["5"]'],
      ['get docs select id where greatest(n, 3) < "5"'],
      ['get docs select id where len(title) < "5"'],
      ['get docs select id where n < title'],
      // In each place that holds a condition, and in what only explains one.
      ['get docs select id, case when n < "5" then 1 else 2 end as c limit 2'],
      ['get docs select n < "5" as b limit 1'],
      ['get docs select id order n < "5"'],
      ['get docs select lang, count(*) as c group lang having c > "5"'],
      ['get docs select code lookup notes on doc where stars < "5"'],
      ['get docs select id where id in (get notes select doc where stars < "5")'],
      ['explain get docs where n < "5"'],
      // Writes, alone and under a key.
      ['del docs where n < $1', '["5"]'],
      ['del docs where n < $1', '["5"]', keyed],
      ['del docs where not id in (get docs select title as t group title)'],
      ['set docs {lang: "x"} where n >= $1', '["5"]'],
      ['set docs {lang: "x"} where n >= $1 require 1', '["5"]'],
      ['set docs {n: case when n < "5" then 1 else 2 end} where id = 1'],
      ['set docs {n: 1} where title > 5 order id limit 1 returning id'],
    ]) {
      const a = await p.q(query, params, opts);
      assert.equal(a.status, 400, `${query}: ${a.text}`);
      assert.match(a.text, /between them holds for every row or for none|names no time/, query);
      assert.equal(a.wrote, false, query);
    }
    // What answers one of several values, asked by each: beside anything, alone,
    // as a key, and where `least` chooses.
    for (const [query, params] of [
      ["get docs select id where coalesce(n, '0') != '5'"],
      ['del docs where coalesce(n, $1) != 5', '["0"]'],
      ["get notes select id where coalesce(ok, 'false')"],
      ["get docs select id order coalesce(at, '1970-01-01') desc limit 1"],
      ["del docs order coalesce(at, '1970-01-01') limit 1"],
      ["get docs select max(coalesce(at, '1970-01-01')) as m"],
      ['set docs {n: least(n + 5, $1)}', '["10"]'],
      // A column under the field's own name, one moment as two groups, and a
      // row's milliseconds beside its time.
      ["get docs select lang, coalesce(sum(n), '0') as n group lang having n >= 1"],
      ['get docs select coalesce(at, $1) as at, count(*) as c group at', '["2026-01-05"]'],
      ['get docs select count(distinct coalesce(at, $1)) as c', '["2026-01-05"]'],
      ["del docs where coalesce(at, n) < '2026-01-01'"],
      ['get docs select id where coalesce(at, 0) >= $1', '["1970-01-01T00:00:00.000Z"]'],
    ]) {
      const a = await p.q(query, params);
      assert.equal(a.status, 400, `${query}: ${a.text}`);
      assert.match(a.text, /not by what they hold/, query);
      assert.equal(a.wrote, false, query);
    }
    assert.equal((await p.q('get docs order id')).text, rows.text);
    // Its own kind, a `null`, a list one value of which may be met, a filter
    // left out, a json field's any kind, and what is refused for something else.
    for (const [query, params, status] of [
      ['get docs select id where n < 2.5', undefined, 200],
      ['get docs select id where n < $1', '[null]', 200],
      ['get docs select id where n = 5', undefined, 200],
      ['get docs select id where n in $1', '[[5, "5"]]', 200],
      ["get docs select id where $1 = '' or at >= $1", '[""]', 200],
      ["get docs select id where $1 = '' or at >= $1", '["2026-01-01"]', 200],
      ['get docs select id where at < $1', '["2035-01-01T05:00:00Z"]', 200],
      ['get docs select id where at < $1', '["2035-01-01 05:00:00 +0000 UTC"]', 200],
      ['get docs select id where at < $1', '["2035-01-01T05:00:00+03:00[Europe/Istanbul]"]', 200],
      ['get docs select id where at < $1', '[2051240400000]', 200],
      ['get docs select id where meta.src < 5', undefined, 200],
      ['get docs select id where meta < $1', '["5"]', 200],
      // A time and a number are one kind, and a path into a json field is of any.
      ['get docs select id where at = $1', '[2051240400000]', 200],
      ['get docs select id where coalesce(at, 0) < $1', '[2051240400000]', 200],
      ['get docs select id where coalesce(at, 0) > $1', '["1970-01-01T00:00:00.000Z"]', 200],
      ["get docs select id, coalesce(n, '-') as n order coalesce(n, 0), id", undefined, 200],
      ["get docs select lang, coalesce(max(n), '-') as n group lang having max(n) > 1", undefined, 200],
      ["get docs select coalesce(at, 'never') as at, count(*) as c group at", undefined, 200],
      ['get docs select id where greatest(at, $1) = $1', '[2051240400000]', 200],
      ['get docs select id where case when at < $1 then n else 0 end = 0', '[2051240400000]', 200],
      ["get docs select id where meta.src = true or meta.src = 'web'", undefined, 200],
      ['get docs select id where meta = $1', '[{"src": 1}]', 200],
      ['get docs select id where meta = $1', '[null]', 200],
      ["get docs select id order coalesce(at, meta.src), coalesce(at, timestamp('1970-01-01'))", undefined, 200],
      ['get docs select id where meta.src = $1', '[[["x", 1], [true]]]', 200],
      ['get notes select id where raw < $1', '[[104, 200]]', 200],
      ['get docs select id where nope < "5"', undefined, 404],
      ['get docs select id where nope(n) = 5', undefined, 400],
      ['get notes select id where expired()', undefined, 400],
      ['get nope where a < "5"', undefined, 404],
    ]) {
      assert.equal((await p.q(query, params)).status, status, query);
    }
    // A key a refused write was sent under runs its next.
    assert.equal((await p.q('set docs {n: n} where id = 1', undefined, keyed)).replayed, false);
  });

  // What the parser and the engine refuse where they took the nearest thing
  // a text held: one code, read here by a 32-bit build of it.
  test('what a text is not taken for', async () => {
    await p.q('create collection w (k text @unique, n int, at timestamp)');
    await p.q('insert w {k: "one", n: 1, at: 0}');
    const new_ = 'insert w {k: "new"} if absent else set';
    for (const query of [
      // A value where a test stands, and a key that reads no field.
      "get docs where \"lang = 'en'\"",
      "del docs where 'n > 5'",
      'del docs where 5',
      'del docs order 1 desc limit 1',
      'get docs select id order 1',
      'get docs select id order 1 + 1',
      'get docs select id order "n"',
      // Escapes, PostgreSQL's operators over json, and a date with no quotes.
      "get docs select id where title like '50\\%'",
      "get docs select id where lang = 'C:\\Users'",
      "get docs select id where lang = 'C:\\backup'",
      "insert w {k: 'C:\\files'}",
      "set docs {meta: meta #- '{src}'} where id = 1",
      "get docs select id where meta #>> '{src}' = 'web'",
      'del docs where at < 2035-01-01',
      // A `set` over no row, of a field, a function or a value there is none of.
      'set w {nope: 1} where n > 1000',
      'set w {n: nope} where n > 1000',
      'set w {n: nope(n)} where n > 1000',
      'set w {n: "x"} where n > 1000',
      'set w {at: "2035-02-30"} where n > 1000',
      `${new_} {n: nope(1)}`,
      'create statement unmade() public scans as set w {n: nope(1)} where n > 1000',
      'create statement unmade() as get w select id where nope = 1',
      `${new_} {n: "x"}`,
      `${new_} {k: nope}`,
      'insert w {k: x}',
      // A page beside one row, a `distinct`'s order, and every column of a json field.
      'select count(*) from docs limit 1',
      'select distinct lang from docs order by n',
      'get docs select id where id in (select distinct doc from notes order by stars limit 2)',
      'get docs select meta.* limit 1',
      // Types, terms and settings.
      'create table x (a nope)',
      'create table x (id int primary key, a int identity(1,1))',
      'create collection x (at timestamp @ttl(1M))',
      'create collection x (s text @text(b=4))',
      'create collection x (s text @text(prefix=1))',
      'create collection "" (a int)',
      // An index that stands and answers otherwise.
      'create index if not exists on docs (lang) @unique',
      'create index if not exists on docs (emb) @hnsw(l2)',
      'create index if not exists on docs (title) @text(prefix=3)',
      'create index if not exists on notes (doc, stars desc) @unique',
      // Definitions of any of it.
      'create statement s() as get docs select id where n < "5"',
      'create statement s($n int) as get docs select id where lang < $n',
      'create statement s() claims (sub text) as get docs select id where n < $jwt.sub',
      "create statement s($n int) public check $n < '100' as set docs {n: $n} where id = 1",
      'create statement s() public as set docs {n: nope} where id = 1',
      'create statement s() as get docs select id where "n"',
      'create statement s() as get docs select id where at > 2035-01-01',
    ]) {
      const a = await p.q(query);
      assert.ok(a.status >= 400 && a.status < 500, `${query}: ${a.text}`);
      assert.equal(a.wrote, false, query);
    }
    for (const t of ['2035-01-01T00:00:00+99:00', '28-02-26', '2035-02-30', '2035-01-01T25:00:00Z', 'now', '20350101', '1735689600000', '-000001-01-01T00:00:00Z', '']) {
      assert.equal((await p.q('insert w {at: $1}', JSON.stringify([t]))).status, 400, t);
    }
    for (const t of ['2035-01-01 05:00:00 +0000 UTC', '2035-01-01T05:00:00+03:00[Europe/Istanbul]', '2035-1-8', '2035-01-01T05:00', '2035-01-01 05:00:00.123456789', '+012035-01-01T05:00:00Z', ' 2035-01-01 ']) {
      assert.equal((await p.q('insert w {at: $1} returning at', JSON.stringify([t]))).status, 200, t);
    }
    // And what stays.
    for (const query of [
      'get docs where false',
      'get docs select id where n > 25 and lang',
      'get notes select id where not ok',
      'get docs select id where title like "50!%" escape "!"',
      'insert w {k: "\\ud83d\\ude00\\b\\f\\/caf\\u00e9"} returning k',
      'get docs select id limit 1 #- a note',
      'select id, n from docs order by 2 desc limit 2',
      'get docs select id where n > 2026 - 1 - 1',
      'select d.*, n.body from docs d join notes n on n.doc = d.id',
      'create index if not exists on docs (lang) @hash',
      'create index if not exists on docs (emb) @hnsw(cosine, m=20)',
      'create table wide (id int identity(1,1) primary key, a varchar2(80 byte), b varchar(max), c nchar varying(80))',
      'describe wide',
      'drop collection wide',
      'create statement unmade() public scans as set w {n: 1 / 0} where n > 1000',
      'get w order id',
    ]) {
      assert.equal((await p.q(query)).status, 200, query);
    }
    assert.equal((await p.q('call unmade')).status, 400);
    for (const query of ['drop statement unmade', 'drop collection w']) assert.equal((await p.q(query)).status, 200, query);
  });

  test('a body that is no query, and one that holds more', async () => {
    const bytes = (...b) => new Uint8Array(b);
    for (const body of [
      '',
      ' ',
      'nope',
      'null',
      '[]',
      '"get docs"',
      '{',
      '{}',
      '{"query":"get docs limit 1"',
      '{"query":"get docs limit 1"}}',
      '{"query":"get docs limit 1"} x',
      '{"query":"get docs limit 1",}',
      "{'query':'get docs'}",
      '{"query":5}',
      '{"query":null}',
      '{"query":["get docs"]}',
      '{"params":[]}',
      '{"sql":"get docs limit 1"}',
      '{"sql":"select id from docs limit 1"}',
      '{"sql":7}',
      '{"query":"get docs limit 1","sql":"get notes limit 1"}',
      '{"sql":"get docs limit 1","query":"get notes limit 1"}',
      '{"query":"get docs limit 1","query":"get notes limit 1"}',
      '{"query":"get docs limit 1","params":[],"params":[1]}',
      '{"sql":"get docs limit 1","query":null}',
      '{"sql":"","query":"get docs limit 1"}',
      '{"sql":null,"query":""}',
      '{"sql":null,"query":5}',
      '{"query":"get docs limit 1","params":{"a":1}}',
      '{"query":"get docs limit 1","params":{}}',
      '{"query":"get docs limit 1","params":null}',
      '{"query":"del docs","require":1}',
      '{"query":"del docs","dry_run":true,"params":{"a":1}}',
      '{"sql":"del docs","query":"del docs","limit":1}',
      '{"query":"get docs limit $1","params":2}',
      '{"query":"get docs limit $1","params":"2"}',
      '{"query":"get docs limit $1","params":[2.0]}',
      '{"query":"get docs limit $1","params":[-1]}',
      '{"query":"get docs limit 1","other":[1,{"a":2}]}',
      '{"QUERY":"get docs limit 1"}',
      '{"qu\\u0065ry":"get docs limit 1"}',
      '{"query":"get docs limit 1\\u0000"}',
      '{"query":"get \\ud800 limit 1"}',
      '\n {"query" : "get docs limit 1" , "params" : [ ] } \n',
      '{"query":"get docs limit 1"}\n{"query":"get docs limit 1"}',
      '﻿{"query":"get docs limit 1"}',
      `{"query":"get docs limit 1","params":[${'['.repeat(200)}${']'.repeat(200)}]}`,
      `{"query":"get docs where meta = $1 limit 1","params":[${'['.repeat(100)}1${']'.repeat(100)}]}`,
      '{"query":"get docs limit 1","params":[01]}',
      '{"query":"get docs limit 1","params":[1.]}',
      '{"query":"get docs limit 1","params":[NaN]}',
      '{"query":"get docs limit 1","params":["\\x"]}',
      bytes(0x7b, 0xff, 0x7d),
      bytes(...Buffer.from('{"query":"get docs where lang = \''), 0xc3, ...Buffer.from('\'"}')),
      Buffer.from('{"query":"get docs where lang = \'é\'"}'),
    ]) {
      await p.ask('query', body);
      await p.ask('batch', body);
    }
    // The body in a buffer, as a Worker reads one.
    const { buffer } = new Uint8Array(Buffer.from('{"query":"get docs count"}'));
    assert.equal(text(p.db.request('query', buffer).body), '[{"count":30}]');
  });

  test('batches: each answer, and what stops one', async () => {
    await p.q('create collection b (k text @unique, v int)');
    const b = p.batch;
    await b([['insert b {k: $1, v: $2}', '["a", 1]'], ['insert b {k: $1, v: $2} returning *', '["b", 9007199254740993]'], 'get b select k, v order k', 'get b count']);
    // Reads alone, and beside a schema's.
    await b(['get b select k', ['get b where v > $1 count', '[1]']]);
    await b(['get docs limit 2 facet lang', 'collections', 'describe b', 'get b limit 0']);
    // One line, blank lines, and an end with none.
    await p.ask('batch', '\n\n{"query":"get b count"}\n\r\n  \n{"query":"get b count"}\n');
    // Each kind of refusal, first, between and last.
    for (const bad of [
      'get nope',
      'gett b',
      ['insert b {k: "a"}'],
      ['insert b {k: 5}'],
      ["set b {v: 0} where k = 'zz' require 1"],
      ["set b {v: 0} where k = 'zz' require 1 else 'no such key'"],
      ['insert _mine {a: 1}'],
      ['call nope'],
      ['get b where v = $1'],
      ['create collection b (k int)'],
    ]) {
      await b([bad]);
      await b([bad, 'get b count']);
      await b(['insert b {k: "c", v: 3}', bad, 'get b count']);
      await b(['get b count', bad]);
      await b(['insert b {k: "c", v: 3}', 'get b count', bad]);
    }
    assert.equal((await p.q('get b count')).text, '[{"count":2}]');
    // Lines of a batch that are no line.
    for (const body of ['', '\n', '{"query":"get b"}\nnope', '{"query":"get b"}\n{"query":5}', '{"query":"get b"}\n\n{"params":[1]}', '{"query":"get b; get b"}', '[{"query":"get b"}]']) {
      await p.ask('batch', body);
    }
    // A schema's changes and writes, one block.
    await b(['create collection bb (a int)', 'insert bb {a: 1}', 'create index on bb (a) @hash', 'get bb', 'drop collection bb']);
    await b(['create collection bb (a int)', 'insert bb {a: 1}', 'get nope']);
    assert.equal((await p.q('get bb')).status, 404);
  });

  /** A batch answered `status`: refused, at the line `at`, nothing of it made. */
  const b = async (status, at, lines, opts) => {
    const a = await (typeof lines === 'string' ? p.ask('batch', lines, opts) : p.batch(lines, opts));
    const said = `${JSON.stringify(lines)}: ${a.text}`;
    assert.equal(a.status, status, said);
    if (status >= 300) assert.deepEqual([a.json().completed, a.json().at, a.wrote], [0, at, false], said);
    return a;
  };

  // A batch's lines may share one list: each is held to the places it names
  // (`query::Params::found`), every line before the first runs, whose writes
  // one holding a compact would leave.
  test('a batch: a value missing in any line, and a comparison with another kind', async () => {
    const list = '["a", 7, "b"]';
    await b(200, null, [['set b {v: $2} where k = $1', list], ['set b {v: $2} where k = $3', list], ['get b', list]]);
    const missing = ['get b where v > $1'];
    const put = ['insert b {k: $1, v: $2}', '["m", 1]'];
    await b(400, 1, [put, missing]);
    await b(400, 1, [put, ['get b where v > $1', '[]']], { key: 'missing' });
    await b(400, 2, [put, 'compact', missing]);
    await b(400, 1, ['compact', ['insert b {k: $1, v: $2}', '["m"]']]);
    await b(400, 0, [missing, 'get b']);
    await b(400, 1, ['get b', missing]);
    // Before what another line would be refused for, but one that is no line.
    await b(400, 1, ['get nope', missing]);
    await b(400, 1, ['insert _mine {a: 1}', missing]);
    await b(400, 0, [missing, 'insert _mine {a: 1}']);
    await b(400, 1, [put, missing, missing], { key: '' });
    assert.equal((await p.batch([missing, 'gett b'])).json().at, undefined);
    // A batch of reads is asked what every line compares, and the names it does,
    // before the first runs, one that writes each line's as it comes to it.
    const kinds = ['get b select k where v < $1', '["5"]'];
    await b(400, 1, ['get b', kinds]);
    await b(400, 0, [kinds, 'get b']);
    await b(400, 1, ['get nope', kinds]);
    await b(404, 0, ['get b where nope = 1', kinds]);
    await b(400, 1, ['get b', 'get b where nope(v)', kinds]);
    await b(400, 1, ['call nope', kinds]);
    await b(400, 1, [put, ['del b where v < $1', '["5"]'], 'get b']);
    await b(400, 1, [put, kinds], { key: 'missing' });
    await b(404, 1, [put, 'get nope', kinds]);
    await b(400, 1, ['create collection bk (a int)', 'get bk where a < "5"']);
    await b(400, 1, ['alter collection b add field w text', 'get b where w < 5']);
    await b(200, null, [['get b select k where v < $1', '[5]'], ['get b select k where v = $1 or k = $1', '["5"]']]);
    assert.equal((await p.q('get b select k order k')).text, '[{"k":"a"},{"k":"b"}]');
  });

  // A value a line's text does not name is one that another line handed an
  // equal list names, or an empty list (`fennec_ql::unnamed`): `put b $1`
  // handed two documents, the list one `[ ]` short, wrote the first of them and
  // said nothing of the second.
  test('a batch: a value that no line names', async () => {
    const rows = (await p.q('get b order id')).text;
    const docs = '[{"k": "m", "v": 1}, {"k": "n", "v": 2}]';
    const [set, del] = ['set b {v: $2} where k = $1', 'del b where k = $1 and v = 0'];
    const ones = (from, to) => `get b where v in [${Array.from({ length: to - from + 1 }, (_, i) => `$${from + i}`)}] count`;
    const forty = `[${Array.from({ length: 40 }, (_, i) => i)}]`;
    for (const [at, lines, words] of [
      [0, [['put b $1', docs]], /^query error: batch line 1: 2 parameters were given and the text does not name `\$2`, nor does another line handed an equal list: a list of documents is one parameter, `\[docs\]`$/],
      [0, [['put b $1', docs], ['put b $1', docs]], /batch line 1: /],
      [1, ['get b count', ['put b $1', docs], ['put b $1', docs]], /batch line 2: /],
      // By the body's line, blank ones counted; `at` counts the statements.
      [1, `\n${line(del, '["x"]')}\n \r\n${line('put b $1', docs)}\n`, /batch line 4: /],
      // Beside a line that names it, of another list.
      [1, [[set, '["zz", 1]'], [del, '["zz", 2]']], /batch line 2: .*`\$2`/],
      [0, [[del, '["zz", 2]'], [set, '["zz", 1]']], /batch line 1: .*`\$2`/],
      [0, [["del b where k != '$1'", '["a"]']], /1 parameter was given .*in quotes, `'\$1'` is a text/],
      [0, [["del b where k != '$1' and v > $2", '["a", 0]']], /`\$1`/],
      [0, [['get b where v > $1 limit 1', '[1, 2]']], /`\$2`/],
      [0, [['compact', '[1]']], /`\$1`/],
      // A definition's places are its calls', and none of the line's.
      [0, [['create statement s($a int) as get b select k where v = $a', '[1]']], /`\$1`/],
      [1, ['create statement s($a int) as get b select k where v = $a', ['drop statement s', '[1]']], /batch line 2: /],
      // Of a batch whose lines each land on their own.
      [2, [['put b {k: $1}', '["landed"]'], ['compact', '[]'], ['put b {k: $1, v: $3}', '["a", 1, 2]']], /batch line 3: .*`\$2`/],
      // Named by neither line of an equal list, and past the places kept.
      [0, [['get b where v = $1 count', '[1, 2, 3]'], ['get b where v = $3 count', '[1, 2, 3]']], /`\$2`/],
      [0, [[ones(1, 33), forty]], /`\$34`/],
      [0, [[ones(34, 40), forty]], /`\$1`/],
      // Told as what it is before another line is for what it runs.
      [1, ['insert _mine {a: 1}', ['get b', '[1]']], /batch line 2: /],
      [1, ['get nope', ['get b', '[1]']], /batch line 2: /],
      [1, [['get b where k < $1', '[1]'], ['get b', '[1, 2]']], /batch line 2: /],
      // One missing is told first, whatever another line has to spare.
      [1, [['put b $1', docs], [set, '["a"]']], /parameter \$2 is not bound/],
      // A list is another's by its numbers as they are written: 16777217 is the
      // `f32` 16777216 is.
      ...[['16777216', '16777217'], ['1234567890123', '1234567890124'], ['0.1', '0.10000000000000002'], ['1', '1.00000001'], ['9007199254740992', '9007199254740993']].map(
        ([x, y]) => [0, [['get b where v in $1 count', `[[${x}], 7]`], ['get b where v = $2 count', `[[${y}], 7]`]], /batch line 1: .*`\$2`/],
      ),
    ]) {
      // Again, as a server has their texts kept.
      for (const opts of [undefined, { key: 'spare' }]) assert.match((await b(400, at, lines, opts)).json().error, words);
    }
    assert.equal((await p.q('get b order id')).text, rows);
    for (const lines of [
      // What one line leaves out, another handed an equal list names.
      [[del, '["zz", 1]'], [set, '["zz", 1]']],
      [['get b where v = $1 count', '[1, 2, 3]'], ['get b where v = $3 count', '[1, 2, 3]'], ['get b where v = $2 count', '[1, 2, 3]']],
      [[ones(1, 20), forty], [ones(21, 40), forty]],
      ['get b count', ['get b count', '[1, "x"]'], ['get b where v = $1 and k = $2 count', '[1, "x"]']],
      [['get b where v in $1 count', '[[16777217], 7]'], ['get b where v = $2 count', '[[16777217], 7]']],
      // However the two write its numbers.
      [['get b where v in $1 count', '[[1, 2.5, 0], 7]'], ['get b where v = $2 count', '[[1.0, 2.50, -0.0], 7e0]']],
      [['get b where v = $1 count', '[1, {"a": [1, {"b": null}], "c": "d"}]'], ['get docs where meta = $2 count', '[1, {"c": "d", "a": [1, {"b": null}]}]']],
      // An empty list is no one's to name.
      [['set b {v: $3} where k = $2', '[[], "nobody", 1]']],
      [['get b count', '[[], []]']],
    ]) {
      for (const opts of [undefined, { key: `shared ${JSON.stringify(lines)}`.slice(0, 200) }]) await b(200, null, lines, opts);
    }
    assert.equal((await p.q('get b order id')).text, rows);
    // Lines and lists put together by a seed: lists that are equal, that are but
    // for one value, or as numbers and not as they are written.
    const draw = drawn(11);
    const one = (of) => of[Math.floor(draw() * of.length)];
    const texts = ['get b where v = $1 count', 'get b where v = $2 count', 'get b where v in [$2, $3] count', 'get b where v = $2 and v != $3 count', 'get b where v = $3 or v = $1 or v = $2 count', 'get b where v = $2 or v = $1 count', 'get b count', "get b where k != '$1' and v = $2 count", 'get b where v in $4 count'];
    const lists = ['[1, 2, 3]', '[1, 2.0, 3]', '[1, 2, 4]', '[1, 2]', '[1]', '[]', '[[], 2, 3]', '[[], 2, 3, []]', '[[1, 2], 2, 3]', '[[1.0, 2], 2, 3]', '[[16777217], 2, 3]', '[[16777216], 2, 3]', '[1, 2, 3, [0.1]]', '[1, 2, 3, [0.10000000000000002]]', '[{"a": 1}, 2, 3]', '[null, 2, 3]'];
    const met = {};
    for (let i = 0; i < 600; i++) {
      const shared = one(lists);
      const a = await p.batch(Array.from({ length: 1 + Math.floor(draw() * 4) }, () => [one(texts), draw() < 0.9 ? shared : one(lists)]));
      const kind = a.status === 200 ? 'made' : /does not name/.test(a.text) ? 'to spare' : 'missing';
      met[kind] = (met[kind] ?? 0) + 1;
    }
    assert.ok(met.made > 50 && met['to spare'] > 50 && met.missing > 50, JSON.stringify(met));
  });

  test('a compact is no block: the statements before one stay', async () => {
    // Its message says how many bytes a file gave back, which a database in
    // memory has none of: held by its form.
    const compacts = async (kind, body) => {
      const [want, got] = [await asked(p.server, kind, body), p.db.request(kind, body)];
      const said = (a) => text(a.body).replace(/\d+ bytes reclaimed/, 'N bytes reclaimed');
      assert.equal(said(got), said(want));
      assert.deepEqual([got.status, got.seq, got.wrote], [want.status, want.seq, true]);
      return got;
    };
    await compacts('query', line('compact'));
    await compacts('query', line('compact docs'));
    await compacts('batch', [line('insert b {k: "d"}'), line('compact'), line('get b count')].join('\n'));
    const stopped = await compacts('batch', [line('insert b {k: "e"}'), line('compact'), line('get nope'), line('get b')].join('\n'));
    assert.equal(JSON.parse(text(stopped.body)).completed, 2);
    await p.q('compact nope');
    await p.q('get b order id');
  });

  test('a definition, its call and what it lists', async () => {
    await p.q('create collection accounts (owner text @hash, balance int)');
    await p.q('insert accounts [{owner: "u1", balance: 100}, {owner: "u2", balance: 9007199254740993}]');
    for (const query of [
      'create statement rich($min int = 1) comment \'Owners with at least min\' as get accounts select owner, balance where owner = "u2" and balance >= $min',
      'create statement mine() claims (sub text) as get accounts select id, balance where owner = $jwt.sub',
      'create statement pay($n int) claims (sub text) check $n > 0 as set accounts {balance: balance + $n} where owner = $jwt.sub returning owner, balance',
      "create statement take($n int) claims (sub text) as begin get accounts select id where owner = $jwt.sub limit 1 require 1 else 'no account'; set accounts {balance: balance - $n} where owner = $jwt.sub and balance >= $n require 1 else 'insufficient funds' returning balance end",
      'create statement add($owner text) public as insert accounts {owner: $owner, balance: 0}',
      'create statement under($v json) as get accounts select owner where balance < $v',
      'create statement lower($v json) public scans as set accounts {balance: 0} where balance < $v returning owner',
      'create statement mine() claims (sub text) as get accounts',
      'create or replace statement rich($min int = 2) as get accounts select owner, balance where owner = "u2" and balance >= $min',
      'create statement unread($n int) as set accounts {balance: 0} where owner = "x"',
      'create statement bad() as get nope',
      'create statement scan() as get accounts where balance > 5',
      'statements',
      'describe statement rich',
      'describe statement nope',
      'call rich',
      'call rich $1',
      'call rich {min: 9007199254740994}',
      'call rich {min: "x"}',
      'call rich {nope: 1}',
      'call rich(min => 1)',
      'call mine',
      "call mine as {sub: 'u1'}",
      "call mine as {sub: 'nobody'}",
      'call mine as {sub: 5}',
      'call mine as {role: "x"}',
      "call pay {n: 5} as {sub: 'u1'}",
      "call pay {n: 0} as {sub: 'u1'}",
      "call take {n: 1000} as {sub: 'u1'}",
      "call take {n: 5} as {sub: 'u3'}",
      "call take {n: 5} as {sub: 'u1'}",
      "call add {owner: 'u9'}",
      'explain call rich',
      'drop statement scan',
      'drop statement if exists scan',
    ]) {
      await p.q(query);
    }
    for (const [query, params] of [
      ['call rich $1', '[{"min": 9007199254740993}]'],
      ['call rich $1', '[{}]'],
      ['call rich $1', '[5]'],
      ['call rich $1', '[]'],
      ['call pay $1 as $2', '[{"n": 9007199254740993}, {"sub": "u1", "org": 7}]'],
      // An order its body asks, of the kind it is handed.
      ['call under $1', '[{"v": 1000}]'],
      ['call under $1', '[{"v": "1000"}]'],
      ['call lower $1', '[{"v": "1000"}]'],
      ['call lower $1', '[{"v": -1}]'],
    ]) {
      await p.q(query, params);
    }
    assert.equal((await p.q('call lower $1', '[{"v": "1000"}]', { key: 'lower' })).status, 400);
    assert.equal((await p.batch(['get accounts', ['call under $1', '[{"v": "1000"}]']])).json().at, 1);
    assert.equal((await p.batch(['insert accounts {owner: "u8"}', ['call lower $1', '[{"v": "1000"}]']])).json().at, 1);
    // In a batch, beside other statements, read and written.
    await p.batch(['call rich', "call mine as {sub: 'u1'}"]);
    await p.batch(["call pay {n: 1} as {sub: 'u1'}", 'call rich', 'get accounts']);
    await p.batch(["call pay {n: 1} as {sub: 'u1'}", "call take {n: 100000000000000000} as {sub: 'u1'}"]);
  });

  test("an Idempotency-Key: a write once, its answer again, another's request refused", async () => {
    await p.q('create collection k (a int @unique)');
    const first = await p.q('insert k {a: 1} returning *', undefined, { key: 'one' });
    assert.deepEqual([first.replayed, first.wrote], [false, true]);
    const again = await p.q('insert k {a: 1} returning *', undefined, { key: 'one' });
    assert.deepEqual([again.replayed, again.wrote, again.text], [true, false, first.text]);
    // Of another request: other bytes, another place, a batch of the same.
    const other = await p.q('insert k {a: 2}', undefined, { key: 'one' });
    assert.equal(other.status, 422);
    assert.match(other.json().error, /^this Idempotency-Key came with another request: a key is for one method, path and body, to the byte, and a retry with a new time in its body is another request$/);
    assert.equal((await p.ask('query', `${line('insert k {a: 1} returning *')} `, { key: 'one' })).status, 422);
    assert.equal((await p.batch(['insert k {a: 1} returning *'], { key: 'one' })).status, 422);
    // A refused write keeps nothing: the key runs again.
    assert.equal((await p.q('insert k {a: 1}', undefined, { key: 'two' })).status, 409);
    assert.equal((await p.q('del k where a = 1', undefined, { key: 'undo' })).status, 200);
    assert.equal((await p.q('insert k {a: 1}', undefined, { key: 'two' })).status, 200);
    assert.equal((await p.q('insert k {a: 1}', undefined, { key: 'two' })).replayed, true);
    // A read keeps none, and asks for none.
    for (let i = 0; i < 2; i++) assert.equal((await p.q('get k count', undefined, { key: 'read' })).replayed, false);
    assert.equal((await p.q('insert k {a: 5}', undefined, { key: 'read' })).status, 200);
    // A batch under a key, whole; one refused, and one that reads.
    const lines = ['insert k {a: 10}', 'insert k {a: 11} returning a', 'get k count'];
    const made = await p.batch(lines, { key: 'batch' });
    assert.equal((await p.batch(lines, { key: 'batch' })).text, made.text);
    assert.equal((await p.batch([...lines, 'get k count'], { key: 'batch' })).status, 422);
    assert.equal((await p.batch(['insert k {a: 12}', 'insert k {a: 12}'], { key: 'stopped' })).status, 409);
    assert.equal((await p.batch(['insert k {a: 12}'], { key: 'stopped' })).status, 200);
    await p.batch(['get k count'], { key: 'batch of reads' });
    // One that cannot be kept, and what takes none.
    for (const key of ['', 'x'.repeat(255), 'x'.repeat(256), 'a\tb', 'with space', '"quoted"']) {
      await p.q(`insert k {a: ${100 + key.length}}`, undefined, { key });
      await p.batch([`insert k {a: ${1000 + key.length}}`], { key });
    }
    await p.q('compact', undefined, { key: 'compact' });
    await p.batch(['insert k {a: 13}', 'compact'], { key: 'compact' });
    await p.q('insert _mine {a: 1}', undefined, { key: 'own' });
    await p.q('gett', undefined, { key: 'unread' });
    // A schema's change, a definition and a call under one.
    for (const query of ['create collection kk (a int)', 'create index on kk (a) @hash', "call pay {n: 1} as {sub: 'u1'}", 'call rich', 'drop collection kk']) {
      await p.q(query, undefined, { key: query });
      await p.q(query, undefined, { key: query });
    }
    // An answer past what is kept: a note in its place.
    const long = 'x'.repeat(70_000);
    assert.equal((await p.q('insert docs $1 returning title', `[{"title": "${long}"}]`, { key: 'long' })).text.length > 70_000, true);
    assert.match((await p.q('insert docs $1 returning title', `[{"title": "${long}"}]`, { key: 'long' })).text, /^{"idempotent":"the first answer was \d+ bytes, more than is kept"}$/);
    await p.q('get _idempotency select key, request, status, body order id');
    await p.q('describe _idempotency');
    await p.q('collections');
  });
});

// The statements a caller's claims are read by, and the server's policy that
// lets every token of its issuer call them.
const STATEMENTS = [
  'create collection accounts (owner text @hash, balance int, org int)',
  'create collection profiles (email text @unique, owner text)',
  'insert accounts [{owner: "u1", balance: 100, org: 7}, {owner: "u2", balance: 9007199254740993, org: 8}]',
  'create statement mine() claims (sub text) as get accounts select id, owner, balance where owner = $jwt.sub',
  'create statement ours($n int = 5) claims (org int) as get accounts select id, owner where org = $jwt.org limit $n',
  "create statement take($n int) claims (sub text) check $n > 0 as begin get accounts select id where owner = $jwt.sub limit 1 require 1 else 'no account'; set accounts {balance: balance - $n} where owner = $jwt.sub and balance >= $n require 1 else 'insufficient funds' returning balance end",
  'create statement give() claims (sub text, org int) as set accounts {balance: balance + 1} where owner = $jwt.sub and org = $jwt.org returning balance',
  'create statement guarded() claims (sub text) as set accounts {balance: 0} where owner = $jwt.sub require 2',
  'create statement signup($email text) claims (sub text) as insert profiles {email: $email, owner: $jwt.sub} returning id',
  'create statement wrong($n int) claims (sub text) as get accounts select id, 1 / ($n + 1) as o where owner = $jwt.sub',
  'create statement rich($min int) as get accounts select owner where owner = "u2" and balance >= $min',
  'create statement under($v json) claims (sub text) as get accounts select id where owner = $jwt.sub and balance < $v',
];
const POLICY = `accounts  read
mine, ours, take, give, guarded, signup, wrong, rich, under, nothing  call
`;

describe('a caller with claims', { skip }, () => {
  let p;
  /** `body` sent by the holder of `claims`: a token's to the server, the claims it holds to the module. */
  const as = (claims, body, opts) => p.ask('query', body, { ...opts, claims, token: minted(claims) });
  before(async () => {
    p = await pair({ policy: POLICY, extra: ['--call-rate', '0', '--jwt-require-exp', 'off'] });
    for (const s of STATEMENTS) assert.equal((await p.q(s)).status, 200, s);
  });
  after(() => p?.stop());

  test('calls as itself, answered and refused as a scoped token is', async () => {
    const u1 = { sub: 'u1', iss: 'https://id.example', org: 7, roles: ['a', { b: null }], exp: 4102444800 };
    const said = [];
    for (const [claims, query, params] of [
      [u1, 'call mine'],
      [u1, 'call mine $1', '[{}]'],
      [u1, 'call mine $1', '[null]'],
      [u1, 'call mine -- as {sub: "u2"}'],
      [u1, 'call mine;'],
      [u1, '  CALL mine  '],
      [u1, 'call ours'],
      [u1, 'call ours $1', '[{"n": 1}]'],
      [u1, 'call ours $1', '[{"n": null}]'],
      [u1, 'call take $1', '[{"n": 5}]'],
      [u1, 'call take $1', '[{"n": 0}]'],
      [u1, 'call take $1', '[{"n": 1000}]'],
      [u1, 'call take $1', '[{"n": 9007199254740993}]'],
      [u1, 'call take $1', '[{"n": "5"}]'],
      [u1, 'call take $1', '[{"n": 5, "sub": "u2"}]'],
      [u1, 'call take $1', '[{}]'],
      [u1, 'call take $1', '[5]'],
      [u1, 'call take $1', '[]'],
      [u1, 'call take $1'],
      [u1, 'call take'],
      // A list that is not one value for each place, and an order of another
      // kind within the body, which is the owner's to hear of.
      [u1, 'call mine', '[{}]'],
      [u1, 'call mine $1', '[{}, {}]'],
      [u1, 'call take $2', '[{"n": 1}, {"n": 5}]'],
      [u1, "call take '$1'", '[{"n": 5}]'],
      [u1, 'get accounts', '[1]'],
      [u1, 'del accounts where owner = $1', '["u1", "u2"]'],
      [u1, 'call under $1', '[{"v": 1000}]'],
      [u1, 'call under $1', '[{"v": "1000"}]'],
      [u1, 'call guarded'],
      [u1, 'call signup $1', '[{"email": "a@x.io"}]'],
      [u1, 'call signup $1', '[{"email": "a@x.io"}]'],
      [u1, 'call wrong $1', '[{"n": -1}]'],
      [u1, 'call rich $1', '[{"min": 9007199254740993}]'],
      [u1, 'call nothing'],
      [{ sub: 'u2', org: 8 }, 'call mine'],
      [{ sub: 'nobody' }, 'call mine'],
      [{ sub: 'nobody' }, 'call take $1', '[{"n": 1}]'],
      [{ org: 7 }, 'call mine'],
      [{ sub: 5 }, 'call mine'],
      [{ sub: null }, 'call mine'],
      [{ sub: 'u1', org: '7' }, 'call ours'],
      [{ sub: 'u1', org: 7.5 }, 'call ours'],
      [{ 'a "quoted" name é': 1, __proto__: { sub: 'u2' } }, 'call mine'],
      [{}, 'call mine'],
      [{}, 'call rich $1', '[{"min": 1}]'],
    ]) {
      said.push((await as(claims, line(query, params))).status);
    }
    assert.deepEqual([...new Set(said)].sort(), [200, 400, 403, 404, 409, 412], 'the statuses this list is for');
    // `query` and `sql` in one body, read as the server reads them.
    for (const body of [
      '{"sql":"call mine"}',
      '{"query":"call mine","sql":"del accounts"}',
      '{"sql":"del accounts","query":"call mine"}',
      '{"query":"call mine","query":"del accounts"}',
      '{"query":"del accounts","query":"call mine"}',
      '{"qu\\u0065ry":"call mine","params":[]}',
      'nope',
      '{"query":"gett accounts"}',
      '{"query":"call mine; call mine"}',
      '{"query":"call mine; del accounts"}',
      '{"query":""}',
    ]) {
      await as(u1, body);
    }
  });

  test('anything but one call of its own is refused, 403, whatever its text looks like', async () => {
    const held = p.db.changeSeq;
    const claims = { sub: 'u1', org: 7 };
    const refused = (kind, body) => {
      const a = p.db.request(kind, body, { claims });
      assert.equal(a.status, 403, `${kind} ${body}: ${text(a.body)}`);
      assert.deepEqual([a.seq, a.wrote, a.replayed], [null, false, false]);
    };
    for (const [query, params] of [
      ["call mine as {sub: 'u2'}"],
      ["call mine as {sub: 'u1'}"],
      ['call mine as {}'],
      ['call mine as $1', '[{"sub": "u2"}]'],
      ['call mine $1 as $2', '[{}, {"sub": "u2"}]'],
      ["call mine -- mine\nas {sub: 'u2'}"],
      ['call take {n: 5}'],
      ['CALL take(5)'],
      ['CALL take($1)', '[5]'],
      ['CALL take(n => 5)'],
      ['get accounts'],
      ['get accounts where owner = "u1"'],
      ['-- call mine\nget accounts'],
      ['set accounts {balance: 0} where owner = "u1"'],
      ['insert accounts {owner: "call mine"}'],
      ['del accounts'],
      ['statements'],
      ['collections'],
      ['describe accounts'],
      ['describe statement mine'],
      ['drop statement mine'],
      ['create statement mine2() as get accounts select owner where owner = "u2"'],
      ['create collection x (a int)'],
      ['get _idempotency'],
      ['get _idempotency_x'],
      ['compact'],
      ['explain get accounts'],
    ]) {
      refused('query', line(query, params));
    }
    // A batch, a call alone in it too.
    for (const body of [line('call mine'), `${line('call mine')}\n${line('call mine')}`, '', 'nope']) refused('batch', body);
    assert.equal(p.db.changeSeq, held);
    // What is no claims stops here, before anything runs as the server's own.
    for (const opts of [{ claims: undefined }, { claims: { toJSON() {} } }, { claims: { toJSON: () => ['u1'] } }, { claims: null }, { claims: 'u1' }, { claims: [] }, { claim: { sub: 'u1' } }, { Claims: { sub: 'u1' } }, { key: 5 }]) {
      assert.throws(() => p.db.request('query', line('get accounts'), opts), /request.*(claims|takes|text)/, JSON.stringify(opts));
    }
  });

  test('a key is its caller\'s: sent again it replays, and no one else\'s meets it', async () => {
    const u1 = { sub: 'u1', iss: 'a', org: 7 };
    const u2 = { sub: 'u2', iss: 'a', org: 7 };
    const take = line('call take $1', '[{"n": 1}]');
    const first = await as(u1, take, { key: 'k' });
    assert.deepEqual([first.status, first.replayed, first.wrote], [200, false, true]);
    const again = await as({ ...u1, exp: 4102444800, iat: 1 }, take, { key: 'k' });
    assert.deepEqual([again.text, again.replayed, again.wrote], [first.text, true, false]);
    assert.equal((await as(u1, line('call take $1', '[{"n": 2}]'), { key: 'k' })).status, 422);
    // Another statement under it, one that reads other claims too.
    assert.equal((await as(u1, line('call give'), { key: 'k' })).status, 422);
    // Another's of the same key, and one of another issuer: their own.
    assert.equal((await as(u2, take, { key: 'k' })).replayed, false);
    assert.equal((await as({ ...u1, iss: 'b' }, take, { key: 'k' })).replayed, false);
    assert.equal((await p.q('get accounts count', undefined, { key: 'k' })).status, 200);
    assert.equal((await p.q('insert accounts {owner: "u3"}', undefined, { key: 'k' })).replayed, false);
    // Of no subject, or one that is no text.
    for (const claims of [{ iss: 'a' }, { sub: 5 }, { sub: null }]) await as(claims, take, { key: 'k' });
    // Refused, it keeps none.
    assert.equal((await as(u1, line('call take $1', '[{"n": 100000}]'), { key: 'r' })).status, 412);
    assert.equal((await as(u1, take, { key: 'r' })).replayed, false);
    // Nor does one whose list is miscounted, whose key runs what is sent next.
    assert.equal((await as(u1, line('call take $1', '[{"n": 1}, 2]'), { key: 'm' })).status, 400);
    assert.equal((await as(u1, take, { key: 'm' })).replayed, false);
    // A call that reads keeps none.
    for (let i = 0; i < 2; i++) assert.equal((await as(u1, line('call mine'), { key: 'read' })).replayed, false);
    // Kept apart whatever their claims hold: no two callers' names run together.
    const twins = [{ sub: 'a', iss: 'b"c' }, { sub: 'a"', iss: 'bc' }, { sub: 'ab', iss: 'c' }, { sub: 'a', iss: 'bc' }];
    for (const c of twins) assert.equal(p.db.request('query', line('call signup $1', `[{"email": "${JSON.stringify(c).replace(/["\\\\]/g, '')}"}]`), { key: 'twin', claims: c }).replayed, false, JSON.stringify(c));
  });
});

// Any caller whose token is good sends a body, and it is read before anything
// is asked of it: names in the worst order, or that no request has, are read
// in the time those in order are. Put where a search finds its place, or
// looked for among those before it, 82 500 of them took a module 2.2 s and 4.9,
// and 50 000 words of a search read by `prefix` 2.5.
test('a body of many names or words is read in the time its length says', { skip }, async () => {
  const p = await pair({ policy: 'keep  call\n', extra: ['--jwt-require-exp', 'off'] });
  const claims = { sub: 'ann' };
  const asAnn = { claims, token: minted(claims) };
  const names = Array.from({ length: 108_000 }, (_, i) => `"${i.toString(36).padStart(4, '0')}":1`);
  const other = [...names].reverse().join(',');
  const body = (params, more = '') => `{"query":"call keep $1","params":[${params}]${more}}`;
  const schema = [
    'create collection t (owner text @hash, j json)',
    'create statement keep($j json) claims (sub text) as insert t {owner: $jwt.sub, j: $j} returning id',
    'create collection s (w text @text)',
    'insert s [{w: "some words"}, {w: "words of 0001"}]',
  ];
  // Timed in a module of its own, which writes what it is sent: the least of
  // three, so that what the machine does beside is in neither.
  const timed = await Fennec.open(wasm, { memory: 64 << 20 });
  for (const s of schema) timed.run(s);
  const took = (sent, opts = { claims }) => Math.min(...Array.from({ length: 3 }, () => {
    const from = performance.now();
    timed.request('query', sent, opts);
    return performance.now() - from;
  }));
  try {
    for (const s of schema) await p.q(s);
    const inOrder = body(`{"j":{${names.join(',')}}}`);
    assert.equal((await p.ask('query', inOrder, asAnn)).status, 200);
    const long = 10 * took(inOrder) + 2_000;
    for (const [sent, status] of [
      [body(`{"j":{${other}}}`), 200],
      [body(`{${other}}`), 400],
      [body('{"j":1}', `,${names.join(',')}`), 400],
      [body('{"j":1}', `,${other}`), 400],
      // One given twice is refused by its name, the first met again.
      [body(`{"j":{${other},"0007":2,"0003":2}}`), 400],
      [body('{"j":1}', `,${names.join(',')},"0007":2,"0003":2`), 400],
    ]) {
      const a = await p.ask('query', sent, asAnn);
      assert.equal(a.status, status, a.text);
      const ms = took(sent);
      assert.ok(ms < long, `${sent.slice(0, 60)}..${sent.slice(-20)}: ${Math.round(ms)} ms, where ten times those in order and two seconds are ${Math.round(long)}`);
    }
    for (const params of ['{"j":{"b":1,"b":2,"a":1,"a":2}}', '{"j":1,"j":2}', '{"j":{"é":1,"e":1,"é":2}}']) {
      assert.equal((await p.ask('query', body(params), asAnn)).status, 400, params);
    }
    assert.equal((await p.q('get t where owner = "ann" count')).text, '[{"count":2}]');
    // By the database's own token, whose text no budget cuts short.
    const words = Array.from({ length: 80_000 }, (_, i) => i.toString(36).padStart(4, '0')).join(' ');
    const search = (how) => JSON.stringify({ query: `get s select id match w $1 ${how} order id limit 5`, params: [words] });
    const most = 10 * took(search(''), {}) + 2_000;
    for (const how of ['', 'prefix', 'fuzzy', 'fuzzy prefix']) {
      assert.equal((await p.ask('query', search(how))).text, '[{"id":2}]', how);
      const ms = took(search(how), {});
      assert.ok(ms < most, `match ... ${how}: ${Math.round(ms)} ms, where ten times a plain one and two seconds are ${Math.round(most)}`);
    }
  } finally {
    p.stop();
  }
});

// A statement's own names too, its text any caller's and read before it is
// judged. Each looked for among those before it, 130 992 fields of a document
// held a module 41 s, a list of 95 259 names 91, and a call of 130 982 arguments
// 61, a server too; and past 16 fields a path of 50 000 keys 5. Of two alike the
// one refused is the one a server names, wherever they stand.
test('a text of many names is read in the time its length says', { skip }, async () => {
  const p = await pair();
  const forms = [
    (names) => `insert t {${names.map((n) => `${n}: 1`)}}`,
    (names) => `set t {${names.map((n) => `${n}: 1`)}} where id = 1`,
    (names) => `update t set ${names.map((n) => `${n} = 1`)} where id = 1`,
    (names) => `insert into t (${names}) values (${names.map(() => 1)})`,
    (names) => `insert into t (a) values (1) on conflict (id) do update set ${names.map((n) => `${n} = 1`)}`,
    (names) => `get t select ${names.map((n) => `a as ${n}`)}`,
    (names) => `get t select ${names.map((n) => `highlight(${n})`)} match s "x"`,
    (names) => `get t select ${names}, count(*) group ${names}`,
    (names) => `call many {${names.map((n) => `${n}: 1`)}}`,
    (names) => `CALL many(${names.map((n) => `${n} => 1`)})`,
  ];
  const named = (n) => Array.from({ length: n }, (_, i) => `f${i.toString(36)}`);
  const schema = ['create collection t (a int, s text @text)', 'create statement many($a int) public as get t select id where a = $a'];
  const timed = await Fennec.open(wasm, { memory: 128 << 20 });
  for (const s of schema) timed.run(s);
  // A caller's, which no statement written out runs for: the reading alone.
  const took = (query) => Math.min(...Array.from({ length: 2 }, () => {
    const from = performance.now();
    assert.equal(timed.request('query', line(query), { claims: { sub: 'ann' } }).status, 403);
    return performance.now() - from;
  }));
  const names = named(60_000);
  const long = 10 * took(`insert t {j: [${names.map(() => 1)}]}`) + 2_000;
  const within = (query) => {
    const ms = took(query);
    assert.ok(ms < long, `${query.slice(0, 40)}..: ${Math.round(ms)} ms, where ten times a list's and two seconds are ${Math.round(long)}`);
  };
  try {
    for (const s of schema) await p.q(s);
    for (const of of forms) {
      // Each name once, then two alike: among those looked through, past them.
      for (const twice of [[], [[3, 9]], [[3, 60]], [[70, 71]], [[20, 90], [5, 80]]]) {
        const few = named(100);
        for (const [n, m] of twice) few[m] = few[n];
        const a = await p.q(of(few));
        if (twice.length) assert.ok(a.status === 400 && a.text.includes(few[twice.at(-1)[1]]), a.text);
      }
      within(of(names));
    }
    // A path is asked once more for each field it leads into, the first 64: no
    // field has a longer one.
    const deep = (n) => forms[0]([...named(20), Array(n).fill('a').join('.')]);
    for (const n of [64, 65, 1000]) assert.equal((await p.q(deep(n))).status, 404);
    within(deep(50_000));
    // Past them too, a name given again is refused, and one that begins it.
    for (const over of ['a.a', Array(64).fill('a').join('.')]) {
      assert.equal((await p.q(forms[0]([...named(20), Array(70).fill('a').join('.'), over]))).status, 400);
    }
  } finally {
    p.stop();
  }
});

// A user who may write rows writes their keys. Under a hash everybody knows
// (`Fx`, maps.rs) these are one, and each is told from every other in turn:
// 50 000 took the first read after an opening 14 s, where others take 24 ms.
// A module hashes by a number its host draws, another each time.
test('rows whose keys were written to fall together cost what any others do', { skip }, async (t) => {
  const drawn = t.mock.method(crypto, 'getRandomValues').mock;
  const M = 2n ** 64n - 1n;
  const turned = (h) => ((h << 5n) | (h >> 59n)) & M;
  const mixed = (h, word) => ((turned(h) ^ word) * 0x517cc1b727220a95n) & M;
  // A key of 24 bytes: the tag of bytes, their length, six of `i`'s, eight of
  // none, and the eight that bring every key's hash to one.
  const written = (i) => {
    const words = [5n | 22n << 8n | BigInt(i) << 16n, 0n];
    words.push(turned(words.reduce(mixed, mixed(0n, 24n))) ^ 1n);
    return words.flatMap((w) => Array.from({ length: 8 }, (_, at) => Number(w >> BigInt(8 * at) & 255n))).slice(2);
  };
  const others = (i) => written(i).map((b, at) => (at < 14 ? b : (b * 31 + i * 7 + at) % 256));
  const took = async (key) => {
    const db = await Fennec.open(wasm, { memory: 64 << 20 });
    db.run('create collection t (k bytes @hash)');
    const rows = Array.from({ length: 40_000 }, (_, i) => ({ k: key(i) }));
    for (let at = 0; at < rows.length; at += 1000) db.run('insert t $1', [rows.slice(at, at + 1000)]);
    const again = await Fennec.open(wasm, { memory: 64 << 20 });
    again.load(db.snapshot());
    const from = performance.now();
    assert.equal(text(again.request('query', line('get t where k = $1 count', JSON.stringify([key(39_999)]))).body), '[{"count":1}]');
    return performance.now() - from;
  };
  const long = 10 * (await took(others)) + 2_000;
  const ms = await took(written);
  assert.ok(ms < long, `${Math.round(ms)} ms, where ten times any others' and two seconds are ${Math.round(long)}`);
  assert.deepEqual(drawn.calls.map((c) => c.result.byteLength), [16, 16, 16, 16]);
  assert.equal(new Set(drawn.calls.map((c) => c.result.join())).size, 4);
});

// 16 bytes a value, eight times a body of `1,1,1`: a list of them doubled past
// what a full module had, and a key's ids laid down for an `in`, and stopped it,
// as an argument's copies did once the list was read.
test('a full module refuses a body its memory has no room for the values of', { skip }, async () => {
  const items = ['1', '""', 'true', '[]', '{}', '{"a":1}', '["a"]'];
  const said = {};
  for (const memory of [24 << 20, 48 << 20]) for (const long of [20, 1000]) {
    const db = await Fennec.open(wasm, { memory });
    db.run('create collection notes (owner text @hash, j json, w text)');
    db.run('create statement keep($j json) claims (sub text) as insert notes {owner: $jwt.sub, j: $j} returning id');
    const rows = Array.from({ length: long > 500 ? 100 : 1000 }, (_, i) => ({ owner: `u${i % 2}`, w: 'x'.repeat(long) }));
    while (db.request('query', line('insert notes $1', rows)).status === 200);
    const asked = items.flatMap((item) => {
      const list = Array(Math.floor(985_000 / (item.length + 1))).fill(item).join();
      return [
        [`{"query":"call keep $1","params":[{"j":[${list}]}]}`, { claims: { sub: 'u1' } }],
        [`{"query":"get notes where id = $1","params":[${list}]}`],
      ];
    });
    asked.push([line("get notes where owner in (get notes where owner = 'u1' select owner limit 1000) count")]);
    for (const [body, caller] of asked) {
      let status = 507;
      try {
        status = db.request('query', body, caller).status;
      } catch (e) {
        // One it had no room to take in is refused before the module reads it.
        assert.match(e.message, /has no room/);
      }
      said[status] = (said[status] ?? 0) + 1;
    }
    assert.equal(text(db.request('query', line('get notes where id = 1 count')).body), '[{"count":1}]');
  }
  assert.deepEqual(Object.keys(said), ['200', '400', '507'], JSON.stringify(said));
});

/** A module filled a thousand rows at a time, then fewer, until it takes not one more; `rows` it holds. */
async function full(memory, doc, ...schema) {
  const db = await Fennec.open(wasm, { memory });
  db.hold({ data: 40_000_000, rows: 1_000_000, answer: 1_000_000 });
  for (const s of schema) db.run(s);
  let rows = 0;
  for (const step of [1000, 100, 1]) {
    for (;; rows += step) {
      const a = db.request('query', line('insert t $1', JSON.stringify([Array.from({ length: step }, (_, i) => doc(rows + i))])));
      if (a.status === 200) continue;
      assert.equal(a.status, 507, text(a.body));
      break;
    }
  }
  return { db, rows };
}

const WORDED = 'create collection t (n int @sorted, k text @hash, j json, w text @text)';
const worded = (i) => ({ n: i, k: `k${i}`, w: `f${(i % 5000).toString(36)} common` });

// What the parser finds no room for is the memory's refusal, not the text's: a
// 400 of a statement that was read nowhere wrong.
test('a text the memory has no room to read is a 507', { skip }, async () => {
  const { db, rows } = await full(24 << 20, worded, WORDED);
  const names = Array.from({ length: 130_000 }, (_, i) => `f${i.toString(36)}: 1`);
  const a = db.request('query', line(`insert t {${names}}`));
  assert.equal(a.status, 507, text(a.body));
  assert.match(text(a.body), /the module's memory, \d+ MiB, has no room/);
  assert.equal(text(db.request('query', line('get t count')).body), `[{"count":${rows}}]`);
});

// The table such a search's words are looked up in held a copy of each and
// doubled unasked: 60 000 of any caller's stopped a full module, where one that
// keeps them in a list refused them. Asked for now, and a small write goes on.
test('a full module answers a search of many words, or refuses it', { skip }, async () => {
  const { db, rows } = await full(32 << 20, worded, WORDED,
    'create statement loose($q text) claims (sub text) as get t select id match w $q fuzzy limit 5',
    'create statement begun($q text) claims (sub text) as get t select id match w $q prefix limit 5');
  for (const name of ['loose', 'begun']) {
    for (const n of [20_000, 45_000, 60_000, 70_000]) {
      const q = Array.from({ length: n }, (_, i) => `f${i.toString(36)}`).join(' ');
      const a = db.request('query', line(`call ${name} $1`, JSON.stringify([{ q }])), { claims: { sub: 'ann' } });
      // Past the rows a call may examine, or past the memory.
      assert.ok(a.status === 400 || a.status === 507, `${name}, ${n}: ${text(a.body).slice(0, 200)}`);
      assert.equal(text(db.request('query', line('get t count')).body), `[{"count":${rows}}]`);
    }
  }
});

// The lists of a batch are told apart in a table as long as it has lines, where
// one of them holds a value to spare: 39 000 lines that a module of 32 MiB had
// read, 29 000 that one of 64 nearly full had, stopped it there.
test('a batch of a list a line is looked at whole, or refused for its memory', { skip }, async () => {
  const met = {};
  for (let n = 30_000; n <= 44_000; n += 500) {
    const db = await Fennec.open(wasm, { memory: 32 << 20 });
    db.run('create collection t (a int)');
    const a = db.request('batch', Array.from({ length: n }, (_, i) => line('get t', `[${i}]`)).join('\n'));
    assert.match(text(a.body), a.status === 400 ? /batch line 1: 1 parameter was given and the text does not name `\$1`/ : /the module's memory, \d+ MiB, has no room/, `${n} lines`);
    met[a.status] = (met[a.status] ?? 0) + 1;
    assert.equal(text(db.request('query', line('get t count')).body), '[{"count":0}]', `after ${n} lines`);
  }
  assert.deepEqual(Object.keys(met), ['400', '507'], JSON.stringify(met));
});

// A key's answer comes before what the module's memory refuses too, which no
// server does: a write made while there was room, sent again once there is none to
// read it in or to copy its values, was told that it was put back.
test('a write its key kept is answered as it was by a module with no room to make it again', { skip }, async () => {
  const rows = JSON.stringify([Array.from({ length: 500 }, (_, n) => ({ n, j: { n } }))]);
  const met = new Set();
  for (const long of [100_000, 140_000, 180_000, 220_000, 260_000]) for (const kind of ['query', 'batch']) {
    const db = await Fennec.open(wasm, { memory: 24 << 20 });
    db.run('create collection t (n int, j json)');
    const body = line('insert t {n: -1, j: $1} returning id', `[[${Array(long).fill('1').join()}]]`);
    const first = db.request(kind, body, { key: 'k' });
    assert.deepEqual([first.status, first.wrote, first.replayed], [200, true, false], text(first.body));
    while (db.request('query', line('insert t $1', rows)).status === 200);
    for (const key of [undefined, 'another', 'k']) {
      const a = db.request(kind, body, { key });
      const said = `${kind} of ${long} under ${key}: ${text(a.body)}`;
      if (key === 'k') assert.deepEqual([a.status, a.replayed, a.wrote, text(a.body)], [200, true, false, text(first.body)], said);
      else assert.deepEqual([a.status, a.replayed, a.wrote], [507, false, false], said);
      if (key !== 'k') met.add(/no room for (the write|what the statement reads)/.exec(text(a.body))?.[1]);
    }
    assert.equal(text(db.request('query', line('get t where n = -1 count')).body), '[{"count":1}]');
  }
  // As it is read, and as its values' copies are asked for.
  assert.deepEqual([...met].sort(), ['the write', 'what the statement reads']);
});

// The 4 MiB a module holds aside were cut out of a longer piece, being aligned
// past what its allocator is, and once let go never fitted again where they had
// lain between two others: one long list of a caller's, refused, had each small
// write after it refused too, until 30 000 rows more were deleted.
test('a body refused leaves the small writes after it their room', { skip }, async () => {
  const { db, rows } = await full(32 << 20, worded, WORDED, 'create statement keep($j json) claims (sub text) as insert t {k: $jwt.sub, j: $j} returning id');
  const small = () => db.request('query', line('insert t {n: 1, k: "a", w: "b"}'));
  assert.equal(db.request('query', line(`del t where id <= ${Math.floor(rows / 10)}`)).status, 200);
  assert.equal(small().status, 200);
  for (const long of [200_000, 300_000, 985_000]) {
    const a = db.request('query', `{"query":"call keep $1","params":[{"j":[${Array(long / 2).fill('1').join()}]}]}`, { claims: { sub: 'ann' } });
    assert.equal(a.status, 507, text(a.body));
    const after = small();
    assert.equal(after.status, 200, `after a list of ${long} bytes: ${text(after.body)}`);
  }
});

// What a statement copies of its values is asked for before it runs, and no
// more: asked for three copies of a list it looks up where it is, a delete by
// 70 000 keys was refused in a full module, whose way back it is.
test('a full module deletes by a list of keys', { skip }, async () => {
  const { db, rows } = await full(32 << 20, (i) => ({ k: `key-${i}`, w: 'y'.repeat(1000) }), 'create collection t (k text @hash, w text)');
  const keys = JSON.stringify([Array.from({ length: 70_000 }, (_, i) => `key-${i}`)]);
  const ask = (query) => {
    const a = db.request('query', line(query, keys));
    return [a.status, text(a.body)];
  };
  assert.deepEqual(ask('get t where k in $1 count'), [200, `[{"count":${rows}}]`]);
  assert.deepEqual(ask('del t where k in $1'), [200, `{"affected":${rows}}`]);
});

// And no less: a value a statement writes is copied each time it names it, and
// once more as its field's kind reads it, an argument of a call three times. In a
// memory that holds some of the copies and not all, each is answered or refused:
// asked for one, a list of 985 KB written stopped modules of 42 to 49 MiB, and
// asked for three whatever the statement, one written three times those of 57 up.
test('a list of a megabyte is written, compared or refused, whatever the memory has left', { skip }, async () => {
  const made = await Fennec.open(wasm, { memory: 128 << 20 });
  made.run('create collection t (a int, n int @sorted, k text @hash, j json, w text)');
  made.run('create statement keep($j json) claims (sub text) as insert t {k: $jwt.sub, j: $j}');
  for (let i = 0; i < 60_000; i += 1000) made.run('insert t $1', [Array.from({ length: 1000 }, (_, k) => ({ n: i + k, k: `k${i + k}`, w: 'x'.repeat(60) }))]);
  const image = made.snapshot();
  const list = `[${Array(492_500).fill(1)}]`;
  const met = {};
  for (const memory of [28, 34, 38, 42, 45, 48, 52, 57, 60, 64]) for (const query of [
    'insert t {j: $1}',
    'insert t [{j: $1}, {j: $1}, {j: $1}]',
    'put t {id: 5, j: $1} returning id',
    'insert t {id: 5, j: $1} if absent else set {j: $1}',
    'set t {j: $1} where id = 5',
    'del t where j = $1',
    'get t where j = $1 count',
    'call keep $1',
  ]) {
    const db = await Fennec.open(wasm, { memory: memory << 20 });
    db.load(image);
    // Its index of keys built, as by any request before.
    db.request('query', line('get t where k = "k5" limit 1'));
    const call = query.startsWith('call');
    let a;
    assert.doesNotThrow(() => (a = db.request('query', `{"query":"${query}","params":[${call ? `{"j":${list}}` : list}]}`, call ? { claims: { sub: 'k7' } } : {})), `${query}, ${memory} MiB`);
    assert.ok(a.status === 200 || a.status === 507, `${query}, ${memory} MiB: ${text(a.body).slice(0, 200)}`);
    met[a.status] = (met[a.status] ?? 0) + 1;
  }
  assert.ok(met[200] > 20 && met[507] > 20, JSON.stringify(met));
});

// One user's rows are one key's. In one list, each deleted moved all after it:
// 250 000 took a module 6 s, and 50 ms without the index.
test('the rows of one key are deleted in the time their number says', { skip }, async () => {
  const took = async (index) => {
    const db = await Fennec.open(wasm, { memory: 64 << 20 });
    db.run(`create collection t (owner text${index})`);
    const rows = Array.from({ length: 10_000 }, () => ({ owner: 'ann' }));
    for (let i = 0; i < 25; i++) db.run('insert t $1', [rows]);
    assert.equal(text(db.request('query', line('get t where owner = "ann" count')).body), '[{"count":250000}]');
    const from = performance.now();
    assert.equal(text(db.request('query', line('del t where owner = "ann"')).body), '{"affected":250000}');
    return performance.now() - from;
  };
  const long = 10 * (await took('')) + 2_000;
  const ms = await took(' @hash');
  assert.ok(ms < long, `${Math.round(ms)} ms, where ten times those under no index and two seconds are ${Math.round(long)}`);
});

describe('what a database is held to', { skip }, () => {
  test('the bytes of a read\'s answer: as --http-max-answer-bytes, each side of it', async () => {
    const most = 2000;
    const p = await pair({ extra: ['--http-max-answer-bytes', String(most)] });
    p.db.hold({ answer: most });
    try {
      await p.q('create collection t (g int @hash, s text)');
      // Rows whose answer is what is left of the ceiling and `more`, the
      // last row the one that passes it.
      const rows = (g, n, more, frame) => {
        const row = (s) => `{"s":"${s}"}`;
        const each = 'x'.repeat(100);
        const left = most + more - frame - 2 - (n - 1) * (row(each).length + 1) - row('').length;
        return JSON.stringify([Array.from({ length: n }, (_, i) => ({ g, s: i < n - 1 ? each : 'y'.repeat(left) }))]);
      };
      let g = 0;
      for (const more of [-1, 0, 1]) {
        const over = more > 0 ? 413 : 200;
        for (const n of [1, 5]) {
          await p.q('insert t $1', rows(++g, n, more, 0));
          const a = await p.q(`get t select s where g = ${g} order id`);
          assert.equal(a.status, over, `${n} rows, ${more}`);
          if (!over) assert.equal(a.text.length, most + more);
          // A plain get's rows are written from the stored documents, an
          // ordered one's from its values.
          assert.equal((await p.q(`get t select s where g = ${g}`)).status, over);
          assert.equal((await p.q(`get t select upper(s) as s where g = ${g}`)).status, over);
        }
        // Facets beside the rows, and a batch's frame, are of the answer.
        const beside = `{"rows":,"facets":{"g":[{"value":${g + 1},"count":3}]}}`.length;
        await p.q('insert t $1', rows(++g, 3, more, beside));
        const f = await p.q(`get t select s where g = ${g} facet g`);
        assert.equal(f.status, over, `facets, ${more}: ${f.text.slice(-120)}`);
        const frame = '{"ok":1,"results":[{"rows":}]}'.length;
        await p.q('insert t $1', rows(++g, 3, more, frame));
        assert.equal((await p.batch([`get t select s where g = ${g}`])).status, over, `a batch, ${more}`);
        assert.equal((await p.batch([`get t select s where g = ${g}`, 'get t where g = 0'])).status, 413, `a line more, ${more}`);
      }
      // A batch's reads together, each under it.
      const some = 'get t select s where g = 1';
      const small = 'get t select s where s = "none"';
      await p.batch([small, small, small]);
      await p.batch([some, small]);
      await p.batch([small, some]);
      await p.batch([some, some]);
      // Beside a write, whose rows are not of it: made and said so.
      const long = JSON.stringify([{ g: 1000, s: 'z'.repeat(3000) }]);
      assert.equal((await p.q('insert t $1 returning s', long)).status, 200);
      await p.batch([['insert t $1 returning s', long], small]);
      const past = await p.batch(['insert t {g: 2000}', some, some, 'insert t {g: 2000}', small]);
      assert.deepEqual([past.status, past.wrote, past.json().completed], [413, true, 5]);
      assert.ok(past.json().error.startsWith(`query error: the answer passed ${most} bytes, this object's ceiling (limits.answer): refused`), past.text);
      assert.equal((await p.q('get t where g = 2000 count')).text, '[{"count":2}]');
      // Under a key, the refusal is what is kept: its writes are made once.
      const lines = ['insert t {g: 3000}', some, some];
      assert.equal((await p.batch(lines, { key: 'past' })).status, 413);
      assert.equal((await p.batch(lines, { key: 'past' })).replayed, true);
      // A call's, read and written.
      await p.q('create statement all($g int) as get t select s where g = $g');
      await p.q('create statement made($s text) public as insert t {g: 4000, s: $s} returning s');
      assert.equal((await p.q('call all $1', '[{"g": 1000}]')).status, 413);
      assert.equal((await p.q('call made $1', JSON.stringify([{ s: 'z'.repeat(3000) }]))).status, 200);
      await p.batch([['call all $1', '[{"g": 1000}]']]);
      await p.batch(['insert t {g: 5000}', ['call all $1', '[{"g": 1000}]']]);
      await p.batch([['call made $1', JSON.stringify([{ s: 'z'.repeat(3000) }])], small]);
      for (const query of ['collections', 'describe t', 'explain get t where g = 1', 'get t count', 'statements']) await p.q(query);
    } finally {
      p.stop();
    }
  });

  test('the rows of one request: as --request-max-rows holds a scoped token', async () => {
    const p = await pair({ policy: 't  read,write\nu  read\n', extra: ['--request-max-rows', '10', '--jwt-require-exp', 'off'] });
    p.db.hold({ rows: 10 });
    const token = minted({ sub: 'u1' });
    try {
      const q = (query, params) => p.q(query, params, { token });
      const batch = (lines) => p.batch(lines, { token });
      // The server's own token is held to none there, so the rows go in as
      // batches under the bound.
      await p.q('create collection t (a int, h int @hash, s text)');
      await p.q('create collection u (t int @hash)');
      for (let i = 0; i < 10; i++) assert.equal((await p.q(`insert t {a: ${i}, h: ${i % 2}, s: "x"}`)).status, 200);
      assert.equal((await q('get t where a >= 0')).status, 200, 'ten of ten');
      assert.equal((await q('get t where a = 99')).status, 200);
      await p.q('insert t {a: 10, h: 1, s: "x"}');
      for (const query of ['get t where a = 99', 'get t where a >= 0', 'get t order s', 'get t select a, count(*) group a', 'get t where a > 1 count', 'get t facet h', 'set t {s: "y"} where a = 3', 'del t where a = 3', 'get t where h = 1', 'get t limit 3', 'get t where id = 1', 'get t']) {
        await q(query);
      }
      assert.equal((await q('get t where a = 99')).status, 400, 'ten of eleven');
      // A page read from where the last one ended tests the rows from there.
      for (const query of ['get t where id > 1 and a = 99', 'get t where id > 8 limit 3', 'get t where id >= 9 and a > 0 order id limit 3']) {
        assert.equal((await q(query)).status, 200, query);
      }
      // A batch's statements share them, and a refusal in one puts it back.
      await batch(['get t where h = 1', 'get t where h = 0']);
      await batch(['get t where h = 1', 'get t where h = 1']);
      await batch(['insert t {a: 11, h: 5}', 'get t where h = 1', 'get t where h = 1']);
      assert.equal((await p.q('get t where h = 5 count')).text, '[{"count":0}]');
      // The next request has its own.
      assert.equal((await q('get t where h = 1')).status, 200);
      p.db.hold({ rows: 11 });
      assert.equal(p.db.request('query', line('get t where a = 99')).status, 200);
      p.db.hold({ rows: 10 });
      // A call's are of its request's here, where a server hands each call
      // `--call-max-rows` of its own.
      p.db.request('query', line('create statement seek($a int) scans as get t select a where a = $a'));
      const call = p.db.request('query', line('call seek $1', '[{"a": 3}]'));
      assert.equal(call.status, 400, text(call.body));
      assert.match(text(call.body), /^\{"error":"a request examines at most 10 rows \(limits\.rows\), /);
      const two = p.db.request('batch', [line('get t where h = 0'), line('call seek $1', '[{"a": 3}]')].join('\n'));
      assert.deepEqual([two.status, JSON.parse(text(two.body)).at], [400, 1]);
      p.db.hold({ rows: 11 });
      assert.equal(p.db.request('query', line('call seek $1', '[{"a": 3}]')).status, 200);
      // Held by none, as the server's own token.
      p.db.hold();
      assert.equal(p.db.request('query', line('get t where a = 99')).status, 200);
    } finally {
      p.stop();
    }
  });

  test('the rows of one call: as --call-max-rows unless set, which here nothing sets', async () => {
    const p = await pair();
    try {
      await p.q('create collection t (a int)');
      await p.q('create statement all($a int) scans as get t where a = $a count');
      await p.q('insert t $1', `[[${Array(100_000).fill('{"a":5}')}]]`);
      const all = ['call all $1', '[{"a": 5}]'];
      assert.equal((await p.q(...all)).text, '[{"count":100000}]');
      await p.q('insert t {a: 5}');
      for (const rows of [undefined, 1_000_000]) {
        p.db.hold({ rows });
        assert.equal((await p.q('get t where a = 5 count')).text, '[{"count":100001}]');
        assert.equal((await p.q(...all)).json().error, 'a call examines at most 100000 rows (whatever limits.rows says), and this one reached for more: nothing it wrote landed');
        await p.batch(['get t limit 1', all]);
      }
    } finally {
      p.stop();
    }
  });

  test('the bytes of the live records: a write that adds is refused, what takes away is not', async () => {
    const db = await Fennec.open(wasm, { memory: 64 << 20 });
    const q = (query, params, opts) => {
      const a = db.request('query', line(query, params), opts);
      return { ...a, text: text(a.body) };
    };
    q('create collection t (a int @hash, s text)');
    db.hold({ data: 20_000 });
    const put = (a) => q('insert t $1', JSON.stringify([{ a, s: 'x'.repeat(1000) }]));
    let n = 0;
    while (put(n).status === 200) n++;
    assert.ok(n > 15 && n < 20, `${n} rows of 1 KB`);
    const refused = put(n);
    assert.deepEqual([refused.status, refused.wrote, refused.seq], [507, false, null]);
    assert.deepEqual(JSON.parse(refused.text), {
      error: 'the write would take the database past its limit of 20000 bytes: delete rows, or raise the limit',
      quota: 'bytes',
    });
    // As a batch's, and `run`'s, and a schema's.
    const stopped = db.request('batch', [line('insert t {a: 1000}'), line('insert t $1', JSON.stringify([{ a: 1001, s: 'x'.repeat(1000) }]))].join('\n'));
    assert.deepEqual([stopped.status, stopped.wrote, JSON.parse(text(stopped.body)).completed], [507, false, 0]);
    assert.equal(JSON.parse(text(stopped.body)).quota, 'bytes');
    assert.throws(() => db.run('insert t {a: 1, s: $1}', ['x'.repeat(1000)]), /past its limit of 20000 bytes/);
    // Reads, a delete, a `set` to less and a drop go on; then there is room.
    assert.equal(q('get t count').text, `[{"count":${n}}]`);
    assert.equal(q('set t {s: "short"} where a = 0').status, 200);
    assert.equal(q('del t where a = 1').status, 200);
    assert.equal(put(n).status, 200);
    // Past it already, as a file restored over it: what adds is refused, a
    // delete -- under a key too, whose row is no row of the app's -- and a
    // drop go on.
    db.hold({ data: 1 });
    assert.equal(put(5000).status, 507);
    assert.equal(q('insert t {a: 5000}').status, 507);
    assert.equal(q('set t {s: "x"} where a = 2').status, 200);
    assert.equal(q('del t where a = 3').status, 200);
    assert.equal(q('del t where a = 4', undefined, { key: 'k' }).status, 200);
    assert.equal(q('del t where a = 4', undefined, { key: 'k' }).replayed, true);
    assert.equal(q('drop collection t').status, 200);
    db.hold();
    assert.equal(q('create collection t (a int)').status, 200);
    // A load is held as the database it replaced was, from where it stands.
    const image = db.snapshot();
    db.hold({ data: 1 });
    db.load(image);
    assert.equal(q('insert t {a: 1}').status, 507);
    // What is declared takes of them: collections and statements.
    for (const declare of [(i) => `create collection c${i} (a int, b text)`, (i) => `create statement s${i}() as get t select id where a = ${i}`]) {
      db.hold({ data: 200_000 });
      let made = 0;
      let last;
      while (made < 1000 && (last = q(declare(made))).status === 200) made++;
      assert.ok(made > 50 && made < 200, `${made} times ${declare(0)}`);
      assert.equal(JSON.parse(last.text).quota, 'bytes');
      assert.equal(q(declare(0).replace(/^create (\w+) (\w+).*/, 'drop $1 $2')).status, 200);
      assert.equal(q(declare(0)).status, 200);
      db.load(image);
    }
    // Keys are counted apart, to a quarter as many, half of them the owner's
    // and half its callers': a caller's fill neither the database nor the
    // owner's way to it.
    db.hold({ data: 400_000 });
    q('create statement none($a int) public scans as del t where a = $a and a = 0');
    const call = (i) => q('call none $1', `[{"a": ${i}}]`, { key: `${i} ${'k'.repeat(200)}`, claims: { sub: 'u' } });
    let calls = 0;
    while (calls < 2000 && call(calls).status === 200) calls++;
    assert.ok(calls > 100 && calls < 250, `${calls} keys of some 250 bytes`);
    const full = JSON.parse(call(calls).text);
    assert.deepEqual([full.quota, /callers with claims keep 50000 bytes of Idempotency-Keys/.test(full.error)], ['bytes', true], full.error);
    assert.equal(call(0).replayed, true);
    assert.equal(q('insert t {a: 1}', undefined, { key: 'mine' }).status, 200, 'the owner has keys of its own');
    for (let i = 0; i < 100; i++) assert.equal(q('insert t {a: 1}').status, 200, 'the rows have their bytes');
    // Not numbers that hold anything.
    for (const limits of [{ data: 0 }, { data: -1 }, { data: 1.5 }, { data: NaN }, { data: '5' }, { rows: null }, { bytes: 5 }]) {
      assert.throws(() => db.hold(limits), /hold/, JSON.stringify(limits));
    }
  });
});

test('a file moved to a fennec-server keeps its keys, its statements and its rows', { skip }, async () => {
  const db = await Fennec.open(wasm, { memory: 64 << 20 });
  const ask = (query, params, opts) => db.request('query', line(query, params), opts);
  ask('create collection t (a int @unique, j json)');
  ask('create statement two($a int) public as insert t {a: $a} returning id, a');
  const first = ask('insert t {a: 9007199254740993, j: [1.0, 16777217]} returning *', undefined, { key: 'moved' });
  ask('call two $1', '[{"a": 2}]', { key: 'called' });
  const server = await serve({ file: db.snapshot() });
  try {
    const again = await asked(server, 'query', line('insert t {a: 9007199254740993, j: [1.0, 16777217]} returning *'), { key: 'moved' });
    assert.deepEqual([again.status, text(again.body), again.replayed], [200, text(first.body), true]);
    assert.equal((await asked(server, 'query', line('call two $1', '[{"a": 2}]'), { key: 'called' })).replayed, true);
    assert.equal((await asked(server, 'query', line('insert t {a: 3}'), { key: 'moved' })).status, 422);
    for (const query of ['get t', 'statements', 'describe _idempotency', 'get _idempotency']) {
      assert.equal(text((await asked(server, 'query', line(query))).body), text(ask(query).body), query);
    }
  } finally {
    server.stop();
  }
});

// A write an older release read and landed, its answer lost on the way, and sent
// again under its key once the text, or its list, is refused: answered as it was
// (`refused_unread`), or its app had a write it was told was not made. Of the
// very request alone: another body or another key is told what is wrong. What
// that release kept is made here as it kept it, the answer beside a number for
// the request it came with.
test('a write kept before its body was refused is answered as it was', { skip }, async () => {
  const spare = line('insert notes {owner: $1, t: $2}', '["alice", "a", "memo"]');
  const short = line('insert notes $1', '[{"owner": "alice"}, {"owner": "alice"}]');
  const missing = line('insert notes {owner: $1, t: $2}', '["alice"]');
  const escape = line("insert notes {owner: 'alice', t: 'C:\\bin'}");
  const of = [
    ['query', spare, 400, /does not name `\$3`/],
    ['batch', spare, 400, /does not name `\$3`/],
    ['batch', `${line('get notes count')}\n${short}`, 400, /batch line 2: .*does not name `\$2`/],
    ['query', missing, 400, /parameter \$2 is not bound/],
    ['batch', missing, 400, /parameter \$2 is not bound/],
    ['query', escape, 400, /unknown escape/],
    ['batch', escape, 400, /batch line 1: .*unknown escape/],
    ['query', 'nope', 400, /expected a JSON object/],
    ['batch', `${line('get notes count')}\nnope`, 400, /batch line 2: .*expected a JSON object/],
    ['query', '{"query":"get notes","limit":1}', 400, /holds `query` and `params`, not `limit`/],
    // Read, and refused for what it would do, which no key is asked before.
    ['query', line('insert _mine {a: 1}'), 403, /the server's own/],
    ['batch', line('insert _mine {a: 1}'), 403, /the server's own/],
  ];
  const old = await Fennec.open(wasm, { memory: 64 << 20 });
  old.run('create collection notes (owner text, t text)');
  of.forEach(([kind, body], i) => {
    const took = old.request(kind, line(`insert notes {owner: 'alice', t: '${i}'}`), { key: `order-${i}` });
    assert.equal(took.status, 200, text(took.body));
    old.run(`set _idempotency {request: ${hashed(kind, body)}} order id desc limit 1 require 1`);
  });
  const p = await pair({ file: old.snapshot() });
  try {
    for (const [i, [kind, body, status, words]] of of.entries()) {
      const again = await p.ask(kind, body, { key: `order-${i}` });
      const kept = status === 400;
      assert.deepEqual([again.status, again.replayed, again.wrote], [kept ? 200 : status, kept, false], body);
      // Another request, another key, none, and what is no key.
      const wrong = [[`${body}\n`, `order-${i}`], [body, `order-${(i + 1) % of.length}`], [body, 'another'], [body, undefined]];
      if (kept) wrong.push([body, ''], [body, 'x'.repeat(256)]);
      for (const [sent, key] of wrong) {
        const a = await p.ask(kind, sent, { key });
        assert.deepEqual([a.status, a.replayed, a.wrote], [status, false, false], `${body} under ${key}`);
        assert.match(a.text, words);
      }
    }
    assert.equal((await p.q('get notes count')).text, `[{"count":${of.length}}]`);
  } finally {
    p.stop();
  }
});

// A caller's with claims too, once its statement is read: which of them it reads
// is part of the request its key is kept with. The file holds the row a server
// kept for the caller, and the module's own.
test("a caller's write kept before its list was refused is answered as it was", { skip }, async () => {
  const u1 = { sub: 'u1', org: 7 };
  const opts = { policy: 'accounts  read\nseen  call\n', extra: ['--call-rate', '0', '--jwt-require-exp', 'off'] };
  const seen = line('call seen $1', '[{"n": 5}]');
  const long = line('call seen $1', '[{"n": 5}, 2]');
  const first = await pair(opts);
  for (const s of [
    'create collection accounts (owner text @hash, org int)',
    'insert accounts [{owner: "u1", org: 7}, {owner: "u2", org: 7}]',
    'create statement seen($n int) claims (sub text) as set accounts {org: $n} where owner = $jwt.sub returning owner, org',
  ]) assert.equal((await first.q(s)).status, 200, s);
  const made = await first.ask('query', seen, { key: 'k', claims: u1, token: minted(u1) });
  assert.equal(made.status, 200, made.text);
  const old = await Fennec.open(wasm, { memory: 64 << 20 });
  old.load(await first.server.file());
  assert.equal(text(old.request('query', seen, { key: 'k', claims: u1 }).body), made.text);
  // And the owner's, for bodies that no longer read either: the caller's own, a
  // text that is none, and one that is no call.
  const owners = [long, line('gett accounts'), line('get accounts', '[1]')];
  const key = (i) => ['k', 'none', 'no call'][i];
  owners.forEach((_, i) => assert.equal(old.request('query', line('insert accounts {owner: "u3"}'), { key: key(i) }).status, 200));
  const numbers = [hashed('query', long), hashed('query', long, '"sub"="u1"\n'), ...owners.map((body) => hashed('query', body))];
  assert.deepEqual(old.run('get _idempotency select id order id').rows.map((r) => r.id), [1, 2, 3, 4, 5]);
  numbers.forEach((n, i) => old.run(`set _idempotency {request: ${n}} where id = ${i + 1} require 1`));
  const p = await pair({ ...opts, file: old.snapshot() });
  const as = (claims, body, key) => p.ask('query', body, { key, claims, token: minted(claims) });
  try {
    const again = await as({ ...u1, exp: 4102444800 }, long, 'k');
    assert.deepEqual([again.status, again.text, again.replayed, again.wrote], [200, made.text, true, false]);
    // Another caller is not answered it, nor the owner's, nor is the caller
    // for another list, another key or no key.
    for (const [claims, body, key] of [
      [{ sub: 'u2', org: 7 }, long, 'k'],
      [{ org: 7 }, long, 'k'],
      [{ sub: 5 }, long, 'k'],
      [u1, line('call seen $1', '[{"n": 5}, 3]'), 'k'],
      [u1, long, 'other'],
      [u1, long, undefined],
    ]) {
      const a = await as(claims, body, key);
      assert.deepEqual([a.status, a.replayed, a.wrote], [400, false, false], `${JSON.stringify(claims)} ${body} under ${key}`);
      assert.match(a.text, /does not name `\$2`/);
    }
    // What the owner kept is the owner's, whoever sends its very body.
    for (const [i, body] of owners.entries()) {
      const owner = await p.ask('query', body, { key: key(i) });
      assert.deepEqual([owner.status, owner.text, owner.replayed], [200, '{"affected":1}', true], body);
      const caller = await as({ sub: 'u2', org: 7 }, body, key(i));
      assert.deepEqual([caller.status, caller.replayed, caller.wrote], [400, false, false], body);
    }
  } finally {
    p.stop();
  }
});

// What no request runs here -- a statement bound to writes, one the clock
// runs, a webhook consumer -- is refused as it is defined, in words saying
// where it runs, and a file a server left holding them opens: its bound
// writes are refused as the page's module refuses them, the rest goes on.
test('statements that nothing here would run', { skip }, async () => {
  const db = await Fennec.open(wasm, { memory: 64 << 20 });
  const q = (query, params, opts) => {
    const a = db.request('query', line(query, params), opts);
    return [a.status, text(a.body)];
  };
  q('create collection t (a int @hash)');
  for (const [definition, words] of [
    ['after set t where new.a = 1 as insert u {a: new.a}', /no statement bound to a collection's writes runs in this module/],
    ['every 1h as del t where a = 1', /no scheduler runs this database's statements/],
    ["at '0 0 1 * *' in 'Europe/Berlin' as set t {a: 0} where a = 1", /no scheduler runs this database's statements/],
    ['($a int from event.data.a) on hook stripe as del t where a = $a require 1', /no server takes this database's webhook events/],
  ]) {
    const [status, said] = q(`create statement s ${definition}`);
    assert.equal(status, 400, said);
    assert.match(said, words);
  }
  assert.equal(q('statements')[1], '[]');
  // Written by a server's build: a statement bound to the rows `entries`
  // makes, one run by the clock with a slot's mark, a webhook consumer, one
  // broken and two called.
  db.load(new Uint8Array(readFileSync(here('../../crates/fennec-core/tests/statements.fennec'))));
  assert.deepEqual(JSON.parse(q('statements')[1]).map((s) => s.name), ['credit', 'lapse', 'like', 'stale', 'stripe_paid', 'transfer']);
  const bound = '{"error":"`entries` has statements bound to its writes, which this module does not run: write it through a server"}';
  for (const [query, opts] of [['insert entries {src: 1, amount: 5}'], ['put entries {src: 1, amount: 5}'], ['insert entries {src: 1, amount: 5}', { key: 'k' }]]) {
    assert.deepEqual(q(query, undefined, opts), [400, bound], query);
  }
  assert.equal(q('get entries count')[1], '[{"count":0}]');
  assert.equal(q('set entries {amount: 1} where src = 1')[0], 200);
  assert.equal(q('insert accounts {owner: "ann", balance: 1}')[0], 200);
  // A caller with claims hears of none of them; one it may call runs.
  for (const name of ['credit', 'lapse', 'stripe_paid', 'none']) {
    assert.deepEqual(q(`call ${name}`, undefined, { claims: { sub: 'ann' } }), [404, `{"error":"not found: statement \`${name}\`"}`]);
  }
  assert.deepEqual(q('call stale', undefined, { claims: { sub: 'ann' } }), [409, '{"error":"statement `stale` is broken: it runs again once it is defined again"}']);
  assert.equal(q('call transfer $1', '[{"from": 1, "to": 1, "amount": 5}]', { claims: { sub: 'bo' } })[0], 400);
  // Dropped, what it bound is written.
  assert.equal(q('drop statement credit')[0], 200);
  assert.equal(q('insert entries {src: 1, amount: 5}')[0], 200);
});

// The host's bound on the memory: what comes to its end is refused in words
// and the database goes on, or a trap stops the module, which says so at
// every later call; the database is then opened again from what was stored.
test("near the memory's end", { skip }, async () => {
  // Under 24 MiB it may hold nothing aside to refuse a write from.
  for (const memory of [2 << 20, (24 << 20) - 1, NaN, 2 ** 33, '64', null]) {
    await assert.rejects(Fennec.open(wasm, { memory }), /memory is a whole number of bytes from 25165824 to 4294967296/, String(memory));
  }
  await assert.rejects(Fennec.open(wasm), /imports its memory: say how far it may grow/);
  const open = () => Fennec.open(wasm, { memory: 24 << 20 });
  let db = await open();
  const q = (query, params) => {
    const a = db.request('query', line(query, params));
    return { ...a, text: text(a.body) };
  };
  let rows = 0;
  /** Rows written a hundred at a time till one is refused, or `most` of them. */
  const fill = (most) => {
    q('create collection t (a int @hash, s text)');
    for (rows = 0; rows < most; rows += 100) {
      const a = q('insert t $1', JSON.stringify([Array.from({ length: 100 }, (_, i) => ({ a: rows + i, s: `${rows + i} ${'x'.repeat(400)}` }))]));
      if (a.status !== 200) return a;
    }
    return null;
  };
  const last = fill(Infinity);
  assert.ok(rows > 2000, `${rows} rows`);
  assert.equal(last.status, 507);
  assert.match(last.text, /the module's memory, \d+ MiB, has no room for the write: it is put back/);
  assert.equal(last.wrote, false);
  // A body the memory has no room for: nothing ran.
  const wide = db.request('query', line('get t where s = $1', JSON.stringify(['y'.repeat(24 << 20)])));
  assert.deepEqual([wide.status, wide.wrote, wide.seq], [507, false, null]);
  assert.match(text(wide.body), /the module's memory has no room for the request/);
  assert.equal(q('get t count').text, `[{"count":${rows}}]`);
  // Half as many, as a host's bound on the data keeps them: each statement
  // answered or refused in words, the next as before it; or stopped.
  const half = Math.floor(rows / 200) * 100;
  db = await open();
  assert.equal(fill(half), null);
  const stored = [...db.snapshotChunks()];
  const length = stored.reduce((n, c) => n + c.length, 0);
  for (const query of ['get t', 'get t order s', 'get t select s, count(*) group s', 'set t {s: "z"} where id > 0 returning *', 'get t select a, count(distinct s) as n group a', 'create index on t (s) @sorted', 'del t where id > 0 returning s']) {
    const a = q(query);
    assert.ok(a.status === 200 || a.status === 507, `${query}: ${a.text.slice(0, 200)}`);
    if (a.status === 507) assert.equal(q('get t count').text, `[{"count":${rows}}]`, query);
    db = await open();
    await db.loadParts(length, () => stored);
    assert.equal(q('get t count').text, `[{"count":${rows}}]`, query);
  }
});

// A read asked first of a database just opened, its module's memory small yet:
// it held nothing aside under 16 MiB, and grew from there to the end of 64 in
// one call.
test('a heavy read as the first request of a database just opened', { skip }, async () => {
  for (const [rows, width, ...queries] of [
    [343, 16_000, 'get t select s, upper(s) as u, lower(s) as l, count(*) as n group s, u, l limit 5'],
    [126_000, 30, 'get t select s, count(*) as n group s having count(*) > 0 order n, s limit 100000', 'get t where s in (get t select s where a < 90000) limit 1'],
  ]) {
    let db = await Fennec.open(wasm, { memory: 64 << 20 });
    db.run('create collection t (a int @hash, s text)');
    for (let n = 0, by = Math.min(1000, Math.ceil(800_000 / width)); n < rows; n += by) {
      db.run('insert t $1', [Array.from({ length: Math.min(by, rows - n) }, (_, i) => ({ a: n + i, s: `${n + i} ${'x'.repeat(width)}` }))]);
    }
    const image = db.snapshot();
    for (const query of queries) {
      db = await Fennec.open(wasm, { memory: 64 << 20 });
      db.load(image);
      const a = db.request('query', line(query));
      assert.ok(a.status === 200 || a.status === 507, `${query}: ${text(a.body).slice(0, 200)}`);
      assert.equal(text(db.request('query', line('get t count')).body), `[{"count":${rows}}]`, query);
    }
  }
});

// Each write answered 200 is in what is stored, so what is stored opens in the
// memory it was written in, whatever filled it: rows of no weight, which are
// lists by their number, collections, words of an index. And it goes on: what
// is asked next is answered, or refused in words, never the module stopped.
test('a database filled until it is refused opens again in as much memory', { skip }, async () => {
  const word = (i) => i.toString(36);
  for (const [name, schema, fill] of [
    ['rows of an int', 'create collection t (a int)', (i) => ['insert t $1', [Array.from({ length: 1000 }, (_, j) => ({ a: i * 1000 + j }))]]],
    ['rows of nothing', 'create collection t (a int)', () => ['insert t $1', [Array.from({ length: 1000 }, () => ({}))]]],
    ['keys', 'create collection t (a int @unique, s text)', (i) => ['insert t $1', [Array.from({ length: 1000 }, (_, j) => ({ a: i * 1000 + j }))]]],
    ['collections', 'create collection t (a int)', (i) => [`create collection c${i} (${Array.from({ length: 200 }, (_, j) => `f${j} int`).join(', ')})`]],
    ['statements', 'create collection t (s text)', (i) => [`create statement s${i}() as get t select id where s = "${'x'.repeat(60_000)}"`]],
    ['words', 'create collection t (s text @text)', (i) => ['insert t $1', [Array.from({ length: 500 }, (_, j) => ({ s: `${word(i * 500 + j)}a ${word(i * 500 + j)}b common` }))]]],
    ['one word a row', 'create collection t (s text @text)', (i) => ['insert t $1', [Array.from({ length: 1000 }, () => ({ s: 'common' }))]]],
  ]) {
    const memory = 32 << 20;
    const db = await Fennec.open(wasm, { memory });
    db.request('query', line(schema));
    const stored = [db.snapshot()];
    db.journal();
    db.drain();
    let last;
    for (let i = 0; ; i++) {
      const [query, params] = fill(i);
      assert.doesNotThrow(() => (last = db.request('query', line(query, params && JSON.stringify(params)))), `${name}, the ${i}th`);
      if (last.status !== 200) break;
      stored.push(db.drain().bytes);
    }
    assert.equal(last.status, 507, `${name}: ${text(last.body)}`);
    const length = stored.reduce((n, b) => n + b.length, 0);
    const again = await Fennec.open(wasm, { memory });
    await again.loadParts(length, () => stored).catch((e) => assert.fail(`${name}, ${length} bytes stored: ${e.message}`));
    assert.equal(again.changeSeq, db.changeSeq, name);
    for (const query of ['get t count', ...(schema.includes('@text') ? ['get t select id match s "common" limit 1'] : []), ...(schema.includes('(s') ? ['insert t {s: "one more"}'] : ['insert t {a: -1}']), 'get t count', 'del t where id < 1000', 'collections']) {
      let a;
      assert.doesNotThrow(() => (a = again.request('query', line(query))), `${name}, ${query}`);
      assert.ok(a.status === 200 || a.status === 507, `${name}, ${query}: ${text(a.body).slice(0, 200)}`);
    }
  }
});

/** The `i`th of ids far apart, as a random number's or a clock's are. */
const apart = (i) => Number((BigInt(i + 1) * 6364136223846793005n) % (1n << 53n));

/** Rows of ids far apart, by the memory each of these fills. */
const FAR = [
  [24, 'n int', (i) => ({ n: i % 7 })],
  [28, 'n int', (i) => ({ n: i % 7 })],
  [32, 'k text @hash, n int', (i) => ({ k: i % 3 ? 'a' : 'b', n: i })],
  [32, 'w text @text, n int', (i) => ({ w: `w${i % 5000}`, n: i })],
  [24, 'e vector<2> @hnsw(cosine, m=2, ef_construction=4), n int', (i) => ({ e: [i % 97 + 1, i % 89], n: i })],
];
const some = (from, n, row = apart) => JSON.stringify([Array.from({ length: n }, (_, i) => row(from + i))]);

// They are kept in a map. Doubled unasked, it stopped a module of 24 MiB at
// 229 000 rows, where as many whose ids are handed out are refused; and doubled
// for the asking, it was more than an opening had room to double beside all that
// is stored: 263 000 rows, each answered, did not open again in the 28 MiB they
// were written in. What only takes away goes on, and what is put back is whole.
test('rows whose ids lie far apart end in a refusal, and open again', { skip }, async () => {
  for (const [memory, schema, doc] of FAR) {
    const what = `${schema}, ${memory} MiB`;
    const { db, rows } = await full(memory << 20, (i) => ({ id: apart(i), ...doc(i) }), `create collection t (${schema})`);
    assert.ok(rows > 50_000, `${what}: ${rows} rows`);
    const again = await Fennec.open(wasm, { memory: memory << 20 });
    assert.doesNotThrow(() => again.load(db.snapshot()), what);
    for (const [name, one] of [['filled', db], ['opened again', again]]) {
      const ask = (query, params) => {
        let a;
        assert.doesNotThrow(() => (a = one.request('query', line(query, params))), `${what}, ${name}: ${query}`);
        return [a.status, text(a.body)];
      };
      const count = (n) => assert.deepEqual(ask('get t count'), [200, `[{"count":${n}}]`], `${what}, ${name}`);
      const goes = (query, params) => {
        const [status, said] = ask(query, params);
        assert.ok(status === 200 || status === 507, `${what}, ${name}: ${query}: ${said.slice(0, 200)}`);
      };
      count(rows);
      goes(`set t {n: 5} where id = ${apart(5)}`);
      goes('set t {n: 6} where id in $1', some(0, 3000));
      // But a graph's nodes put back (js-client.md, *What still stops it*).
      if (!schema.includes('hnsw')) assert.equal(ask('del t where id in $1 require 1', some(0, 3000))[0], 412);
      count(rows);
      assert.equal(ask('del t where id in $1', some(0, 3000))[0], 200);
      count(rows - 3000);
      goes('insert t $1', some(9_000_000, 100, (i) => ({ id: apart(i), ...doc(i) })));
    }
  }
});

// A graph's map of its nodes keeps its size when a row leaves it: counted by that
// alone, a delete made no room for a write in a memory full of vectors.
test('rows whose ids lie far apart make room for others as they are deleted', { skip }, async () => {
  for (const [memory, schema, doc] of FAR.filter(([, schema]) => !schema.includes('@text'))) {
    const row = (i) => ({ id: apart(i), ...doc(i) });
    const { db, rows } = await full(memory << 20, row, `create collection t (${schema})`);
    const said = `${schema}, ${memory} MiB, ${rows} rows`;
    const status = (query, params) => db.request('query', line(query, params)).status;
    assert.equal(status('del t where id in $1', some(0, 10_000)), 200, said);
    assert.equal(status('insert t $1', some(9_000_000, 100, row)), 200, said);
  }
});

// The rows' own map is counted whole: without the places no row is in, 64 MiB took
// 1 064 000 rows whose ids are handed out beside 58 000 of these, each write
// answered 200, and their journal did not open again in it.
test('rows whose ids lie far apart open again beside a million others, from their journal', { skip }, async () => {
  const memory = 64 << 20;
  const db = await Fennec.open(wasm, { memory });
  for (const c of ['t', 'u']) db.run(`create collection ${c} (n int)`);
  const stored = [db.snapshot()];
  db.journal();
  db.drain();
  const write = (query, params) => {
    const { status } = db.request('query', line(query, params));
    if (status === 200) stored.push(db.drain().bytes);
    return status;
  };
  for (let i = 0; i < 58; i++) assert.equal(write('insert t $1', some(5_000_000 + 1000 * i, 1000, (i) => ({ id: apart(i), n: 1 }))), 200);
  let rows = 0;
  for (let n = 1000; n >= 1; ) {
    const status = write('insert u $1', some(rows, n, (n) => ({ n })));
    if (status === 200) rows += n;
    else {
      assert.equal(status, 507);
      n = Math.floor(n / 2);
    }
  }
  assert.ok(rows > 1_000_000, `${rows} rows`);
  const again = await Fennec.open(wasm, { memory });
  const length = stored.reduce((n, b) => n + b.length, 0);
  await again.loadParts(length, () => stored).catch((e) => assert.fail(`${rows} rows beside 58 000: ${e.message}`));
  for (const [c, n] of [['t', 58_000], ['u', rows]]) assert.equal(text(again.request('query', line(`get ${c} count`)).body), `[{"count":${n}}]`);
});

// An index of words keeps its texts' lengths by id, in a map of its own, which a
// field set on rows already there doubles alone: 8.9 MB in one piece at 229 376,
// asked for as the words are. And the rows are read after it: their ids are put
// in order for that, in a list as long as the read's own where there is room for
// two, and in pieces where there is not.
test('a text set on rows whose ids lie far apart is refused, and they are read', { skip }, async () => {
  const db = await Fennec.open(wasm, { memory: 56 << 20 });
  const ask = (query, params) => db.request('query', line(query, params));
  ask('create collection t (k text, w text @text)');
  // The index made first, and kept through the writes.
  ask("get t match w 'w1' limit 1");
  let rows = 0;
  let last;
  while ((last = ask('insert t $1', some(rows, 1000, (i) => ({ id: apart(i), k: `w${i % 5000}` })))).status === 200) rows += 1000;
  assert.equal(last.status, 507, text(last.body));
  let set = 0;
  while (set < rows) {
    assert.doesNotThrow(() => (last = ask('set t {w: k} where id in $1', some(set, 5000))), `after ${set} of ${rows}`);
    if (last.status !== 200) break;
    set += 5000;
  }
  assert.equal(last.status, 507, `${set} of ${rows}: ${text(last.body)}`);
  assert.doesNotThrow(() => (last = ask('get t count')), `${set} of ${rows} set`);
  assert.equal(text(last.body), `[{"count":${rows}}]`);
});

/** Numbers that look drawn, the same at each run. */
const drawn = (seed) => () => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed / 2 ** 32;
};

// A graph's file grows with each vector written over and its memory with the
// arena; the opening read both at once, beside what it built of them. A write
// answered left databases no module of the same memory opened again.
test('vectors written over past their size open again, each time, and give the room back', { skip }, async () => {
  const [memory, dim, rows, by] = [28 << 20, 768, 1500, 30];
  const next = drawn(3);
  const vector = () => Array.from({ length: dim }, () => Number((next() - 0.5).toFixed(4)));
  let db = await Fennec.open(wasm, { memory });
  const ask = (query, params) => {
    const a = db.request('query', line(query, params && JSON.stringify(params)));
    return { status: a.status, text: text(a.body) };
  };
  ask(`create collection t (n int @hash, e vector<${dim}> @hnsw(cosine, m=4, ef_construction=16))`);
  let stored = [db.snapshot()];
  db.journal();
  db.drain();
  /** What a host stores of what was just written. */
  const keep = () => {
    const { replace, bytes } = db.drain();
    if (replace) stored = [];
    if (bytes.length) stored.push(bytes);
  };
  const put = (from) => {
    const a = ask('put t $1', [Array.from({ length: by }, (_, i) => ({ id: from + i + 1, n: from + i, e: vector() }))]);
    keep();
    return a;
  };
  const open = async (what) => {
    db = await Fennec.open(wasm, { memory });
    const length = stored.reduce((n, b) => n + b.length, 0);
    await db.loadParts(length, () => stored).catch((e) => assert.fail(`${what}, ${length} bytes stored: ${e.message}`));
    db.journal();
  };
  for (let n = 0; n < rows; n += by) assert.equal(put(n).status, 200);
  /** Written over until it is refused, `most` times at most. */
  const over = (most) => {
    for (let made = 0; made < most; made += by) {
      const a = put(Math.floor(next() * (rows / by)) * by);
      if (a.status === 200) continue;
      assert.equal(a.status, 507, a.text);
      return made;
    }
    return most;
  };
  let written = 0;
  for (let round = 1; round <= 9; round++) {
    written += over(20_000);
    await open(`round ${round}, ${written} written over`);
    assert.equal(ask('get t count').text, `[{"count":${rows}}]`);
    assert.equal(ask('get t select n near e $1 limit 3', [vector()]).status, 200);
  }
  assert.ok(written > 2 * rows, `${written} written over`);
  // The way out of it: rows deleted, and a compact.
  assert.equal(ask(`del t where n < ${rows / 2}`).status, 200);
  keep();
  const packed = ask('compact t');
  assert.equal(packed.status, 200, packed.text);
  keep();
  assert.ok(over(rows) >= rows, 'the room is given back');
  await open('compacted');
  assert.equal(ask('get t select n near e $1 limit 3', [vector()]).status, 200);
});

// A text's index is made at its first search, and takes several times what
// the text does: a table filled by a module that never searched it was past
// what a search could build, and the search stopped the module.
test('a text table filled is searched, by the module that filled it and one just opened', { skip }, async () => {
  const memory = 28 << 20;
  for (const [name, declared, size, doc] of [
    ['texts of sixty words', '@text', 200, (next) => Array.from({ length: 60 }, () => `w${Math.floor(next() * 50_000).toString(36)}`).join(' ')],
    ['words of their own', '@text', 1000, (next) => `${Math.floor(next() * 2 ** 31).toString(36)} ${Math.floor(next() * 2 ** 31).toString(36)}`],
    ['prefixes', '@text(prefix=3)', 500, (next) => Array.from({ length: 4 }, () => Math.floor(next() * 2 ** 31).toString(36)).join(' ')],
  ]) {
    const next = drawn(7);
    let db = await Fennec.open(wasm, { memory });
    const ask = (query, params) => {
      let a;
      assert.doesNotThrow(() => (a = db.request('query', line(query, params && JSON.stringify(params)))), `${name}: ${query}`);
      return { status: a.status, text: text(a.body) };
    };
    ask(`create collection t (s text ${declared})`);
    const stored = [db.snapshot()];
    db.journal();
    db.drain();
    const open = async () => {
      db = await Fennec.open(wasm, { memory });
      await db.loadParts(stored.reduce((n, b) => n + b.length, 0), () => stored);
      db.journal();
    };
    let rows = 0;
    let last;
    // Opened again every so often, no search asked of it: its words are read
    // off the rows by whoever needs them first.
    for (let batch = 0; batch < 400; batch++) {
      if (batch % 6 === 5) await open();
      last = ask('insert t $1', [Array.from({ length: size }, () => ({ s: `common ${doc(next)}` }))]);
      if (last.status !== 200) break;
      stored.push(db.drain().bytes);
      rows += size;
    }
    assert.equal(last.status, 507, `${name}, ${rows} rows: ${last.text}`);
    const search = 'get t select id match s "common" limit 1';
    assert.equal(ask(search).status, 200, `${name}, ${rows} rows`);
    await open();
    const found = ask(search);
    assert.equal(found.status, 200, `${name}, ${rows} rows: ${found.text}`);
    assert.equal(ask('get t count').text, `[{"count":${rows}}]`);
  }
});

// An opening builds no index of keys and a write after it none either, so a
// table filled by an object that slept between its writes was past what the
// first read of each builds: every `get`, `set` and `del` by a key was refused
// for good, and a compact gave nothing back.
test('a table filled by a module opened again every few writes is read by each index', { skip }, async () => {
  const memory = 24 << 20;
  const at = (n) => new Date(1.7e12 + n * 1000).toISOString();
  for (const [name, declared, doc, by] of [
    ['tables and an order', 'n int @hash, m int @hash, k int @sorted', (n) => ({ n, m: 7 * n, k: -n }), ['n = 5', 'm = 35', 'k = -5']],
    ['orders', 'a int @sorted, b float @sorted, c timestamp @sorted', (n) => ({ a: n, b: n / 2, c: at(n) }), ['a = 5', 'b < 0.1', `c < "${at(5)}"`]],
    ['texts', 's text @unique, u text @sorted, w text @hash', (n) => ({ s: `user${n}@example.com`, u: `name ${n}`, w: `w${n % 9}` }), ['s = "user5@example.com"', 'u < "name 1"', 'w = "none"']],
    ['several fields', 'a int, b text, @sorted(a, b), @unique(b, a)', (n) => ({ a: n, b: `b${n}` }), ['a = 5 and b = "b5"', 'b = "b5" and a = 5']],
    ['points and words', 'p geo @geo, v sparse<30000> @inverted, n int @hash', (n) => ({ p: [n % 170, n % 80], v: `{${1 + (n % 29_000)}:0.5}/30000`, n }), ['near p [1, 1]', 'near v "{5:1}/30000"', 'n = 5']],
    ['dimensions of their own', 'v sparse<1000000000> @inverted, n int @hash', (n) => ({ v: `{${[1, 2, 3, 4].map((i) => `${4 * n + i}:0.5`)}}/1000000000`, n }), ['near v "{5:1}/1000000000"', 'n = 5']],
    ['a text beside a key', 'n int @hash, s text @text', (n) => ({ n, s: `common w${n.toString(36)}` }), ['n = 5', 'match s "common"']],
  ]) {
    let db = await Fennec.open(wasm, { memory });
    const ask = (query, params) => {
      let a;
      assert.doesNotThrow(() => (a = db.request('query', line(query, params && JSON.stringify(params)))), `${name}: ${query}`);
      return { status: a.status, text: text(a.body) };
    };
    assert.equal(ask(`create collection t (${declared})`).status, 200, name);
    const stored = [db.snapshot()];
    db.journal();
    db.drain();
    const open = async () => {
      db = await Fennec.open(wasm, { memory });
      await db.loadParts(stored.reduce((n, b) => n + b.length, 0), () => stored);
      db.journal();
    };
    // To the last few rows there is room for, nothing read on the way.
    let [rows, size, last] = [0, 1000, null];
    for (let batch = 1; ; batch++) {
      if (batch % 4 === 0) await open();
      last = ask('insert t $1', [Array.from({ length: size }, (_, j) => doc(rows + j))]);
      if (last.status === 200) {
        stored.push(db.drain().bytes);
        rows += size;
      } else if ((size = Math.floor(size / 10)) === 0) break;
    }
    assert.equal(last.status, 507, `${name}, ${rows} rows: ${last.text}`);
    assert.ok(rows > 10_000, `${name}, ${rows} rows`);
    for (const order of [by, by.toReversed()]) {
      await open();
      for (const filter of order) {
        const a = ask(/^(near|match) /.test(filter) ? `get t select id ${filter} limit 3` : `get t select id where ${filter}`);
        assert.equal(a.status, 200, `${name}, ${rows} rows, ${filter}: ${a.text}`);
      }
    }
    for (const filter of by.filter((f) => !/^(near|match) /.test(f))) {
      await open();
      const gone = ask(`del t where ${filter}`);
      assert.equal(gone.status, 200, `${name}, ${rows} rows, del where ${filter}: ${gone.text}`);
    }
    // Its way back is what is deleted: then it takes writes again.
    const half = ask('del t where id <= $1', [Math.floor(rows / 2)]);
    assert.equal(half.status, 200, `${name}: ${half.text}`);
    stored.push(db.drain().bytes);
    await open();
    const more = ask('insert t $1', [doc(rows)]);
    assert.equal(more.status, 200, `${name}: ${more.text}`);
  }
});

// A `@unique` table is built by the first write that asks it for a clash, and
// was then at its last place: the write's keys doubled it past the memory, and
// the module stopped at the same request after each opening.
test('a write a @unique table has no room for is refused by a module just opened', { skip }, async () => {
  const memory = 36 << 20;
  let db = await Fennec.open(wasm, { memory });
  const ask = (query, params) => {
    let a;
    assert.doesNotThrow(() => (a = db.request('query', line(query, params && JSON.stringify(params)))), query);
    return { status: a.status, text: text(a.body) };
  };
  ask('create collection t (n int @unique, m int @unique)');
  let rows = 0;
  const put = (n) => ask('put t $1', [Array.from({ length: n }, (_, j) => ({ n: rows + j, m: 7 * (rows + j) }))]);
  // As full as a table of 131 072 places is.
  for (const n of [...Array(114).fill(1000), 688]) {
    assert.equal(put(n).status, 200, `${rows} rows`);
    rows += n;
  }
  const image = db.snapshot();
  for (const n of [1, 1000, 5000]) {
    db = await Fennec.open(wasm, { memory });
    db.load(image);
    assert.equal(put(n).status, 507, `${n} rows`);
    assert.equal(ask('get t where n = 5 select m').text, '[{"m":35}]');
  }
  db = await Fennec.open(wasm, { memory });
  db.load(image);
  assert.equal(ask('set t {n: -1, m: -7} where id = 1').status, 507);
  assert.equal(ask('del t where n = 5').text, '{"affected":1}');
});

// The keys' room is shared, for each is kept its day: the owner's half is no
// caller's, and a caller's tenth of the other no more than its own.
test("a caller's kept keys take its part of the room, and nobody else's", { skip }, async () => {
  const db = await Fennec.open(wasm, { memory: 64 << 20 });
  const ask = (query, params, opts) => {
    const a = db.request('query', line(query, params), opts);
    return { ...a, text: text(a.body) };
  };
  ask('create collection t (a int, s text)');
  ask(`insert t {a: 1, s: "${'x'.repeat(50_000)}"}`);
  ask('create statement wide($a int) public as set t {a: $a} where id = 1 returning s');
  db.hold({ data: 10_000_000 });
  const call = (sub, key, a = 1) => ask('call wide $1', `[{"a": ${a}}]`, { key, claims: { sub } });
  let kept = 0;
  let last;
  while (kept < 100 && (last = call('greedy', `g${kept}`)).status === 200) kept++;
  // 125 000 bytes of the 1 250 000 the callers share, 50 KB an answer.
  assert.deepEqual([kept, last.status, last.wrote], [2, 507, false], last.text);
  const { error, quota } = JSON.parse(last.text);
  assert.equal(quota, 'bytes');
  assert.match(error, /one caller keeps 125000 bytes of Idempotency-Keys, each for a day, .* send the write without a key/);
  // Its kept answers stay, and its writes without a key go on.
  assert.equal(call('greedy', 'g0').replayed, true);
  assert.equal(ask('call wide $1', '[{"a": 2}]', { claims: { sub: 'greedy' } }).status, 200);
  assert.equal(call('modest', 'm').status, 200);
  assert.equal(ask('insert t {a: 3}', undefined, { key: 'mine' }).status, 200);
  // Many callers fill what is theirs together, and the owner's half is whole.
  let callers = 0;
  while (callers < 100 && (last = call(`c${callers}`, 'k')).status === 200) callers++;
  assert.ok(callers > 15 && callers < 25, `${callers} callers more`);
  assert.match(last.text, /callers with claims keep 1250000 bytes/);
  assert.equal(ask('insert t {a: 4}', undefined, { key: 'mine too' }).status, 200);
  // Moved to another module, the shares are as they were.
  const again = await Fennec.open(wasm, { memory: 64 << 20 });
  again.load(db.snapshot());
  again.hold({ data: 10_000_000 });
  const refused = again.request('query', line('call wide $1', '[{"a": 1}]'), { key: 'g9', claims: { sub: 'greedy' } });
  assert.equal(refused.status, 507, text(refused.body));
  assert.equal(again.request('query', line('insert t {a: 5}'), { key: 'owner' }).status, 200);
});

// A list that repeats a value many rows hold, a caller's or an inner `get`'s,
// lays their bucket down once: a thousand times, it was 240 MB of ids for a
// statement of 51 bytes, and the module stopped at it.
test('a list that repeats a value many rows hold', { skip }, async () => {
  const p = await pair();
  try {
    await p.q('create collection t (k text @hash, n int, x int)');
    await p.q('create index on t (n, x) @sorted');
    await p.q('create collection s (k text)');
    const rows = (n, doc) => JSON.stringify([Array.from({ length: n }, (_, i) => doc(i))]);
    for (let i = 0; i < 3; i++) await p.q('insert t $1', rows(10_000, (j) => ({ k: 'a', n: 1, x: j % 3 })));
    await p.q('insert t [{k: "b", n: 2, x: 1}, {k: "c", n: 2, x: 2}]');
    await p.q('insert s $1', rows(1_000, (j) => ({ k: j % 500 ? 'a' : 'b' })));
    const list = JSON.stringify([[...Array(1_000).fill('a'), 'b', 'none', 'b']]);
    for (const [query, params] of [
      ['get t where k in (get s select k) count'],
      ['get t where k in $1 count', list],
      [`get t where k in ('b', ${Array(1_000).fill("'a'").join(', ')}) order id limit 3`],
      ['get t where k in $1 and x = 1 order id desc limit 3', list],
      ['get t where k in $1 limit 1 facet k', list],
      ['get t where n in $1 and x in $2 count', JSON.stringify([Array(1_000).fill(1), Array(1_000).fill(2)])],
      ['set t {x: 9} where k in $1 and n = 2 returning id', list],
    ]) {
      assert.equal((await p.q(query, params)).status, 200, query);
    }
  } finally {
    p.stop();
  }
});

// Many small rows, and rows whose texts are most of them: what a read makes
// of each -- a key to order by, a group, a facet's value -- comes to the
// memory's end a row at a time or in one list, and is refused either way,
// the module answering on.
test("reads near the memory's end are refused in words", { skip }, async () => {
  for (const [schema, by, doc] of [
    ['a int @unique, s text', 1000, (i) => ({ a: i })],
    ['a int, s text', 1000, (i) => ({ a: i })],
    ['a int @unique, s text', 100, (i) => ({ a: i, s: `${i} ${'x'.repeat(200)}` })],
  ]) {
    const db = await Fennec.open(wasm, { memory: 24 << 20 });
    const q = (query, params) => {
      const a = db.request('query', line(query, params));
      return [a.status, text(a.body)];
    };
    q(`create collection t (${schema})`);
    q('create collection u (b int @hash)');
    let rows = 0;
    for (;; rows += by) {
      const [status, said] = q('insert t $1', JSON.stringify([Array.from({ length: by }, (_, i) => doc(rows + i))]));
      if (status === 200) continue;
      assert.equal(status, 507, said);
      break;
    }
    const met = {};
    for (const query of [
      'get t order a',
      'get t order s, a desc limit 5',
      'get t limit 0 facet a top 5',
      'get t limit 0 facet s top 5',
      'get t select a, count(*) as n group a order n desc limit 5',
      'get t select s, count(*) as n group s order n desc limit 5',
      'get t select id, count(distinct s) as n group id',
      'get t lookup u on b = a',
      // A list of more than 100 000 values is refused, 400.
      ...(rows > 100_000 ? [] : ['get t where s in (get t select s) limit 1']),
      'set t {s: s} where id > 0 returning *',
      'del t where id > 0 returning *',
    ]) {
      const [status, said] = q(query);
      assert.ok(status === 200 || status === 507, `${query}: ${said.slice(0, 200)}`);
      met[status] = (met[status] ?? 0) + 1;
      if (query.startsWith('del') && status === 200) rows = 0;
      assert.deepEqual(q('get t count'), [200, `[{"count":${rows}}]`], query);
    }
    assert.ok(met[507] > 0, `${schema}: none of them came to its end`);
  }
});

// A word weighs by a logarithm, whose last bit the platform's own rounds
// otherwise on Linux and macOS than in the module: a server gave the three
// rows' two 0.47000363 each, and of the ten put `river stones` first, whose
// score was the other's there and is an ulp behind it here.
test("a match's scores to the last digit, and the row they put first", { skip }, async () => {
  const p = await pair();
  const ten = ['river stones', 'rivers stone', ...Array(3).fill(['river other', 'stone other']).flat(), 'stones other', 'stones other'];
  for (const [query, params] of [
    ['create collection three (t text @text)'],
    ['insert three [{t: "fox"}, {t: "fox"}, {t: "den"}]'],
    ['create collection ten (t text @text)'],
    ['insert ten $1', JSON.stringify([ten.map((t) => ({ t }))])],
  ]) {
    assert.equal((await p.q(query, params)).status, 200, query);
  }
  assert.equal((await p.q('get three select id match t "fox"')).text, '[{"id":1,"_score":0.4700037},{"id":2,"_score":0.4700037}]');
  assert.equal((await p.q('get ten select t match t "river stone" fuzzy limit 1')).text, '[{"t":"rivers stone","_score":1.6110363}]');
  p.stop();
});

test("a schema compared as the server's follow compares it", { skip }, async () => {
  const p = await pair();
  try {
    for (const s of SCHEMA) await p.q(s);
    const described = p.db.describe();
    const docs = described.collections.find((c) => c.name === 'docs');
    const changed = structuredClone(docs);
    changed.fields.find((f) => f.name === 'lang').index = { kind: 'sorted' };
    changed.fields.push({ name: 'extra', type: 'float' });
    const plain = structuredClone(docs);
    delete plain.fields.find((f) => f.name === 'email').also;
    for (const description of [
      described,
      { format: 1, collections: [] },
      { format: 1, collections: [docs] },
      { format: 1, collections: [changed] },
      { format: 1, collections: [plain] },
      { format: 1, collections: [{ ...docs, name: 'others' }] },
      { format: 1, collections: [{ ...docs, fields: docs.fields.slice(1) }] },
      { format: 1, fennecql: 'create collection docs (title text)' },
      { format: 1, fennecql: SCHEMA.join(';') },
      { format: 1, collections: [docs], migrations: [{ id: 'one', fennecql: 'del docs where id = 1' }] },
      { format: 1, fennecql: 'gett' },
      { format: 9, collections: [] },
      {},
      [],
      'nope',
      '',
      '{"format":1,"collections":[],"collections":[]}',
      `{"format":1,"collections":[{"name":"docs","fields":[{"name":"n","type":"int","index":{"kind":"nope"}}]}]}`,
      `{"format":1,"collections":[{"name":"_mine","fields":[]}]}`,
      // What no text may declare, none may describe; and an index of other settings than the one that stands.
      ...['"kind":"text","prefix":2', '"kind":"text","b":4', '"kind":"text","prefix":6', '"kind":"text"', '"kind":"hash"'].map((index) => `{"format":1,"collections":[{"name":"docs","fields":[{"name":"title","type":"text","required":true,"index":{${index}}}]}]}`),
      '{"format":1,"collections":[{"name":"","fields":[]}]}',
      { format: 1, fennecql: "create collection docs (title text required @text(b=4))" },
      { format: 1, fennecql: 'create collection docs (title text required @text(prefix=3))' },
    ]) {
      const body = typeof description === 'string' ? description : JSON.stringify(description);
      const res = await fetch(`${p.server.url}/_schema/plan?mode=follow`, { method: 'POST', headers: { authorization: `Bearer ${TOKEN}` }, body });
      const want = await res.json();
      let got;
      try {
        got = p.db.checkSchema(description, 'follow');
      } catch (e) {
        got = { error: e.message };
      }
      assert.deepEqual(got, want, body);
    }
  } finally {
    p.stop();
  }
});

// What the lists above do not think of: statements put together at random
// over one schema, alone, in batches and under keys, both databases going
// through the same writes. A failure names its seed, which runs it again
// (`SEED=7 node --test parity.test.js`); `ROUNDS` runs more of them.
test('statements put together at random', { skip }, async (t) => {
  const seed = Number(process.env.SEED ?? 1);
  let x = seed;
  const below = (n) => {
    x = (Math.imul(x ^ (x >>> 15), 0x2c1b3c6d) + 0x9e3779b9) >>> 0;
    return ((x ^ (x >>> 13)) >>> 0) % n;
  };
  const one = (...of) => of[below(of.length)];
  const some = (f, n = 3) => Array.from({ length: 1 + below(n) }, f);
  const p = await pair();
  const int = () => one('0', '1', '2', '3', '5', '7', '-1', '9007199254740993', '-9223372036854775808', '16777217');
  const float = () => one('0.1', '1.0', '2.5', '-0.0', '1e21', '3');
  const word = () => one('"red"', '"green fox"', '"blue"', '"é ünï"', '""', '"it\'s"', 'null');
  const json = () => one('null', '5', '[1, 2.50, 16777217]', '[[0.1, 1]]', '{"k": [1.0, 2], "n": null}', '"text"', 'true');
  const ints = () => one('[]', '[1, 2]', '[9007199254740993]');
  const values = { a: int, b: int, c: word, d: float, e: json, f: word, g: ints, u: () => String(below(60)), nope: int };
  const value = (f) => values[f]();
  const field = () => one('a', 'b', 'c', 'd', 'e', 'f', 'g', 'u', 'a', 'b', 'c', 'e.k', 'nope');
  const plain = () => one('a', 'b', 'c', 'd', 'u');
  // A value written in the text, or handed in a parameter.
  const bound = (params, v) => (below(2) && !/^[[{]/.test(v) ? v : `$${params.push(v)}`);
  // A field's own value, and now and then another's, which an order refuses.
  const beside = (f) => value(below(12) ? f : one('a', 'c', 'd', 'e'));
  const condition = (params) => {
    const f = one('a', 'b', 'c', 'd', 'u', 'a', 'b', 'nope');
    return one(
      () => `${f} ${one('=', '!=', '<', '<=', '>', '>=')} ${bound(params, beside(f))}`,
      () => `${f} in $${params.push(`[${some(() => value(f)).join(', ')}]`)}`,
      () => `${f} ${one('=', '!=')} null`,
      () => `e.k = ${one('1', 'null')}`,
      () => `id in (get s select r where x > ${below(5)})`,
      () => `c ~ ${one('"r"', '"é"')}`,
      () => `not (${f} = ${bound(params, value(f))})`,
      () => `id ${one('>', '>=', '<')} ${bound(params, String(below(40)))}`,
    )();
  };
  const where = (params, always) => (always || below(3) ? ` where ${some(() => condition(params)).join(one(' and ', ' or '))}` : '');
  const fields = () => [...new Set(some(() => one('a', 'b', 'c', 'd', 'e', 'f', 'g', 'u'), 5))];
  const doc = () => `{${fields().map((f) => `"${f}": ${value(f)}`).join(', ')}}`;
  const returning = () => one('', '', ' returning *', ' returning id, a, d', ' returning id, e.k');
  const guard = () => one('', '', '', ` require ${below(4)}`, ` require ${below(4)} else 'no "luck"'`);
  const page = () => one('', ' order b desc, id', ' order id', ' order c, id', ' order nope', ' order a + b, id') + one('', ' limit 3', ' limit 5 offset 2', ' limit 0');
  const made = () => {
    const params = [];
    const query = one(
      () => `get r${one('', '', ` select ${some(field).join(', ')}`, ' select id, a + 1 as n, upper(c) as c, d * 2 as dd')}${where(params)}${page()}${one('', '', ' facet a', ' facet c, a top 2')}`,
      () => `get r select ${plain()}, count(*), ${one('sum', 'min', 'max', 'avg')}(${one('a', 'b', 'd')}) as v${where(params)} group ${one('a', 'c', 'b')}${one('', ' order v', ' having count(*) > 1')}`,
      () => `get r select a, count(*) as n, sum(b) as v, first(c by b) as c${where(params)} group a order a`,
      () => `get r${where(params)} count`,
      () => `get r select id, a${where(params)} order id limit 6 lookup s on r${one('', ' required')}${one('', ' select x', ' select x order x desc limit 1', ' select count(*) as n')}`,
      () => `get r select id, a match f ${bound(params, one('"fox"', '"green"'))} limit 3`,
      () => `explain get r${where(params)}${page()}`,
      () => `insert r $${params.push(one(doc(), `[${some(doc).join(', ')}]`))}${one('', '', ' if absent')}${returning()}`,
      () => `put r $${params.push(doc())}${returning()}`,
      () => `insert s {r: ${1 + below(20)}, x: ${below(9)}}${returning()}`,
      () => `set r {${plain()}: ${bound(params, one(int(), word(), float()))}, b: b + 1}${where(params, true)}${one('', ' order id limit 2')}${returning()}${guard()}`,
      () => `del r${where(params, true)}${one('', ' order id limit 1', ' order b, id limit 2')}${returning()}${guard()}`,
    )();
    // One of them left out now and then, or one more than the text names.
    const given = below(25) ? params : one(params.slice(1), [...params, '1']);
    return [query, given.length || below(2) ? `[${given.join(', ')}]` : undefined];
  };
  const statuses = new Map();
  const note = (a) => statuses.set(a.status, (statuses.get(a.status) ?? 0) + 1);
  try {
    await p.q('create collection r (a int @hash, b int @sorted, c text, d float, e json, f text @text, g [int], u int @unique)');
    await p.q('create collection s (r int @hash, x int)');
    for (let i = 0; i < 12; i++) await p.q('insert r $1', `[${doc()}]`);
    for (let i = 0; i < Number(process.env.ROUNDS ?? 400); i++) {
      const key = below(4) ? undefined : `k${below(12)}`;
      if (below(4)) note(await p.q(...made(), { key }));
      else note(await p.batch(some(made, 5), { key }));
    }
    note(await p.q('get r order id'));
    t.diagnostic(`seed ${seed}: ${[...statuses].map(([s, n]) => `${n} of ${s}`).join(', ')}`);
    assert.ok(statuses.get(200) > 100);
  } catch (e) {
    e.message = `seed ${seed}: ${e.message}`;
    throw e;
  } finally {
    p.stop();
  }
});
