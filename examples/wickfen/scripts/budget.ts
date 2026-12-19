// M9, the page's connection budget (`npm run bench`, WICKFEN_BENCH_ONLY=M9):
// in Chrome, an order's stall -- Resource Timing's `requestStart` minus its
// `startTime`, the time the request waited for a connection -- with one
// match open (four streams) and with a second match in another tab of the
// same browser (eight streams, one origin): over HTTP/1.1 straight to the
// page's server, then through an HTTP/2 front (`node:http2` with a
// certificate made for the run) before it, which exists in this bench alone.
// CHROME_PATH names the browser (Chrome's own place on a Mac otherwise),
// found before a run measures anything (`chromeAt`).
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { Agent, request, type Server } from 'node:http';
import { createSecureServer, type Http2SecureServer } from 'node:http2';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import puppeteer, { type Browser, type BrowserContext, type Page } from 'puppeteer-core';
import { pageServable, wickfenServer } from '../src/server.ts';
import { ROUTER, type Harness, type MadeTest } from '../test/harness.ts';

type Row = Record<string, string | number>;

const HOP = new Set(['connection', 'keep-alive', 'transfer-encoding', 'upgrade', 'proxy-connection', 'http2-settings', 'te', 'host']);

/** An HTTP/2 front before the page's server at `port`: every request passed on as it came, a stream's answer streamed back. */
async function h2Front(port: number, dir: string): Promise<{ server: Http2SecureServer; origin: string }> {
  const key = join(dir, 'key.pem');
  const cert = join(dir, 'cert.pem');
  execFileSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', key, '-out', cert, '-days', '1', '-subj', '/CN=127.0.0.1', '-addext', 'subjectAltName=IP:127.0.0.1'], { stdio: 'ignore' });
  const agent = new Agent({ keepAlive: true, maxSockets: 256 });
  const server = createSecureServer({ key: readFileSync(key), cert: readFileSync(cert) }, (req, res) => {
    const headers: Record<string, string | string[]> = {};
    for (const [k, v] of Object.entries(req.headers)) if (!k.startsWith(':') && !HOP.has(k) && v !== undefined) headers[k] = v;
    // The page's server checks a write's Origin against the Host it was sent to.
    headers.host = String(req.headers[':authority']);
    const up = request({ host: '127.0.0.1', port, method: req.method, path: req.url, headers, agent }, (answer) => {
      const out: Record<string, string | string[]> = {};
      for (const [k, v] of Object.entries(answer.headers)) if (!HOP.has(k) && v !== undefined) out[k] = v;
      res.writeHead(answer.statusCode ?? 502, out);
      answer.pipe(res);
      res.on('close', () => answer.complete || up.destroy());
    });
    up.on('error', () => res.destroy());
    req.pipe(up);
  });
  await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
  return { server, origin: `https://127.0.0.1:${(server.address() as { port: number }).port}` };
}

/** In the page: each order's `fetch` noted with the moment it was called, to find its Resource Timing entry by. */
function noteOrders() {
  const g = globalThis as any;
  g.m9 = [];
  performance.setResourceTimingBufferSize(100_000);
  const real = g.fetch;
  g.fetch = function (input: any, init?: any) {
    const p = real.call(this, input, init);
    if (typeof init?.body === 'string' && init.body.includes('insert orders')) {
      const note = { url: new URL(typeof input === 'string' ? input : input.url, location.href).href, t0: performance.now(), done: false };
      g.m9.push(note);
      p.then(
        (res: Response) => res.clone().arrayBuffer().finally(() => (note.done = true)),
        () => (note.done = true),
      );
    }
    return p;
  };
}

interface Stall {
  ms: number;
  protocol: string;
}

