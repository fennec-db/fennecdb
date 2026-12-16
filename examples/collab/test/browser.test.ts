// The board in real Chrome (puppeteer-core), set by CHROME_PATH as the
// shop's and the studio's Chrome runs are; without it these are skipped.
// One cluster and one browser for the file; each test a board of its own
// and a browser context per person, so each has its own cookie, storage,
// service worker and six connections.
//
// The page reaches the router through a relay (test/proxy.ts): it loses an
// answer, keeps a request back, and counts the streams open, by path --
// the router has no gauge of a tenant's streams. Every wait is for an
// event on the page, the relay or the server, bounded so a failure ends.
import assert from 'node:assert/strict';
import { Buffer } from 'node:buffer';
import { readdirSync, realpathSync } from 'node:fs';
import { open as openFile, readdir } from 'node:fs/promises';
import { dirname, join } from 'node:path';
import { after, afterEach, before, describe, test } from 'node:test';
import type { Browser, BrowserContext, Page } from 'puppeteer-core';
import { board as newBoard, item, room, start, until, type Env, type Room } from './harness.ts';
import { Relay, type Seen } from './proxy.ts';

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

let env: Env;
let relay: Relay;
let browser: Browser;
let R: Room;
const contexts: BrowserContext[] = [];
const said: string[] = [];

before(async () => {
  if (!CHROME) return;
  env = await start({ front: async (router) => (relay = await new Relay(router).start()).url });
  R = await room(env, 'wall');
  await warm(CHROME);
  const { default: puppeteer } = await import('puppeteer-core');
  // Wide enough that a card dragged across stays clear of the rail and the lab drawer.
  browser = await puppeteer.launch({ executablePath: CHROME, headless: true, args: ['--no-sandbox'], defaultViewport: { width: 1440, height: 900 } });
});

after(async () => {
  await browser?.close();
  await relay?.stop();
  await env?.stop();
});

/** Each test's people let go of at its end, so the next test's streams are counted alone. */
async function done() {
  for (const c of contexts.splice(0)) await c.close().catch(() => {});
}

afterEach(async () => {
  if (!CHROME) return;
  await done();
  relay.down = false;
  for (const e of ['request', 'answer', 'stream closed']) relay.removeAllListeners(e);
});

interface Person {
  ctx: BrowserContext;
  sub: string;
}

/** Someone who joined the room in a browser of their own, and is on board `b`. */
async function person(b: string, name: string, role = 'editor'): Promise<Person> {
  const ctx = await browser.createBrowserContext();
  contexts.push(ctx);
  const page = await ctx.newPage();
  await page.goto(`${env.app}/`, { waitUntil: 'domcontentloaded' });
  const seat = await page.evaluate(async (slug: string, who: string) => {
    const r = await fetch('/api/join', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ room: slug, code: 'test-code-123', name: who }) });
    return r.json();
  }, R.slug, name);
  await page.close();
  const a = await R.call(R.tok('lead'), 'add_member', { board: b, member: seat.sub, role });
  assert.equal(a.status, 200, a.text);
  return { ctx, sub: seat.sub };
}

/** The toasts a page shows, kept as they come. */
function watchToasts() {
  (globalThis as any).toasts = [];
  new MutationObserver((ms) => {
    for (const m of ms) for (const n of m.addedNodes) if (n instanceof HTMLElement && n.classList.contains('toast')) (globalThis as any).toasts.push(n.textContent);
  }).observe(document, { childList: true, subtree: true });
}

/**
 * IndexedDB's writes the page has open, counted: the replica stores its
 * queue after a write, in the background (README, Gaps found), and a test
 * reloads once nothing is left to store.
 */
function watchIdb() {
  const g = globalThis as any;
  g.idbOpen = 0;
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
      };
      for (const k of ['complete', 'abort', 'error']) t.addEventListener(k, end);
    }
    return t;
  } as any;
}

