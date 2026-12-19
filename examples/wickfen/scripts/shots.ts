// `npm run shots [dir]`: screenshots of a running Wickfen (`npm run dev`)
// at 1440 and 390 px wide -- the lobby, a match mid-bell, the spectator
// view and the result screen -- into data/shots/ unless a directory is
// given. A keeper named Wren queues for a duel, a bot takes the other seat,
// and Wren kindles a hex in every round; a second visitor watches the same
// match. A duel lasts a little over a minute, so a run takes three.
// CHROME_PATH names the browser (Chrome's own place on a Mac otherwise),
// WICKFEN_ORIGIN the game (http://127.0.0.1:3000).
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import puppeteer, { type Page } from 'puppeteer-core';

const out = process.argv[2] ?? 'data/shots';
const origin = process.env.WICKFEN_ORIGIN ?? 'http://127.0.0.1:3000';
const chrome = process.env.CHROME_PATH ?? '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome';
mkdirSync(out, { recursive: true });

const browser = await puppeteer.launch({ executablePath: chrome, headless: true, args: ['--no-sandbox', '--hide-scrollbars'] });
try {
  for (const width of [1440, 390]) {
    const view = { width, height: width > 600 ? 900 : 844, deviceScaleFactor: 2 };
    const A = await (await browser.createBrowserContext()).newPage();
    await A.setViewport(view);
    await A.goto(`${origin}/`, { waitUntil: 'domcontentloaded' });
    await A.waitForSelector('#name-form', { visible: true, timeout: 15_000 }).catch(() => {
      throw new Error(`no name form: is \`npm run dev\` running at ${origin}?`);
    });
    await A.type('#name', 'Wren');
    await A.click('#name-form button');
    await A.waitForSelector('#lobby:not([hidden])', { timeout: 15_000 });
    // *Live now* lists the bots' matches once the gate's next cache is in.
    await A.waitForSelector('#live li', { timeout: 15_000 }).catch(() => {});
    await A.screenshot({ path: join(out, `lobby-${width}.png`) });

    await A.click('[data-mode="duel"]');
    await A.waitForFunction(() => (globalThis as any).wickfen?.match[0]?.phase === 'play', { timeout: 60_000, polling: 100 });
    const name: string = await A.evaluate(() => (globalThis as any).wickfen.name);
    const playing = kindleEachRound(A);

    // Mid-bell: round 3, Wren's order of it drawn as a spark, before its bell.
    await A.waitForFunction(
      () => (globalThis as any).wickfen.match[0]?.round >= 3 && document.querySelector('#board .spark'),
      { timeout: 60_000, polling: 100 },
    );
    await A.screenshot({ path: join(out, `match-${width}.png`) });

    const S = await (await browser.createBrowserContext()).newPage();
    await S.setViewport(view);
    await S.goto(`${origin}/#watch=${name}`, { waitUntil: 'domcontentloaded' });
    await S.waitForFunction(() => /Round \d+/.test(document.getElementById('round')?.textContent ?? '') && document.querySelector('#board .trail'), { timeout: 30_000, polling: 100 });
    await S.screenshot({ path: join(out, `spectator-${width}.png`) });
    await S.browserContext().close();

    // The result, and the season read after the settle once it is in.
    await A.waitForSelector('#result:not([hidden])', { timeout: 120_000 });
    await A.waitForSelector('#season-board:not([hidden])', { timeout: 15_000 }).catch(() => {});
    await playing.stop();
    // The whole page: the result and the season stand below the fen.
    await A.screenshot({ path: join(out, `result-${width}.png`), fullPage: true });
    await A.browserContext().close();
  }
  console.log(`written to ${out}`);
} finally {
  await browser.close();
}

/** Wren kindles a hex in reach in each round, as a player would, until stopped. */
function kindleEachRound(page: Page) {
  let on = true;
  const done = (async () => {
    while (on) {
      const hex = await page.waitForSelector('#board .hex.reach', { timeout: 5000 }).catch(() => null);
      if (!on) break;
      if (!hex) continue;
      const all = await page.$$('#board .hex.reach');
      await all[Math.floor(Math.random() * all.length)]?.click().catch(() => {});
      // Its order drawn: no hex is in reach until the next round.
      await page.waitForFunction(() => !document.querySelector('#board .hex.reach'), { timeout: 10_000, polling: 100 }).catch(() => {});
    }
  })();
  return {
    stop: async () => {
      on = false;
      await done;
    },
  };
}