/** The `i`th order's stall, once its answer and its Resource Timing entry are in. */
async function stallOf(page: Page, i: number): Promise<Stall> {
  const h = await page.waitForFunction(
    (n: number) => {
      const note = (globalThis as any).m9[n];
      if (!note?.done) return null;
      const all = performance.getEntriesByName(note.url) as PerformanceResourceTiming[];
      const e = all.filter((x) => x.responseEnd > 0).sort((a, b) => Math.abs(a.startTime - note.t0) - Math.abs(b.startTime - note.t0))[0];
      return e && Math.abs(e.startTime - note.t0) < 50 ? { ms: e.requestStart - e.startTime, protocol: e.nextHopProtocol } : null;
    },
    { timeout: 120_000, polling: 20 },
    i,
  );
  return (await h.jsonValue()) as Stall;
}

/**
 * A hex in reach clicked in one turn of the page's own: `render()` draws the
 * board anew at each live callback, and `page.click` finds its node, then
 * scrolls to it and clicks in later turns, by which the node may be one
 * replaced -- "Node is either not clickable or not an Element", in 4 smoke
 * runs of M9 in 6 on a loaded machine.
 */
async function clickReach(page: Page): Promise<void> {
  const found = await page.evaluate(() => {
    const el = document.querySelector('#board .hex.reach');
    el?.dispatchEvent(new MouseEvent('click', { bubbles: true }));
    return !!el;
  });
  if (!found) throw new Error('no hex in reach');
}

/** What `p` says that a failed wait names: its uncaught errors and every answer it was refused. */
function heard(p: Page): string[] {
  const said: string[] = [];
  p.on('pageerror', (e) => said.push(`pageerror: ${(e as Error).message}`));
  p.on('response', (r) => r.status() >= 400 && said.push(`${r.status()} ${r.request().method()} ${r.url()}`));
  return said;
}

const pct = (xs: number[], p: number) => {
  const s = [...xs].sort((a, b) => a - b);
  return Math.round(s[Math.min(s.length - 1, Math.floor((p / 100) * s.length))] * 100) / 100;
};

/**
 * The Chrome M9 runs in, asked for before anything is measured: found only
 * at M9, a whole run measured M1-M14 under `--sync 250` for minutes, then
 * stopped there with nothing written. The client the page would be served
 * is held to the page here too (`pageServable`).
 */
export function chromeAt(): string {
  pageServable();
  const chrome = process.env.CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
  if (!existsSync(chrome)) throw new Error(`M9: no Chrome at ${chrome}: CHROME_PATH names it, or WICKFEN_BENCH_ONLY leaves M9 out`);
  return chrome;
}

export async function m9(h: Harness, o: { smoke: boolean; chrome: string }): Promise<Row[]> {
  const { chrome } = o;
  const n = o.smoke ? 3 : 30;
  // How long an order held back is waited for before the other tab is closed.
  const cap = o.smoke ? 3000 : 10_000;
  const dir = mkdtempSync(join(tmpdir(), 'wickfen-m9-'));
  const app: Server = wickfenServer({ router: h.router, routerToken: ROUTER, tokens: h.cluster.tokens, len: 3_600_000, gatherMs: 0 });
  await new Promise<void>((r) => app.listen(0, '127.0.0.1', r));
  const port = (app.address() as { port: number }).port;
  const front = await h2Front(port, dir);
  // The certificate is the run's own: Chrome is told to take it, in this bench alone.
  const browser: Browser = await puppeteer.launch({ executablePath: chrome, headless: true, args: ['--no-sandbox', '--ignore-certificate-errors'] });
  const rows: Row[] = [];
  try {
    for (const origin of [`http://127.0.0.1:${port}`, front.origin]) {
      for (const tabs of [1, 2]) rows.push(await run(h, browser, origin, tabs, n, cap));
    }
  } finally {
    await browser.close();
    app.closeAllConnections();
    await new Promise((r) => app.close(r));
    front.server.close();
    rmSync(dir, { recursive: true, force: true });
  }
  return rows;
}