/** The page's own tick: the status chip is written again every second. */
const tick = (page: Page) =>
  page.evaluate(() => new Promise<void>((r) => new MutationObserver((_, o) => (o.disconnect(), r())).observe(document.querySelector('.chip')!, { childList: true, characterData: true, subtree: true })));

/**
 * The board open in a new tab of `p`'s browser, or a window of its own
 * (`window`): a tab behind another is hidden, and holds no cursor stream.
 */
async function tab(p: Person, b: string, query = 'lab', window = false): Promise<Page> {
  const page = await p.ctx.newPage(window ? { type: 'window' } : undefined);
  page.on('pageerror', (e) => said.push(`${p.sub} pageerror: ${(e as Error).message}`));
  // tsx names the functions it compiles with a helper of its own, which a
  // function sent into the page would call: there it names nothing.
  await page.evaluateOnNewDocument('globalThis.__name = (f) => f;');
  await page.evaluateOnNewDocument(watchToasts);
  await page.evaluateOnNewDocument(watchIdb);
  await page.goto(`${env.app}/r/${R.slug}/b/${b}?${query}`, { waitUntil: 'domcontentloaded' });
  await ready(page);
  return page;
}

async function ready(page: Page) {
  await page.waitForFunction(() => (globalThis as any).rookery?.db && document.querySelector('.stage svg'), { timeout: 30_000, polling: 50 });
}

/** A face-up card on `b`, written by the operator. */
async function card(b: string, extra: Record<string, unknown> = {}) {
  const c = item('lead', b, 'card', { x: 120, y: 160, w: 200, h: 120, ...extra });
  const r = await R.op('insert items $1', [c]);
  assert.equal(r.status, 200, r.text);
  return c;
}

const box = (key: string) => `[data-key="${key}"] .card-box`;

async function centre(page: Page, key: string) {
  await page.waitForSelector(box(key), { timeout: 15_000 });
  return page.$eval(box(key), (el) => {
    const r = el.getBoundingClientRect();
    return { x: r.x + r.width / 2, y: r.y + r.height / 2 };
  });
}

/** A drag of the card by (dx, dy) screen pixels; dropped unless `hold`. */
async function drag(page: Page, key: string, dx: number, dy: number, hold = false) {
  const c = await centre(page, key);
  await page.mouse.move(c.x, c.y);
  await page.mouse.down();
  await page.mouse.move(c.x + dx, c.y + dy, { steps: 4 });
  if (!hold) await page.mouse.up();
}

async function rectX(page: Page, key: string): Promise<number> {
  await page.waitForSelector(box(key), { timeout: 15_000 });
  return page.$eval(box(key), (el) => Number(el.getAttribute('x')));
}
const waitChip = (page: Page, text: string, timeout = 20_000) =>
  page.waitForFunction((t: string) => document.querySelector('.chip')?.textContent === t, { timeout, polling: 50 }, text);
const pushed = (page: Page) => page.evaluate(() => (globalThis as any).rookery.db.pushed());
const toasts = (page: Page): Promise<string[]> => page.evaluate(() => (globalThis as any).toasts);
const status = (page: Page) => page.evaluate(() => (globalThis as any).rookery.db.status()[0]);

async function lines(key: string, verb = 'moved'): Promise<any[]> {
  return R.rows('get activity select op where item = $1 and verb = $2 limit 10000', [key, verb]);
}

/** A write to the card `key`: reads go as POSTs too, the card's history among them. */
const writes = (key: string) => (s: Seen) => s.method === 'POST' && s.body.includes('"query":"set items') && s.body.includes(key);
const itemStreams = () => relay.streams((s) => s.path.includes('/items/changes'));
const cursorStreams = () => relay.streams((s) => s.path.includes('/cursors/changes'));

async function voting(b: string, dots: number) {
  assert.equal((await R.call(R.tok('lead'), 'reveal', { board: b })).status, 200);
  const v = await R.call(R.tok('lead'), 'open_vote', { board: b, dots, ends: new Date(Date.now() + 3_600_000).toISOString() });
  assert.equal(v.status, 200, v.text);
}

