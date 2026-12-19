// The page in real Chrome (puppeteer-core), set by CHROME_PATH as the
// other examples' Chrome runs are; without it these are skipped. One
// cluster, one page server and one browser for the file; each test a match
// of its own and a browser context a person, so each has its own cookie and
// IndexedDB. No bellhouse runs: a test rings each bell itself, and a round
// lasts ten minutes unless it does. Every wait is for an event on the page
// or the server, bounded so a failure ends.
import assert from 'node:assert/strict';
import { Buffer } from 'node:buffer';
import { randomUUID } from 'node:crypto';
import { readdirSync, readFileSync, realpathSync } from 'node:fs';
import { open as openFile, readdir } from 'node:fs/promises';
import type { Server } from 'node:http';
import { createServer as tcpServer, connect as tcpConnect, type Server as TcpServer, type Socket } from 'node:net';
import { dirname, join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import type { Browser, BrowserContext, Page } from 'puppeteer-core';
import { connect } from '@fennecdb/web/client';
import { clientLacks, wickfenServer } from '../src/server.ts';
import { placed, settle } from '../src/settle.ts';
import { harness, ROUTER, type Harness, type MadeTest, type MatchSpec } from './harness.ts';

const CHROME = process.env.CHROME_PATH;

/**
 * Chrome's own files read once before it first starts (web/browser/run.mjs's
 * `warm`, docs/design/conventions.md#browsers): started cold, it faults its
 * binary in a page at a time, and a fresh runner's disk has spent 5 to 20 s
 * of the 30 a launch waits. A directory that is not Chrome's own (a wrapper
 * script's) holds no `.pak` and is passed over; an `.app` is read whole.
 */
async function warm(executable: string): Promise<void> {
  const real = realpathSync(executable);
  const app = /^(.*?\.app)\//.exec(real);
  const root = app ? app[1] : dirname(real);
  if (!app && !readdirSync(root).some((n) => n.endsWith('.pak'))) return;
  const buf = Buffer.allocUnsafe(1 << 20);
  const walk = async (dir: string): Promise<void> => {
    for (const e of await readdir(dir, { withFileTypes: true })) {
      const path = join(dir, e.name);
      if (e.isDirectory()) await walk(path);
      if (!e.isFile()) continue;
      const f = await openFile(path).catch(() => null);
      if (!f) continue;
      try {
        while ((await f.read(buf, 0, buf.length, null)).bytesRead > 0);
      } finally {
        await f.close();
      }
    }
  };
  await walk(root);
}

/**
 * The page's network, between Chrome and the page server: `cut()` drops
 * every connection and refuses the next, as a train's tunnel would.
 * Chrome's own offline mode is no stand-in here: a page being reloaded
 * leaves DevTools' reach before it is gone, is told it is online again, and
 * sends what it held -- a request no DevTools listener sees.
 */
class Network {
  down = false;
  #server: TcpServer | null = null;
  #open = new Set<Socket>();
  async start(port: number): Promise<number> {
    this.#server = tcpServer((c) => {
      if (this.down) return c.destroy();
      const u = tcpConnect(port, '127.0.0.1');
      for (const s of [c, u]) {
        this.#open.add(s);
        s.on('close', () => this.#open.delete(s));
        s.on('error', () => {});
      }
      c.pipe(u).pipe(c);
      c.on('close', () => u.destroy());
      u.on('close', () => c.destroy());
    });
    await new Promise<void>((r) => this.#server!.listen(0, '127.0.0.1', r));
    return (this.#server.address() as { port: number }).port;
  }
  cut() {
    this.down = true;
    for (const s of this.#open) s.destroy();
  }
  async stop() {
    this.cut();
    await new Promise((r) => this.#server?.close(r) ?? r(null));
  }
}

let h: Harness;
let server: Server;
const net = new Network();
let app: string;
let browser: Browser;
const said: string[] = [];

before(async () => {
  if (!CHROME) return;
  // Region east too: a spectator's page stands there (`?near=east`).
  h = await harness({ east: true });
  server = wickfenServer({ router: h.router, east: h.cluster.eastUrl, routerToken: ROUTER, tokens: h.cluster.tokens, len: 600_000, gatherMs: 0 });
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  app = `http://127.0.0.1:${await net.start((server.address() as { port: number }).port)}`;
  await warm(CHROME);
  const { default: puppeteer } = await import('puppeteer-core');
  browser = await puppeteer.launch({ executablePath: CHROME, headless: true, args: ['--no-sandbox'], defaultViewport: { width: 1280, height: 900 } });
});

after(async () => {
  await browser?.close();
  await net.stop();
  if (server) {
    server.closeAllConnections();
    await new Promise((r) => server.close(r));
  }
  await h?.stop();
  if (said.length) console.log(said.join('\n'));
});

/** Polls the server until `pred` holds: bounded, so a failure ends. */
async function until(pred: () => Promise<boolean>, what: string, ms = 15_000): Promise<void> {
  const end = Date.now() + ms;
  while (!(await pred())) {
    if (Date.now() > end) throw new Error(`waited ${ms} ms for ${what}`);
    await new Promise((r) => setTimeout(r, 50));
  }
}

interface Person {
  ctx: BrowserContext;
  sub: string;
}

/** A guest with a session of their own, in a browser context of their own. */
async function person(name: string): Promise<Person> {
  const ctx = await browser.createBrowserContext();
  const page = await ctx.newPage();
  await page.goto(`${app}/`, { waitUntil: 'domcontentloaded' });
  const g = await page.evaluate(async (n: string) => {
    const r = await fetch('/api/session', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ name: n }) });
    return r.json();
  }, name);
  await page.close();
  return { ctx, sub: g.sub };
}

/** A duel with `sub` in the first seat and `k2` in the other, seated as the gate seats one, in its first round. */
async function seat(sub: string, spec: MatchSpec = {}): Promise<MadeTest> {
  const m = await h.match({ keepers: [sub, 'k2'], ...spec });
  await h.op('lobby').run("insert tickets {player: $1, name: 'P', mode: 'duel', state: 'joined', match: $2, at: now()}", [sub, m.name]);
  await h.op(m.name).call('bell');
  return m;
}

/** The bell that ends the round in play, rung as a bellhouse's held call would once the server's clock reached it. */
async function ring(m: MadeTest) {
  await h.op(m.name).run("set match {ends_at: now()} where phase = 'play'");
  await h.op(m.name).call('bell');
}

const orders = (m: MadeTest, keeper: string) => h.op(m.name).rows('get orders select key, round where keeper = $1', [keeper]);

/**
 * IndexedDB's writes the page has open, counted: the replica stores its
 * queue after a write, in the background, and a test reloads once nothing
 * is left to store.
 */
function watchIdb() {
  const g = globalThis as any;
  g.idbOpen = 0;
  g.idbDone = 0;
  const tx = IDBDatabase.prototype.transaction;
  IDBDatabase.prototype.transaction = function (this: IDBDatabase, ...args: any[]) {
    const t = (tx as any).apply(this, args);
    if (args[1] === 'readwrite') {
      g.idbOpen++;
      let ended = false;
      const end = () => {
        if (ended) return;
        ended = true;
        g.idbOpen--;
        g.idbDone++;
      };
      for (const k of ['complete', 'abort', 'error']) t.addEventListener(k, end);
    }
    return t;
  } as any;
}

interface Seen {
  url: string;
  method: string;
  body: string;
  status?: number;
}

/** A page and every request it made, each finished one with its status. */
interface Tab {
  page: Page;
  asked: Seen[];
  answered: Seen[];
}

/** `#play=<match>` open in a new tab of `p`'s browser: the page a keeper reloads or opens again. */
async function tab(p: Person, m: MadeTest): Promise<Tab> {
  const page = await p.ctx.newPage();
  const t: Tab = { page, asked: [], answered: [] };
  const seen = (r: { url(): string; method(): string; postData(): string | undefined }) => ({ url: r.url(), method: r.method(), body: r.postData() ?? '' });
  page.on('request', (r) => t.asked.push(seen(r)));
  page.on('requestfinished', (r) => t.answered.push({ ...seen(r), status: r.response()?.status() }));
  page.on('pageerror', (e) => said.push(`${p.sub} pageerror: ${(e as Error).message}`));
  // tsx names the functions it compiles with a helper of its own, which a
  // function sent into the page would call: there it names nothing.
  await page.evaluateOnNewDocument('globalThis.__name = (f) => f;');
  await page.evaluateOnNewDocument(watchIdb);
  await page.goto(`${app}/#play=${m.name}`, { waitUntil: 'domcontentloaded' });
  await ready(page);
  return t;
}

/** The match drawn, and unless `reach` is false, a hex this keeper may kindle among it. */
const ready = (page: Page, reach = true) =>
  page.waitForFunction((r: boolean) => (globalThis as any).wickfen?.replica && document.querySelector(r ? '#board .hex.reach' : '#board .hex'), { timeout: 30_000, polling: 50 }, reach);

/** Waits until the page shows `what`; past 15 s fails naming it and what the page shows instead. */
async function shows(page: Page, what: string, fn: (...a: any[]) => unknown, ...args: unknown[]): Promise<void> {
  try {
    await page.waitForFunction(fn, { timeout: what.startsWith('the match') ? 30_000 : 15_000, polling: 50 }, ...args);
  } catch (e) {
    const now = await page
      .evaluate(() => ({
        round: document.getElementById('round')?.textContent,
        pill: document.getElementById('pill')?.textContent,
        keepers: document.getElementById('keepers')?.textContent,
        trails: document.querySelectorAll('#board .trail').length,
        status: (globalThis as any).wickfen?.replica?.status(),
      }))
      .catch((err) => String(err));
    throw new Error(`${what}: ${(e as Error).message}; the page shows ${JSON.stringify(now)}`);
  }
}

const pill = (page: Page, text: string) => shows(page, `the pill reading '${text}'`, (t: string) => document.getElementById('pill')?.textContent === t, text);

/**
 * A hex in reach clicked in one turn of the page's own, as M9 clicks one
 * (scripts/budget.ts): `page.click` finds its node and clicks it in later
 * turns, and a live callback's `render()` may have replaced it by then.
 */
async function clickReach(page: Page): Promise<void> {
  const found = await page.evaluate(() => {
    const el = document.querySelector('#board .hex.reach');
    el?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    return !!el;
  });
  assert.ok(found, 'a hex in reach');
}

/** This keeper's order of round 1 as the page holds it: drawn before the server answers. */
async function kindle(page: Page, sub: string): Promise<{ key: string; dst: number }> {
  await clickReach(page);
  const h2 = await page.waitForFunction(
    (s: string) => (globalThis as any).wickfen.orders.find((o: any) => o.keeper === s && o.round === 1),
    { timeout: 15_000, polling: 50 },
    sub,
  );
  const o = (await h2.jsonValue()) as { key: string; dst: number };
  assert.ok(o.key, 'the order has its key before it is sent');
  return o;
}

/** Once the page wrote to IndexedDB since `done` and has nothing left open there, after one of its own ticks (the pill, every 500 ms). */
async function stored(page: Page, done: number) {
  await page.evaluate(() => new Promise<void>((r) => new MutationObserver((_, o) => (o.disconnect(), r())).observe(document.getElementById('pill')!, { childList: true, characterData: true, subtree: true })));
  await page.waitForFunction((d: number) => (globalThis as any).idbDone > d && (globalThis as any).idbOpen === 0, { timeout: 15_000, polling: 50 }, done);
}

/** The keys the page's store holds under `prefix`: the image and its chunks. */
const keysUnder = (page: Page, prefix: string) =>
  page.evaluate(async (pre: string) => {
    const db = await new Promise<IDBDatabase>((res, rej) => {
      const r = indexedDB.open('fennecdb');
      r.onsuccess = () => res(r.result);
      r.onerror = () => rej(r.error);
    });
    try {
      if (!db.objectStoreNames.contains('images')) return 0;
      const keys = await new Promise<IDBValidKey[]>((res, rej) => {
        const r = db.transaction('images').objectStore('images').getAllKeys();
        r.onsuccess = () => res(r.result);
        r.onerror = () => rej(r.error);
      });
      return keys.filter((k) => String(k).startsWith(pre)).length;
    } finally {
      db.close();
    }
  }, prefix);

// Without Chrome too: every run of the page is held to this first
// (`wickfenServer`, M9's `chromeAt`), and a page that imports what its
// client lacks loads nothing and says so only in its console.
test('the client the page is served exports every name the page imports from it', async () => {
  assert.deepEqual(await clientLacks(), [], 'this checkout\'s page and the client installed beside it');
  const page = "import { sync, unpersist, nothing } from '/vendor/fennec/fennec.js';\nimport { connect as open } from '/vendor/fennec/client.js';\n";
  assert.deepEqual(await clientLacks(page), ['nothing (fennec.js)'], 'a name no module of the client exports');
  assert.deepEqual(await clientLacks("import { a, b } from '/vendor/fennec/gone.js';\n"), ['a (gone.js)', 'b (gone.js)'], 'a file the client does not ship');
});

// F12: the client makes `Fennec-After` and `Fennec-History` of `{ after }`,
// so no request of the game's sets either itself, and no code the README
// shows does: a reader copies that (its result screen's read still set them
// after the page had stopped). The page's server only passes them on.
test('no source of the game and no code its README shows sets a position header by hand', () => {
  const root = join(import.meta.dirname, '..');
  const files = ['README.md', ...['public', 'src', 'scripts', 'test'].flatMap((d) => readdirSync(join(root, d)).filter((n) => /\.(ts|js|html)$/.test(n)).map((n) => `${d}/${n}`))];
  const hand = /['"]fennec-(?:after|history)['"]\s*:|\.(?:set|append)\(\s*['"]fennec-(?:after|history)['"]/i;
  const found = files.flatMap((f) => readFileSync(join(root, f), 'utf8').split('\n').flatMap((line, i) => (hand.test(line) ? [`${f}:${i + 1}: ${line.trim()}`] : [])));
  assert.ok(files.length > 30, `${files.length} files read`);
  assert.deepEqual(found, [], 'a position header set by hand');
});

describe('browsers', { skip: CHROME ? false : 'CHROME_PATH names no Chrome' }, () => {
  test('an order given offline survives a reload: the page opened again sends it under its key, once', async () => {
    const P = await person('Ada');
    const m = await seat(P.sub);
    const A = await tab(P, m);
    net.cut();
    const done = await A.page.evaluate(() => (globalThis as any).idbDone);
    const mine = await kindle(A.page, P.sub);
    await pill(A.page, 'offline · 1 waiting');
    await stored(A.page, done);
    assert.deepEqual(await orders(m, P.sub), [], 'nothing reached the server offline');
    const at = A.page.url();
    assert.match(at, /#play=m-/);
    // Offline the reload finds no page (it is served `no-cache`): the old
    // page and its queue are gone before the network comes back.
    const reloaded = await A.page.reload({ waitUntil: 'domcontentloaded' }).then(
      () => 'loaded',
      (e: Error) => e.message,
    );
    assert.equal(A.page.url(), 'chrome-error://chromewebdata/', `no page offline: ${reloaded}`);
    assert.deepEqual(await orders(m, P.sub), [], 'nothing reached the server across the reload');
    net.down = false;
    await A.page.goto(at, { waitUntil: 'domcontentloaded' });
    // Round 1's order is in, from the store: no hex is in reach.
    await ready(A.page, false);
    await until(async () => (await orders(m, P.sub)).length > 0, 'the order landed');
    await A.page.evaluate(() => (globalThis as any).wickfen.replica.pushed());
    assert.deepEqual(await orders(m, P.sub), [{ key: mine.key, round: 1 }], 'one order, the one given offline, under its key');
    const sends = A.answered.filter((s) => s.method === 'POST' && s.body.includes(mine.key));
    assert.deepEqual(sends.map((s) => s.status), [200], 'sent once, by the page opened again');
    await P.ctx.close();
  });

  test('two tabs of one keeper: one leads and holds the streams; an order from the other lands once', async () => {
    const P = await person('Bo');
    const m = await seat(P.sub);
    const A = await tab(P, m);
    await A.page.waitForFunction(() => (globalThis as any).wickfen.replica.status()[0].leader === true, { timeout: 15_000, polling: 50 });
    // B is opened second and shown; A goes behind it.
    const B = await tab(P, m);
    const leads = await Promise.all([A, B].map((t) => t.page.evaluate(() => (globalThis as any).wickfen.replica.status().map((s: any) => s.leader))));
    assert.deepEqual(leads, [[true, true, true, true], [false, false, false, false]], 'the first tab leads every shape; the second none');
    const streams = (t: Tab) => t.asked.filter((s) => s.url.includes('/changes')).length;
    assert.equal(streams(A), 4, 'the leader holds one stream a shape');
    assert.equal(streams(B), 0, 'the follower opened none');
    const mine = await kindle(B.page, P.sub);
    await until(async () => (await orders(m, P.sub)).length > 0, "the follower's order landed");
    await B.page.evaluate(() => (globalThis as any).wickfen.replica.pushed());
    assert.deepEqual(await orders(m, P.sub), [{ key: mine.key, round: 1 }]);
    // The leader is told of it by its stream, and draws it as its own.
    await A.page.waitForFunction((k: string) => (globalThis as any).wickfen.orders.some((o: any) => o.key === k), { timeout: 15_000, polling: 50 }, mine.key);
    assert.equal(streams(B), 0, 'and still none');
    await P.ctx.close();
  });

  test('the connection pill: online, then offline with the order waiting, then online with it landed', async () => {
    const P = await person('Cy');
    const m = await seat(P.sub);
    const A = await tab(P, m);
    await pill(A.page, 'online');
    await A.page.setOfflineMode(true);
    const mine = await kindle(A.page, P.sub);
    await pill(A.page, 'offline · 1 waiting');
    assert.equal(await A.page.$eval('#pill', (el) => (el as HTMLElement).dataset.state), 'offline');
    assert.deepEqual(await orders(m, P.sub), []);
    await A.page.setOfflineMode(false);
    await pill(A.page, 'online');
    await A.page.evaluate(() => (globalThis as any).wickfen.replica.pushed());
    assert.deepEqual(await orders(m, P.sub), [{ key: mine.key, round: 1 }]);
    await P.ctx.close();
  });

  test('a match over and left keeps nothing in the browser: its store is deleted (unpersist)', async () => {
    const P = await person('Dee');
    const m = await seat(P.sub, { last: 1 });
    const A = await tab(P, m);
    const key = `wickfen:${P.sub}:${m.name}`;
    const done = await A.page.evaluate(() => (globalThis as any).idbDone);
    await kindle(A.page, P.sub);
    await A.page.evaluate(() => (globalThis as any).wickfen.replica.pushed());
    await stored(A.page, done);
    const before = await keysUnder(A.page, key);
    assert.ok(before >= 1, `the match is stored under its key while it is played (${before})`);
    await ring(m);
    await A.page.waitForSelector('#result:not([hidden])', { timeout: 15_000 });
    await A.page.click('#again');
    await A.page.waitForSelector('#lobby:not([hidden])', { timeout: 15_000 });
    assert.equal(await keysUnder(A.page, key), 0, 'nothing under the key once the match was left');
    assert.doesNotMatch(A.page.url(), /#play=/, 'and a reload opens the lobby');
    await P.ctx.close();
  });

  test("the result screen reads the season after the settle's position the match row names (`{ after }`), and shows the player's points", async () => {
    const P = await person('Ash');
    const m = await seat(P.sub, { last: 1, listed: true });
    const A = await tab(P, m);
    const lobbyReads: Record<string, string>[] = [];
    A.page.on('request', (r) => r.url().endsWith('/t/lobby/query') && lobbyReads.push(r.headers()));
    await kindle(A.page, P.sub);
    await ring(m);
    await A.page.waitForSelector('#result:not([hidden])', { timeout: 15_000 });
    // The settle as a bellhouse makes it: the lobby's batch under its key,
    // and the position its answer named written into the match row.
    const keepers = (await h.op(m.name).rows('get keepers select sub, name order seat')) as { sub: string; name: string }[];
    const [row] = (await h.op(m.name).rows('get match select ends_at')) as { ends_at: string }[];
    const rows = placed('duel', keepers, (await h.op(m.name).call('standings')).rows as { owner: string; score: number }[]);
    const s = await settle(connect(`${h.router}/t/lobby`, { token: h.cluster.tokens.settle() }), m.name, row.ends_at.slice(0, 7), rows);
    assert.equal(s.already, false, 'the settle landed now');
    assert.equal(typeof s.position.history, 'string', "the settle's answer names the history its change is of");
    await h.op(m.name).run("set match {settled_seq: $1, settled_history: $2} where phase = 'over'", [s.position.seq, s.position.history]);
    const mine = rows.find((r) => r.keeper === P.sub)!;
    const points = `+${mine.points} ${mine.points === 1 ? 'point' : 'points'} this season`;
    await shows(A.page, `'${points}'`, (t: string) => document.getElementById('points')?.textContent === t && !document.getElementById('points')!.hidden, points);
    await shows(A.page, 'the season with this player in it', () => !!document.querySelector('#season-board:not([hidden]) li.me'));
    // Each read was sent after the settle's position, as the client makes
    // it of `{ after }`: its change and its history, marked for a replica.
    assert.equal(lobbyReads.length, 2, 'the points and the leaderboard');
    for (const hd of lobbyReads) {
      assert.equal(hd['fennec-after'], String(s.position.seq));
      assert.equal(hd['fennec-history'], s.position.history ?? undefined);
      assert.equal(hd['fennec-read'], 'replica');
    }
    await P.ctx.close();
  });

  test("a spectator's page from east: who ordered at once, where only once the bell has rung, each read near and none drawn from before its bell", async () => {
    const m = await h.match({ listed: true });
    await h.op(m.name).call('bell');
    const ctx = await browser.createBrowserContext();
    const S = await ctx.newPage();
    S.on('pageerror', (e) => said.push(`spectator pageerror: ${(e as Error).message}`));
    const streams: string[] = [];
    // Each POST to the match's tenant: its route, and whether it was marked for the replica in east.
    const tenant = `/east/t/${m.name}/`;
    const reads: { route: string; near: boolean }[] = [];
    // The last batch's answer, and one to give the next batch sent near, as
    // a replica from before the bell would answer it.
    let last = '';
    let answered = 0;
    let stale: string | null = null;
    await S.setRequestInterception(true);
    S.on('request', (r) => {
      const path = new URL(r.url()).pathname;
      if (path.endsWith('/changes')) streams.push(path.split('/')[4]);
      const near = r.headers()['fennec-read'] === 'replica';
      if (r.method() === 'POST' && path.startsWith(tenant)) reads.push({ route: path.slice(tenant.length), near });
      if (stale !== null && near && path.endsWith('/batch')) {
        const body = stale;
        stale = null;
        return void r.respond({ status: 200, contentType: 'application/json', body });
      }
      void r.continue();
    });
    S.on('response', async (res) => {
      if (res.request().method() !== 'POST' || !res.url().endsWith('/batch')) return;
      // The test closes the page with the next bell's batch possibly in
      // flight: its body is gone then (TargetCloseError, Network.
      // getResponseBody), and that rejection, unhandled in this listener,
      // failed the file after every test passed (CI on #920, 19 Dec).
      // Nothing waits on an answer read after the end, so it is let go.
      try {
        last = await res.text();
      } catch {
        return;
      }
      answered++;
    });
    await S.goto(`${app}/?near=east#watch=${m.name}`, { waitUntil: 'domcontentloaded' });
    await shows(S, 'the match in round 1', () => document.getElementById('round')?.textContent === 'Round 1 of 16' && document.querySelector('#board .hex'));
    assert.equal(await S.$eval('#watching', (el) => el.textContent), 'watching from east');
    assert.equal(await S.$$eval('#board .hex.reach', (els) => els.length), 0, 'a spectator kindles nothing');
    const [k1] = m.keepers;
    const src = m.fen.starts[0];
    await h.as(m.name, h.cluster.tokens.keeper(k1, 'K1', m.name, 600)).run('insert orders {key: $1, keeper: $2, round: 1, src: $3, dst: $4}', [
      randomUUID(),
      k1,
      src,
      m.fen.links.find(([a]) => a === src)![1],
    ]);
    // The mark beside K1's name: that they ordered, told to every stream.
    await shows(S, "K1's mark", () => [...document.querySelectorAll('#keepers .ready')].some((el) => el.textContent === '✦'));
    assert.equal(await S.$$eval('#board .trail', (els) => els.length), 0, 'where they ordered is drawn nowhere before the bell');
    await ring(m);
    await shows(S, 'round 2', () => document.getElementById('round')?.textContent === 'Round 2 of 16');
    await shows(S, "round 1's one order drawn", () => document.querySelectorAll('#board .trail').length === 1);
    assert.match(await S.$eval('#watching', (el) => el.textContent ?? ''), /^watching from east · \d+ ms behind$/);
    // From east every read is marked for the match's replica there: the
    // live runs and the batch each bell wakes.
    assert.ok(reads.filter((r) => r.route === 'batch').length >= 2, `a batch at the first draw and at the bell: ${JSON.stringify(reads)}`);
    assert.deepEqual(reads.filter((r) => !r.near), [], 'every read sent near');
    // A replica from before the bell: the next bell's batch answered with
    // round 2's snapshot, taken after a write that woke the page once.
    const before = answered;
    await h.op(m.name).run("set match {ends_at: now()} where phase = 'play'");
    await until(async () => answered > before, "the page's batch after the write");
    stale = last;
    const k = reads.length;
    await h.op(m.name).call('bell');
    await shows(S, 'round 3, though the batch sent near was answered from before its bell', () => document.getElementById('round')?.textContent === 'Round 3 of 16');
    assert.equal(stale, null, 'the batch sent near was given the snapshot from before the bell');
    assert.deepEqual(
      reads.slice(k).filter((r) => r.route === 'batch').map((r) => (r.near ? 'near' : 'home')),
      ['near', 'home'],
      'read again at home, once',
    );
    // Over HTTP/1.1 the origin's six connections: two held by streams, four left for reads and writes.
    assert.deepEqual(streams.sort(), ['keepers', 'match'], 'two streams, the match and the keepers');
    await ctx.close();
  });
});