/** `n` orders from one tab, with `tabs - 1` other matches open beside it in the same browser. */
async function run(h: Harness, browser: Browser, origin: string, tabs: number, n: number, cap: number): Promise<Row> {
  // A browser context of its own: its own connections, cookie and IndexedDB.
  const ctx: BrowserContext = await browser.createBrowserContext();
  try {
    const first = await ctx.newPage();
    await first.goto(`${origin}/`, { waitUntil: 'domcontentloaded' });
    const { sub } = await first.evaluate(async () => (await fetch('/api/session', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ name: 'Bench' }) })).json());
    await first.close();
    const play = async (): Promise<MadeTest> => {
      const m = await h.match({ keepers: [sub, 'k2'], len: 3_600_000, gatherMs: 0, last: 100 });
      await h.op(m.name).run("set match {phase: 'play', round: 1, ends_at: now() + 3600000} where phase = 'gather'");
      return m;
    };
    const m = await play();
    // A guest holds one ticket: it names the match a tab is opened on, as the
    // page asks for its keeper's token there (`/api/token`).
    const seat = async (name: string) => {
      await h.op('lobby').run('del tickets where player = $1', [sub]);
      await h.op('lobby').run("insert tickets {player: $1, name: 'Bench', mode: 'duel', state: 'joined', match: $2, at: now()}", [sub, name]);
    };
    await seat(m.name);
    const A = await ctx.newPage();
    await A.evaluateOnNewDocument('globalThis.__name = (f) => f;');
    await A.evaluateOnNewDocument(noteOrders);
    const said = heard(A);
    await A.goto(`${origin}/#play=${m.name}`, { waitUntil: 'domcontentloaded' });
    await A.waitForFunction(() => document.querySelector('#board .hex.reach'), { timeout: 30_000, polling: 50 }).catch((e: Error) => {
      throw new Error(`M9: no hex in reach on the first tab: ${e.message}; the page said: ${said.join('; ') || 'nothing'}`);
    });
    const others: MadeTest[] = [];
    for (let i = 1; i < tabs; i++) others.push(await play());
    let open: Page[] = [];
    const openOthers = async () => {
      for (const o of others) {
        await seat(o.name);
        const B = await ctx.newPage();
        const streams = new Promise<void>((r) => {
          let k = 0;
          B.on('request', (q) => q.url().includes('/changes') && ++k === 4 && r());
        });
        await B.goto(`${origin}/#play=${o.name}`, { waitUntil: 'domcontentloaded' });
        await streams; // asked for, if not yet given a connection
        open.push(B);
      }
    };
    const stalls: number[] = [];
    const protocols = new Set<string>();
    let held = 0;
    for (let i = 0; i < n; i++) {
      if (!open.length) await openOthers();
      await A.bringToFront();
      await clickReach(A);
      const answered = await A.waitForFunction((k: number) => (globalThis as any).m9[k]?.done, { timeout: cap, polling: 20 }, i).then(
        () => true,
        () => false,
      );
      if (!answered) {
        // Held for want of a connection: the other tabs go, and with them their streams.
        held++;
        for (const B of open) await B.close();
        open = [];
      }
      const s = await stallOf(A, i);
      stalls.push(s.ms);
      protocols.add(s.protocol);
      await h.op(m.name).run("set match {round: round + 1, ends_at: now() + 3600000} where phase = 'play'");
      await A.waitForFunction((r: number) => (globalThis as any).wickfen.match[0]?.round === r && document.querySelector('#board .hex.reach'), { timeout: 30_000, polling: 20 }, i + 2);
    }
    for (const B of open) await B.close();
    return {
      protocol: [...protocols].join(' '),
      tabs,
      streams: 4 * tabs,
      n: stalls.length,
      'stall p50': pct(stalls, 50),
      'stall p99': pct(stalls, 99),
      'stall max': pct(stalls, 100),
      [`held past ${cap / 1000} s, until the other tab closed`]: `${held} of ${n}`,
    };
  } finally {
    await ctx.close();
  }
}