describe('browsers', { skip: CHROME ? false : 'CHROME_PATH names no Chrome' }, () => {
  test('1. two pages: a drag in one is drawn in the other at its live offset under the dragger\'s cursor, and the drop lands in both', async () => {
    await newBoard(R, 'b1', { editors: [], viewer: null });
    const c = await card('b1');
    const A = await tab(await person('b1', 'Ada'), 'b1');
    const B = await tab(await person('b1', 'Bo'), 'b1');
    const x0 = await rectX(B, c.key);
    await drag(A, c.key, 120, 60, true);
    const live = await A.$eval(`[data-key="${c.key}"]`, (el) => el.getAttribute('transform'));
    assert.equal(live, 'translate(120 60)');
    await B.waitForFunction(
      (k: string, t: string) => {
        const n = document.querySelector(`[data-key="${k}"]`);
        return n?.getAttribute('transform') === t && n.classList.contains('dragged') && document.querySelector('.cursor');
      },
      { timeout: 15_000, polling: 50 },
      c.key,
      live!,
    );
    await A.mouse.up();
    await B.waitForFunction((k: string, x: number) => Number(document.querySelector(`[data-key="${k}"] .card-box`)?.getAttribute('x')) === x, { timeout: 15_000, polling: 50 }, c.key, x0 + 120);
    assert.equal(await rectX(A, c.key), x0 + 120);
    await B.waitForFunction((k: string) => !document.querySelector(`[data-key="${k}"]`)?.getAttribute('transform'), { timeout: 15_000, polling: 50 }, c.key);
    const [row] = await R.rows('get items select x, y where key = $1', [c.key]);
    assert.deepEqual([row.x, row.y], [x0 + 120, 160 + 60]);
    assert.equal((await lines(c.key)).length, 1);
    await done();
  });

  test('2. offline: twenty drops wait and the chip says so; back online they land once', async () => {
    await newBoard(R, 'b2', { editors: [], viewer: null });
    const c = await card('b2');
    const A = await tab(await person('b2', 'Cy'), 'b2');
    const x0 = await rectX(A, c.key);
    await A.setOfflineMode(true);
    for (let i = 1; i <= 20; i++) {
      await drag(A, c.key, 5, 0);
      await A.waitForFunction((k: string, x: number) => Number(document.querySelector(`[data-key="${k}"] .card-box`)?.getAttribute('x')) === x, { polling: 50 }, c.key, x0 + 5 * i);
    }
    await waitChip(A, 'Offline · 20 changes waiting');
    assert.equal((await lines(c.key)).length, 0, 'nothing reached the server');
    await A.setOfflineMode(false);
    await pushed(A);
    await waitChip(A, 'Live');
    assert.equal((await lines(c.key)).length, 20, 'twenty drops, each once');
    assert.equal((await R.rows('get items select x where key = $1', [c.key]))[0].x, x0 + 100);
    await done();
  });

  test('3. a reload mid-queue with persist: the reopened page sends what was left under the same keys, each write on the server once', async () => {
    await newBoard(R, 'b3', { editors: [], viewer: null });
    const c = await card('b3');
    const A = await tab(await person('b3', 'Dee'), 'b3');
    const x0 = await rectX(A, c.key);
    const l = relay.lose(writes(c.key));
    await drag(A, c.key, 10, 0);
    const lost = await l.lost;
    for (let i = 0; i < 9; i++) await drag(A, c.key, 10, 0);
    await A.waitForFunction(() => (globalThis as any).rookery.db.status()[0].pending === 10, { timeout: 15_000, polling: 50 });
    // Mid-queue, once the queue is stored: a tick of the page's with nothing left to write to IndexedDB.
    await tick(A);
    await A.waitForFunction(() => (globalThis as any).idbOpen === 0, { timeout: 15_000, polling: 50 });
    const answers: { key: string; status: number; replayed: boolean }[] = [];
    relay.on('answer', (s: Seen, st: number, h: Record<string, string>) => {
      if (writes(c.key)(s)) answers.push({ key: String(s.headers['idempotency-key']), status: st, replayed: h['idempotent-replayed'] === 'true' });
    });
    await A.reload({ waitUntil: 'domcontentloaded' });
    // The old page's resend, held, was never sent: its page is gone.
    l.release();
    await ready(A);
    await pushed(A);
    await until(async () => (await lines(c.key)).length >= 10, 'ten drops landed');
    assert.equal((await lines(c.key)).length, 10, 'each drop once');
    assert.equal((await R.rows('get items select x where key = $1', [c.key]))[0].x, x0 + 100);
    const first = answers.find((a) => a.key === lost.headers['idempotency-key']);
    assert.ok(first, 'the reopened page sent the lost write under its key');
    assert.equal(first.status, 200);
    assert.equal(first.replayed, true, 'answered as the first time');
    assert.equal(answers.length, 10, 'ten writes after the reload, none minted anew');
    relay.removeAllListeners('answer');
    await done();
  });

  test('4. a reload while offline opens from the service worker\'s shell and the persisted replica, the waiting changes shown', async () => {
    await newBoard(R, 'b4', { editors: [], viewer: null });
    const c = await card('b4');
    const P = await person('b4', 'Eli');
    const A = await tab(P, 'b4');
    // The service worker active, its shell cached: the reload below is a
    // navigation it answers. (Whether it claimed this page as well races
    // with the navigation that loaded it, and is not what is tested.)
    const active = await Promise.race([
      A.evaluate(() => navigator.serviceWorker.ready.then((r) => r.active?.state ?? 'none')),
      new Promise<string>((r) => setTimeout(() => r('none in 30 s'), 30_000)),
    ]);
    assert.equal(active, 'activated');
    const x0 = await rectX(A, c.key);
    // The network goes: the service worker reaches the app no more, and
    // the page the router no more (the relay cuts every connection).
    const sw = await P.ctx.waitForTarget((t) => t.type() === 'service_worker');
    const swc = await sw.createCDPSession();
    const net = (offline: boolean) => swc.send('Network.emulateNetworkConditions', { offline, latency: 0, downloadThroughput: -1, uploadThroughput: -1 });
    await swc.send('Network.enable');
    await net(true);
    relay.down = true;
    for (let i = 1; i <= 5; i++) {
      await drag(A, c.key, 8, 0);
      await A.waitForFunction((k: string, x: number) => Number(document.querySelector(`[data-key="${k}"] .card-box`)?.getAttribute('x')) === x, { polling: 50 }, c.key, x0 + 8 * i);
    }
    await waitChip(A, 'Offline · 5 changes waiting');
    await tick(A);
    await A.waitForFunction(() => (globalThis as any).idbOpen === 0, { timeout: 15_000, polling: 50 }).catch((e) => {
      throw new Error(`IndexedDB never went quiet: ${e.message}`);
    });
    const shell = await A.reload({ waitUntil: 'domcontentloaded' });
    assert.ok(shell?.fromServiceWorker(), 'the page came from the service worker');
    await ready(A);
    await waitChip(A, 'Offline · 5 changes waiting').catch(async (e) => {
      throw new Error(`after the reload the chip says ${await A.$eval('.chip', (el) => el.textContent)}: ${e.message}`);
    });
    await A.waitForFunction((k: string, x: number) => Number(document.querySelector(`[data-key="${k}"] .card-box`)?.getAttribute('x')) === x, { timeout: 15_000, polling: 50 }, c.key, x0 + 40);
    assert.equal((await lines(c.key)).length, 0);
    await net(false);
    relay.down = false;
    await pushed(A);
    await waitChip(A, 'Live');
    assert.equal((await lines(c.key)).length, 5);
    assert.equal((await R.rows('get items select x where key = $1', [c.key]))[0].x, x0 + 40);
    await done();
  });

  test('5. three tabs: one leader holds the one items stream, the shown tab the one cursor stream; closing the leader hands the queue to the next tab, nothing lost or doubled', async () => {
    await newBoard(R, 'b5', { editors: [], viewer: null });
    const c = await card('b5');
    const P = await person('b5', 'Fay');
    const tabs = [await tab(P, 'b5'), await tab(P, 'b5'), await tab(P, 'b5')];
    await until(() => itemStreams() === 1 && cursorStreams() === 1, 'one items stream, and a cursor stream for the tab shown');
    const leads = await Promise.all(tabs.map(async (t) => (await status(t)).leader));
    assert.equal(leads.filter(Boolean).length, 1, 'one leader');
    const leader = leads.indexOf(true);
    // The tab shown drags: a tab behind draws nothing (no animation frames).
    const f = 2;
    assert.notEqual(leader, f, 'the first tab opened leads');
    const x0 = await rectX(tabs[f], c.key);
    // The follower's first drop runs on the server and its answer is lost
    // on the way to the leader; four more wait behind it. Then the leader goes.
    const l = relay.lose(writes(c.key));
    await drag(tabs[f], c.key, 10, 0);
    await l.lost;
    for (let i = 0; i < 4; i++) await drag(tabs[f], c.key, 10, 0);
    await tabs[leader].close();
    l.release();
    await until(async () => (await lines(c.key)).length >= 5, 'five drops landed through the next leader', 30_000);
    await pushed(tabs[f]);
    assert.equal((await lines(c.key)).length, 5, 'each once');
    assert.equal((await R.rows('get items select x where key = $1', [c.key]))[0].x, x0 + 50);
    await until(() => itemStreams() === 1, 'the next leader holds the one items stream');
    const after2 = await Promise.all(tabs.filter((_, i) => i !== leader).map(async (t) => (await status(t)).leader));
    assert.equal(after2.filter(Boolean).length, 1);
    await done();
  });

  test('6. the connection budget: three windows with leader: false hold six streams, and a write from the third waits until one closes; with the default it goes at once', async () => {
    await newBoard(R, 'b6', { editors: [], viewer: null });
    const c = await card('b6');
    const P = await person('b6', 'Gus');
    const wins = [await tab(P, 'b6', 'lab&leader=off', true), await tab(P, 'b6', 'lab&leader=off', true), await tab(P, 'b6', 'lab&leader=off', true)];
    await until(() => itemStreams() === 3 && cursorStreams() === 3, 'six streams, two a window');
    const order: string[] = [];
    const onAsk = (s: Seen) => writes(c.key)(s) && order.push('write sent');
    const onEnd = () => order.push('stream closed');
    relay.on('request', onAsk);
    relay.on('stream closed', onEnd);
    await drag(wins[2], c.key, 10, 0);
    await wins[2].waitForFunction(() => (globalThis as any).rookery.db.status()[0].pending === 1, { polling: 50 });
    // Held in the browser, not by the server: one of the page's own ticks
    // passes with it pending, and without the budget it would have gone.
    await wins[2].evaluate(() => new Promise<void>((r) => new MutationObserver((_, o) => (o.disconnect(), r())).observe(document.querySelector('.chip')!, { childList: true, characterData: true, subtree: true })));
    await wins[0].close();
    await until(() => order.includes('write sent'), 'the write sent once a connection was free');
    const closed = order.indexOf('stream closed');
    assert.ok(closed >= 0 && closed < order.indexOf('write sent'), `a stream closed before the write went: ${order.join(', ')}`);
    await until(async () => (await lines(c.key)).length === 1, 'the write landed');
    relay.off('stream closed', onEnd);
    relay.off('request', onAsk);
    await done();

    // The default: one items stream for the three, and the write goes at once.
    const Q = await person('b6', 'Hal');
    const tabs = [await tab(Q, 'b6', 'lab', true), await tab(Q, 'b6', 'lab', true), await tab(Q, 'b6', 'lab', true)];
    await until(() => itemStreams() === 1 && cursorStreams() === 3, 'four streams for three windows');
    await drag(tabs[2], c.key, 10, 0);
    await until(async () => (await lines(c.key)).length === 2, 'the write landed with every window still open');
    assert.equal(itemStreams() + cursorStreams(), 4);
    await done();
  });

  test('7. G14: a write from a tab that closed before its refusal is told to no tab; the next tab\'s pending store opens the merge', async () => {
    await newBoard(R, 'b7', { editors: [], viewer: null });
    const c = await card('b7', { body: 'ship the alpha build friday' });
    const P = await person('b7', 'Ivy');
    const T1 = await tab(P, 'b7', 'lab', true);
    const T2 = await tab(P, 'b7', 'lab', true);
    const leader = (await status(T1)).leader ? T1 : T2;
    const follower = leader === T1 ? T2 : T1;
    // The follower edits the card; its write is kept back at the relay.
    const held = relay.hold((s) => writes(c.key)(s) && s.body.includes('text_op'));
    const at = await centre(follower, c.key);
    await follower.mouse.click(at.x, at.y, { count: 2 });
    await follower.waitForSelector('textarea.editor');
    await follower.evaluate(() => {
      (document.querySelector('textarea.editor') as HTMLTextAreaElement).select();
    });
    await follower.keyboard.type('ship the beta build friday');
    await follower.keyboard.down('Control');
    await follower.keyboard.press('Enter');
    await follower.keyboard.up('Control');
    await held.arrived;
    // Someone else changes the same words first; then the follower's tab closes.
    const theirs = await R.q(R.tok('lead'), "set items {body: 'ship the gamma build friday', text_op: 'lead.9', text_by: 'lead'} where key = $1", [c.key]);
    assert.equal(theirs.status, 200, theirs.text);
    await follower.close();
    held.release();
    await leader.waitForSelector('.note', { timeout: 30_000 });
    const note = await leader.$eval('.note', (el) => el.textContent);
    assert.match(note!, /Yours: ship the beta build friday/);
    assert.match(note!, /Theirs: ship the gamma build friday/);
    const told = await toasts(leader);
    assert.ok(!told.some((t) => t.startsWith('Refused')), `no tab was told by onRefused: ${JSON.stringify(told)}`);
    assert.equal((await R.rows('get items select body where key = $1', [c.key]))[0].body, 'ship the gamma build friday');
    await done();
  });

  test('8. a refusal toast names the server\'s reason ("no dots left"), and the dot is off the card', async () => {
    await newBoard(R, 'b8', { editors: [], viewer: null });
    const c = await card('b8');
    const P = await person('b8', 'Jo');
    // The allowances are dealt to the board's members as the vote opens.
    await voting('b8', 1);
    const A = await tab(P, 'b8');
    await A.waitForFunction(() => document.querySelector('.stepper .on')?.textContent?.startsWith('Vote'), { timeout: 15_000, polling: 50 });
    await A.keyboard.press('d');
    const at = await centre(A, c.key);
    await A.mouse.click(at.x, at.y);
    await A.waitForSelector(`[data-key="${c.key}"] [data-dot]`);
    await A.mouse.click(at.x + 30, at.y);
    await A.waitForFunction(() => (globalThis as any).toasts.some((t: string) => t.startsWith('no dots left')), { timeout: 15_000, polling: 50 });
    await pushed(A);
    await A.waitForFunction((k: string) => document.querySelectorAll(`[data-key="${k}"] [data-dot]`).length === 1, { timeout: 15_000, polling: 50 }, c.key);
    const local = await A.evaluate((k: string) => (globalThis as any).rookery.db.from('items').where('parent', k).where('kind', 'dot').count(), c.key);
    assert.equal(local, 1);
    assert.equal((await R.rows("get items where parent = $1 and kind = 'dot'", [c.key])).length, 1);
    await done();
  });
});

after(() => {
  if (said.length) console.log(said.join('\n'));
});
