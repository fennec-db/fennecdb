// `npm run shots [dir]`: screenshots of a running Rookery (`npm run dev`)
// at 1440 and 390 px wide: the room picker, the lobby, and the demo board
// with the bots at work, seen by two visitors so each shows the other's
// cursor. CHROME_PATH names the browser (Chrome's own place on a Mac
// otherwise), ROOKERY_ORIGIN the app (http://127.0.0.1:3000).
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import puppeteer, { type Page } from 'puppeteer-core';
import { DEMO_BOARD, DEMO_CODE, DEMO_ROOM } from '../src/seed.ts';

const out = process.argv[2] ?? 'data/shots';
const origin = process.env.ROOKERY_ORIGIN ?? 'http://127.0.0.1:3000';
const chrome = process.env.CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
mkdirSync(out, { recursive: true });

const browser = await puppeteer.launch({ executablePath: chrome, headless: true, args: ['--no-sandbox', '--hide-scrollbars'] });
try {
  const visitor = async (name: string, width: number): Promise<Page> => {
    const ctx = await browser.createBrowserContext();
    const page = await ctx.newPage();
    await page.setViewport({ width, height: width > 600 ? 900 : 844, deviceScaleFactor: 2 });
    await page.goto(`${origin}/`, { waitUntil: 'networkidle0' });
    const r = await page.evaluate(async (room: string, code: string, who: string) => (await fetch('/api/join', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ room, code, name: who }) })).status, DEMO_ROOM, DEMO_CODE, name);
    if (r !== 200) throw new Error(`join: ${r}: is \`npm run dev\` running at ${origin}?`);
    return page;
  };
  for (const width of [1440, 390]) {
    const a = await visitor('Wren', width);
    await a.goto(`${origin}/`, { waitUntil: 'networkidle0' });
    await a.screenshot({ path: join(out, `home-${width}.png`) });
    await a.goto(`${origin}/r/${DEMO_ROOM}`, { waitUntil: 'domcontentloaded' });
    await a.waitForSelector('.tile');
    await a.screenshot({ path: join(out, `lobby-${width}.png`) });
    const b = await visitor('Juno', width);
    // Ines, a bot, puts each newcomer on the board within two seconds.
    for (const p of [a, b]) {
      await p.goto(`${origin}/r/${DEMO_ROOM}/b/${DEMO_BOARD}`, { waitUntil: 'domcontentloaded' });
      await p.waitForSelector('.stage svg [data-key]', { timeout: 15_000 });
    }
    // Juno points at the wall, so Wren's page draws Juno's cursor.
    await b.mouse.move(width / 2, 400, { steps: 8 });
    await a.waitForFunction(() => document.querySelectorAll('.cursor').length > 1, { timeout: 15_000 });
    await a.screenshot({ path: join(out, `board-${width}.png`) });
    await a.browserContext().close();
    await b.browserContext().close();
  }
  console.log(`wrote ${out}/{home,lobby,board}-{1440,390}.png`);
} finally {
  await browser.close();
}
