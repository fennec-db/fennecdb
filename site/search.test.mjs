// The site's search finds what a reader would look for, first.
//
//   node --test site/search.test.mjs
//
// `build.py` runs it on the image it has just written (FENNEC_SEARCH_INDEX)
// and fails the build when a query does not put its page first; run alone,
// it takes the image site/dist serves, gzipped. The queries go through
// `search`, the function the dialog calls, over the image the page loads.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { gunzipSync } from 'node:zlib';
import { Fennec } from '../web/fennec.js';
import { search, grouped } from './search-query.js';
import { asker } from './search-meaning.js';
import { fixtureVector } from './search-fixture.mjs';

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
/** An image: the one build.py names, or the one site/dist serves. */
const imageOf = (env, stem) => (process.env[env] ? readFileSync(process.env[env]) : (() => {
  const name = readdirSync(here('./dist/')).find((n) => new RegExp(`^${stem}\\.[0-9a-f]+\\.fennec\\.gz$`).test(n));
  if (!name) throw new Error('no search index in site/dist: run python3 site/build.py');
  return gunzipSync(readFileSync(here(`./dist/${name}`)));
})());

const module = readFileSync(process.env.FENNEC_WASM ?? here('../web/fennec.wasm'));
const db = await Fennec.open(module);
db.load(imageOf('FENNEC_SEARCH_INDEX', 'search'));
// The image the page loads once the search by meaning answers: the same
// sections, each with its vector.
const dbv = await Fennec.open(module);
dbv.load(imageOf('FENNEC_SEARCH_VECTORS', 'search-vectors'));

const first = (q, section) => search(db, q, section).hits[0]?.url;

test('the index holds every page', () => {
  const n = db.run('get docs count').rows[0].count;
  assert.ok(n > 100, `only ${n} sections`);
  const pages = new Set(db.run('get docs select url limit 10000').rows.map((r) => r.url.split('#')[0]));
  for (const p of ['', 'playground', 'docs/', 'docs/fennecql', 'docs/fennecql-reading', 'docs/fennecql-writing',
    'docs/fennecql-schema', 'docs/fennecql-indexes', 'docs/fennecql-lookup', 'docs/fennecql-aggregates',
    'docs/fennecql-search', 'docs/fennecql-vector', 'docs/server', 'docs/redis', 'docs/benchmarks', 'docs/vs-sqlite']) {
    assert.ok(pages.has(p), `no section of ${JSON.stringify(p)}`);
  }
  // docs/sharding was one page and is a tutorial and seven others now.
  for (const p of ['sharding', 'sharding-tenants', 'sharding-failover', 'sharding-regions', 'sharding-entry',
    'sharding-read-replicas', 'sharding-reference', 'sharding-design']) {
    assert.ok(pages.has(`docs/${p}`), `no section of docs/${p}`);
  }
  // docs/benchmarks and docs/http were a page each: an overview, or the way
  // in, and the pages their sections went to.
  for (const p of ['benchmarks-ycsb', 'benchmarks-requests', 'benchmarks-text', 'benchmarks-vector',
    'benchmarks-size', 'http', 'http-reference', 'http-access']) {
    assert.ok(pages.has(`docs/${p}`), `no section of docs/${p}`);
  }
  // docs/quickstart held three first runs and every way to install: the
  // server's path is what it is now, the other two paths have a page each,
  // and so has every way to install.
  for (const p of ['quickstart', 'quickstart-browser', 'shell', 'install']) {
    assert.ok(pages.has(`docs/${p}`), `no section of docs/${p}`);
  }
});

test('a known query finds its page first', () => {
  assert.equal(first('compact'), 'docs/server#compaction');
  assert.match(first('insert if absent'), /^docs\/(redis|fennecql(-writing)?)(#|$)/);
  assert.equal(first('facet'), 'docs/fennecql-search#facets');
  assert.equal(first('highlight snippet'), 'docs/fennecql-search#highlights');
  assert.match(first('replica failover'), /^docs\/(replication|sharding(-failover)?)(#|$)/);
  // What the Quickstart held before it was split.
  assert.equal(first('homebrew'), 'docs/install#homebrew');
  assert.equal(first('install script'), 'docs/install#install-script');
  assert.equal(first('vite'), 'docs/quickstart-browser');
});

test('a word being typed finds the words it begins', () => {
  assert.equal(first('compa'), 'docs/server#compaction');
});

test('a word half typed, mistyped or written as the docs write it finds its page', () => {
  // The words alone, as the dialog asks one or two words. The page a reader
  // means is on the first screen of three; the prefixes the index holds make
  // every one of these a match (`replic` shares `repli` with `replication`,
  // `compacton` shares `compact` with `compaction`).
  for (const [q, page] of [
    ['replic', /^docs\/replication/], ['compac', /^docs\/server#compaction$/], ['idempot', /^docs\/http#idempotency$/],
    ['highl', /^docs\/fennecql-search#highlights$/], ['quicks', /^docs\/quickstart/], ['subscr', /^docs\/(javascript#subscribe|http-reference#subscriptions)$/],
    ['vecto', /^docs\/fennecql-vector/], ['embedd', /^docs\/embedding/], ['aggreg', /^docs\/fennecql-aggregates/],
    ['colla', /^docs\/fennecql-schema#collation$/], ['grafa', /^docs\/(grafana|monitoring)/], ['stud', /^docs\/studio/],
    ['mobi', /^docs\/mobile/], ['looku', /^docs\/fennecql-lookup/], ['failov', /^docs\/(sharding-failover|replication)/],
    ['compacton', /^docs\/server#compaction$/], ['replicaton', /^docs\/replication/], ['idempotncy', /^docs\/http#idempotency$/],
    ['failovr', /^docs\/(sharding-failover|replication)/], ['quickstrat', /^docs\/quickstart/],
    ['highlite', /^docs\/fennecql-search#highlights$/], ['colation', /^docs\/fennecql-schema#collation$/],
    ['aggregats', /^docs\/fennecql-aggregates/],
    ['--auto-compact', /^docs\/server#(compaction|flags)$/], ['prefix_min', /^docs\/(fennecql-indexes#indexes|javascript#schema)$/],
    ['Idempotency-Key', /^docs\/http#idempotency$/], ['nocase', /^docs\/fennecql-schema#nocase$/],
    ['upsert', /^docs\/(fennecql-writing|sql)/], ['rerank', /^docs\/fennecql-search/],
    // Turkish for replication, five letters of it the same.
    ['replikasyon', /^docs\/replication/],
  ]) {
    const at = search(db, q).hits.findIndex((h) => page.test(h.url)) + 1;
    assert.ok(at >= 1 && at <= 3, `${q}: the page at ${at}, within 3 wanted`);
  }
});

test('Turkish and other scripts: İ and ı fold, and a run of Han is searched', () => {
  // A Turkish keyboard capitalises i as İ and writes ı for a dotless i.
  assert.equal(first('COMPACTİON'), 'docs/server#compaction');
  assert.equal(first('compactıon'), 'docs/server#compaction');
  assert.ok(search(db, '東京').hits.length > 0, 'no section holds 東京');
  assert.ok(search(db, 'kitapların').hits.length > 0, 'no section holds kitapların');
});

test('a section narrows the list, and the counts stay those of every group', () => {
  const all = search(db, 'replica');
  const operate = search(db, 'replica', 'Operate');
  assert.ok(operate.hits.length > 0);
  assert.ok(operate.hits.every((h) => h.section === 'Operate'));
  assert.deepEqual(operate.facets, all.facets);
  const counted = all.facets.find((f) => f.value === 'Operate').count;
  assert.ok(counted >= operate.hits.length);
});

test('marks fall on the words, and a snippet is text', () => {
  const [h] = search(db, 'compaction').hits;
  assert.deepEqual(h.headingMarks.map(([a, b]) => h.heading.slice(a, b).toLowerCase()), ['compaction']);
  assert.ok(h.snippet.marks.length > 0);
  for (const [a, b] of h.snippet.marks) assert.match(h.snippet.text.slice(a, b), /^compact/i);
});

test('nothing to match is no results, not an error', () => {
  for (const q of ['', '   ', '?!', '"', '$1', 'get docs; drop collection docs']) {
    assert.doesNotThrow(() => search(db, q));
  }
  assert.ok(db.run('get docs count').rows[0].count > 0);
});

test('hits are grouped by page, the best page first', () => {
  const { hits } = search(db, 'replication');
  const groups = grouped(hits);
  assert.equal(groups.flatMap((g) => g.hits).length, hits.length);
  assert.equal(groups[0].hits[0], hits[0]);
  assert.ok(hits.length <= 10);
});

/* ---------------------------------------------------------- by meaning */

/** Where the first hit for `url` stands, from 1, or 0: words, then meaning. */
function standing(q, url) {
  const at = (hits) => hits.findIndex((h) => h.url === url || h.url.startsWith(url + '#')) + 1;
  const v = fixtureVector(q);
  assert.ok(v, `the fixture holds no vector for ${JSON.stringify(q)}`);
  return [at(search(db, q).hits), at(search(dbv, q, null, 10, v).hits)];
}

test('the vector image holds every section, and the cache\'s vectors reach it', () => {
  // A section new since the cache was committed, built where nothing could
  // embed it, has none, and is found by its words. How many have none is
  // how long ago the cache was committed, not anything this code does: a
  // pull request's CI has no credentials to embed with, so a share held
  // here would fail every docs change once enough of them had piled up --
  // the build prints the count instead. What is held is that the cache's
  // vectors reach the image at all (a model or a width that no longer
  // matches the cache's would leave none).
  const n = db.run('get docs count').rows[0].count;
  assert.equal(dbv.run('get docs count').rows[0].count, n);
  assert.ok(dbv.run('get docs where embed is null count').rows[0].count < n);
});

test('a question the words miss finds its page by its meaning', () => {
  // Each: the words leave the page off the ten shown, the meaning puts it there.
  for (const [q, url, within, chance] of [
    // Second since 2b1d8a34: the home page's opening now says what this
    // asks -- one database for the page, the phone and the server, a copy
    // on the device that works offline -- and stands first; mobile's own
    // section is the next.
    ['keep data on a phone', 'docs/mobile', 2],
    // Neither Turkish question holds a word of the docs. The words found
    // only prefixes (`telefonda` reaches `tell`, `veri` `version`, `durdurmak`
    // `durable`) and do not vote beside the meaning (`holdsWord`), so a page
    // stands where the vectors alone put it, and no prose of the docs moves
    // it. They once did vote, and the bounds rested on that chance: mobile
    // was 3rd, then 4th, as docs gained or lost a `tell`; compaction was 2nd
    // by `durable`, and is 7th by its meaning, behind sections on memory,
    // limits and containers. With every section's vector as the deploy
    // embeds it, it stood 12th, behind those and the five sections of
    // docs/files, which keeps the bytes of uploads out of the file. Its
    // section, as embedded (the first 2000 characters), told how a file is
    // compacted and not that this keeps it from growing; it says so now and
    // is 1st. Its bound stays wide, since a deploy embeds the pages added
    // since the cache was committed and CI holds no vector for them. A bound
    // is otherwise the committed vectors' rank and one more, for the sections
    // whose text changed since: CI holds the vector of an earlier text.
    //
    // What is held of the words for these two is that they do not vote
    // (`by`), not that their list of chance misses the page: a `tell` or a
    // `verify` added to the page itself puts it in that list, and the answer
    // stays where the meaning put it (the test after the next).
    ['telefonda veri saklamak', 'docs/mobile', 2, true], // 1st
    ['dosyanın büyümesini durdurmak', 'docs/server#compaction', 8, true], // 1st
  ]) {
    const [words, meaning] = standing(q, url);
    if (chance) {
      assert.equal(search(dbv, q, null, 10, fixtureVector(q)).by, 'meaning', `${q}: the words voted`);
    } else {
      assert.ok(words === 0, `${q}: the words alone found ${url} at ${words}`);
    }
    assert.ok(meaning >= 1 && meaning <= within, `${q}: ${url} at ${meaning} by meaning, within ${within} wanted`);
  }
});

test('the words vote beside the meaning only when a hit holds a word of the question', () => {
  // Who ranks, not the order: any vector will do for it.
  const v = fixtureVector('keep data on a phone');
  for (const [q, by] of [
    ['keep data on a phone', 'words and meaning'],
    ['how do I stop my file from growing', 'words and meaning'],
    // Five letters of `replica`, which is what an inflected word shares.
    ['replikasyon nasıl çalışır', 'words and meaning'],
    ['postgres tablomu nasıl aktarırım', 'words and meaning'],
    // Three or four letters shared with `tell`, `telemetry`, `version`.
    ['telefonda veri saklamak', 'meaning'],
    ['verileri telefonda nasıl saklarım', 'meaning'],
    // `ne` is no word that counts, though the docs hold a `ne`.
    ['dosya sürekli büyüyor ne yapmalıyım', 'meaning'],
    ['как хранить данные на телефоне', 'meaning'],
    // English words the docs do not hold, sharing four letters with some
    // they do (`telemetry`, `version`): the same chance, in the docs' own
    // language.
    ['telepathy versatile', 'meaning'],
    ['sürüm doğrulaması nasıl yapılır', 'meaning'],
    // A word of the docs misspelled or half typed meets it by the letters
    // they share, and that hit is a right one: its mark shares most of the
    // word (`replication` and `replicaton` seven letters), so the words vote
    // though the rest of the question is Turkish or nothing the docs say.
    ['compacton nasıl yapılır', 'words and meaning'],
    ['idempotncy anahtarı nedir', 'words and meaning'],
    ['replicaton failovr', 'words and meaning'],
    // A run of Han is indexed in grams: not judged, and voting as it did.
    ['手机上如何存储数据', 'words and meaning'],
  ]) {
    assert.equal(search(dbv, q, null, 10, v).by, by, q);
    // The group chosen does not change who ranks.
    assert.equal(search(dbv, q, 'Clients', 10, v).by, by, `${q} under Clients`);
  }
  assert.equal(search(dbv, 'compact').by, 'words');
  assert.equal(search(dbv, '').by, 'words');
});

test('a question with no word of the docs is ranked by its meaning alone, whatever the docs spell', async () => {
  const q = 'telefonda veri saklamak';
  const v = fixtureVector(q);
  const found = search(dbv, q, null, 10, v);
  assert.equal(found.by, 'meaning');
  const meaning = dbv.run('get docs select id near embed $1 limit 10', [Float32Array.from(v)]).rows.map((r) => r.id);
  assert.deepEqual(found.hits.map((h) => h.id), meaning);
  for (const h of found.hits) {
    assert.ok(h.byMeaning);
    assert.deepEqual(h.snippet.marks, []);
  }
  // What a docs change adds without meaning to: words that share three or
  // four letters with the question's. The pages stand where they stood.
  const copy = await Fennec.open(module);
  copy.load(imageOf('FENNEC_SEARCH_VECTORS', 'search-vectors'));
  const rows = copy.run('get docs select id, body limit 10000').rows;
  for (const r of rows.filter((_, i) => i % 3 === 0)) {
    copy.run('set docs {body: $1} where id = $2', [`${r.body} tell tells telling telephone version verify verified very`, r.id]);
  }
  assert.equal(search(copy, q, null, 10, v).by, 'meaning');
  assert.deepEqual(search(copy, q, null, 10, v).hits.map((h) => h.url), found.hits.map((h) => h.url));
  // A word of the question itself, whole, and the words vote again.
  copy.run('set docs {body: $1} where id = $2', [`${rows[0].body} veri`, rows[0].id]);
  assert.equal(search(copy, q, null, 10, v).by, 'words and meaning');
});

/** Words that share three or four letters with a Turkish question's, and no
 *  more: `tell`, `telephone` for `telefonda`; `version`, `verify` for `veri`;
 *  `durable` for `durdurmak`. What a docs change adds without meaning to. */
const CHANCE = ' tell tells telling telephone version verify verified very durable durability';

test('chance words in the answer\'s own sections do not move a question with no word of the docs', async () => {
  // The words' list for such a question is prefixes of three or four
  // letters, so a docs change can put the page that answers it there, saying
  // nothing of the question. Added here to the answer's own sections, a
  // round at a time until the words alone find it -- so the test does
  // exercise what it holds, whatever the docs say now -- and the question is
  // still ranked by its meaning, hit for hit, as it was. A round weighs less
  // in a long section: server#compaction, some 1 600 words against 460 on
  // average, took 21 in November 2026, so the bound stands well above that.
  for (const [q, page] of [
    ['telefonda veri saklamak', 'docs/mobile'],
    ['dosyanın büyümesini durdurmak', 'docs/server#compaction'],
  ]) {
    const v = fixtureVector(q);
    const before = search(dbv, q, null, 10, v);
    assert.equal(before.by, 'meaning', q);
    const copy = await Fennec.open(module);
    copy.load(imageOf('FENNEC_SEARCH_VECTORS', 'search-vectors'));
    const own = copy.run('get docs select id, url, body limit 10000').rows
      .filter((r) => r.url === page || r.url.startsWith(`${page}#`));
    assert.ok(own.length > 0, `no section of ${page}`);
    const found = () => search(copy, q).hits.some((h) => h.url === page || h.url.startsWith(`${page}#`));
    let rounds = 0;
    for (; rounds < 60 && !found(); rounds++) {
      for (const r of own) {
        r.body += CHANCE;
        copy.run('set docs {body: $1} where id = $2', [r.body, r.id]);
      }
    }
    assert.ok(found(), `${q}: ${rounds} rounds of chance words did not put ${page} among the words' ten`);
    const after = search(copy, q, null, 10, v);
    assert.equal(after.by, 'meaning', `${q}: the words voted once ${page} held chance words`);
    assert.deepEqual(after.hits.map((h) => h.url), before.hits.map((h) => h.url), q);
  }
});

test('a misspelled word of the docs still counts beside the meaning', () => {
  // Two words misspelled: the words find replication and failover by the
  // letters they share, the vector is that of a question about failing over
  // to a replica, and the pages both lists agree on stand first.
  const q = 'replicaton failovr';
  const found = search(dbv, q, null, 10, fixtureVector('replica failover'));
  assert.equal(found.by, 'words and meaning');
  const at = found.hits.findIndex((h) => /^docs\/(sharding-failover|replication)/.test(h.url)) + 1;
  assert.ok(at >= 1 && at <= 3, `${q}: the page at ${at}, within 3 wanted`);
  // Words only, as the dialog asks two words: the same pages, first.
  assert.match(search(db, q).hits[0].url, /^docs\/(sharding-failover|replication)/);
});

/** Whether a section is in the vector image with its vector. */
const embedded = (url) => dbv.run('get docs where url = $1 count', [url]).rows[0].count > 0
  && dbv.run('get docs where url = $1 and embed is null count', [url]).rows[0].count === 0;

/** The sections a move left without a vector until the deploy embeds them
 *  and the cache is committed: held to the list the words give them while
 *  they have none, and to their own bound once they do. Any other section
 *  that loses its vector fails the test. Emptied by that commit. */
const UNTIL_EMBEDDED = new Set(['docs/fennecql-schema#collation']);

test('what the words found, the meaning keeps', () => {
  for (const [q, url, within] of [
    // The words left the compaction section off the list until it told of
    // a file compacted before it outgrows the page cache, "a growing file"
    // among its words; they find it 7th now, and the meaning first.
    ['how do I stop my file from growing', 'docs/server#compaction', 3],
    ['count things atomically', 'docs/redis', 5],
    ['what happens to writes when the primary dies', 'docs/replication', 3],
    ['stop a retried request from writing twice', 'docs/http#idempotency', 1],
    // The cloud page's recipe for a server whose disk resets runs it in
    // Docker in a dozen commands: its words put it first, and the meaning
    // second. The server's own section, long past its commands, is fourth
    // by its words and first by meaning, so the two lists' ranks put it
    // second.
    ['run it in docker', 'docs/server#containers', 2],
    // Collation moved to a page of another title (docs/fennecql held it),
    // so its text, and the vector the cache holds by that text, changed:
    // until a deploy embeds it and the cache is committed it has none, and
    // the words alone put it 8th. With its vector it is first.
    ['sort names the way Turkish does', 'docs/fennecql-schema#collation', 1],
    // A section is embedded by its first 2000 characters. docs/sync's on
    // refusals opened with a table of statuses and told of the offline queue
    // past them, so it stood 5th, behind a job queue's; it opens with the
    // replica working offline now.
    ['work offline and catch up later', 'docs/sync', 1],
  ]) {
    const [, meaning] = standing(q, url);
    const bound = UNTIL_EMBEDDED.has(url) && !embedded(url) ? 10 : within;
    assert.ok(meaning >= 1 && meaning <= bound, `${q}: ${url} at ${meaning} by meaning, within ${bound} wanted`);
  }
});

test('a section found by meaning alone is shown with its opening, nothing marked', () => {
  // Words that match nothing, and a phone's question's vector.
  const { hits } = search(dbv, 'qqzxv', null, 10, fixtureVector('keep data on a phone'));
  assert.ok(hits.length > 0);
  assert.equal(hits[0].page, 'docs/mobile');
  for (const h of hits) {
    assert.ok(h.byMeaning);
    assert.deepEqual(h.snippet.marks, []);
    assert.ok(h.snippet.text.length > 0);
  }
});

test('the endpoint absent, refusing, slow or wrong: the words alone, and asked no more than it should be', async () => {
  const answer = (status, body, headers = {}) => async () => new Response(JSON.stringify(body), { status, headers });
  const Q = 'how do I stop my file from growing';
  const v = fixtureVector(Q);
  // A word or two is looked up by the words, and the endpoint not asked.
  let calls = 0;
  let ask = asker({ fetch: async () => { calls++; return answer(200, { vector: v })(); } });
  assert.equal(await ask('compact'), null);
  assert.equal(await ask('replica failover'), null);
  assert.equal(calls, 0);
  // Absent (a local server, or off): null, and never asked again.
  ask = asker({ fetch: async (...a) => { calls++; return answer(404, { error: 'off' })(...a); } });
  assert.equal(await ask(Q), null);
  assert.equal(await ask('keep data on a phone'), null);
  assert.equal(calls, 1);
  // A budget spent: null, and not asked again until the time it gave.
  let now = 0;
  calls = 0;
  ask = asker({ now: () => now, fetch: async (...a) => { calls++; return answer(429, { error: 'budget' }, { 'retry-after': '120' })(...a); } });
  assert.equal(await ask(Q), null);
  assert.equal(await ask('keep data on a phone'), null);
  now = 121_000;
  assert.equal(await ask('keep data on a phone'), null);
  assert.equal(calls, 2);
  // Slow: given up at the timeout, null. The stand-in never answers, so
  // only the asker's own timer ends the wait; the abort is the event held.
  let aborted = null;
  ask = asker({
    timeout: 50,
    fetch: (_, init) => new Promise((_, no) => init.signal.addEventListener('abort', () => {
      aborted = init.signal.reason?.name;
      no(init.signal.reason);
    })),
  });
  assert.equal(await ask(Q), null);
  assert.equal(aborted, 'TimeoutError');
  // No network, a 503, a vector of the wrong width: null.
  for (const f of [async () => { throw new TypeError('offline'); }, answer(503, {}), answer(200, { vector: [1, 2, 3] }), answer(200, { nope: 1 })]) {
    assert.equal(await asker({ fetch: f })(Q), null);
  }
  // A vector, asked once for one spelling of the query.
  calls = 0;
  ask = asker({ fetch: async (...a) => { calls++; return answer(200, { vector: v })(...a); } });
  assert.deepEqual(await ask('How do I  stop my file from growing '), v);
  assert.deepEqual(await ask(Q), v);
  assert.equal(calls, 1);
  // With no vector the search is the words' alone, hit for hit.
  assert.deepEqual(search(dbv, 'compact', null, 10, null).hits.map((h) => h.url), search(db, 'compact').hits.map((h) => h.url));
});
