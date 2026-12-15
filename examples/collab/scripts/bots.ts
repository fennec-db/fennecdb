// `npm run bots` (and `npm run dev`): the demo room's people at work, so a
// lone visitor lands in a live room. Each bot beats its cursor, drags a
// card across the wall (the drag rides on its cursor row, the drop is one
// write), writes a card, edits one, or gives a +1. The first four hold a
// full `sync()` replica of the board, as a page does (`leader: false`); the
// rest write through `@fennecdb/web/client`. Ines, the facilitator, puts
// each newcomer on the board as an editor.
//
// A script, not a test: it paces itself with timers, and stops at Ctrl-C.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { Fennec, connect, inc, sync, type FennecHttp, type FennecSync } from '@fennecdb/web';
import { config, GROUP_CAP, type Config } from '../src/config.ts';
import { colorOf } from '../src/rooms.ts';
import { DEMO_BOARD, DEMO_ROOM, PEOPLE, subOf } from '../src/seed.ts';
import { personToken, roomTenant } from '../src/tokens.ts';

const WASM = readFileSync(join(dirname(createRequire(import.meta.url).resolve('@fennecdb/web/client')), 'fennec.wasm'));
const words = 'deploys tests review pairing docs alerts rollback staging onboarding retro demo release flaky slow clear owner'.split(' ');
const pick = <T>(a: T[]): T => a[Math.floor(Math.random() * a.length)];
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

interface Bot {
  name: string;
  sub: string;
  token: string;
  db: FennecHttp;
  replica?: FennecSync;
  x: number;
  y: number;
  n: number;
}

export async function runBots(cfg: Config, count = 12): Promise<{ stop(): Promise<void> }> {
  const url = `${cfg.routerUrl}/t/${roomTenant(DEMO_ROOM)}`;
  let running = true;
  const bots: Bot[] = [];
  for (const [i, name] of PEOPLE.slice(0, count).entries()) {
    const sub = subOf(name);
    const bot: Bot = { name, sub, token: personToken(cfg.jwtSecret, DEMO_ROOM, sub, name), db: null as unknown as FennecHttp, x: 300, y: 300, n: 0 };
    // Every request carries the bot's current token, refreshed below.
    bot.db = connect(url, {
      fetch: (u, init) => {
        const h = new Headers(init?.headers);
        h.set('authorization', `Bearer ${bot.token}`);
        return fetch(u, { ...init, headers: h });
      },
    });
    if (i < 4) {
      bot.replica = await sync({ url, local: await Fennec.open(WASM), leader: false, token: bot.token, shapes: [{ collection: 'items', key: 'key' }], tokenProvider: () => (bot.token = personToken(cfg.jwtSecret, DEMO_ROOM, sub, name)) });
    }
    bots.push(bot);
  }
  const refresh = setInterval(() => {
    for (const b of bots) {
      b.token = personToken(cfg.jwtSecret, DEMO_ROOM, b.sub, b.name);
      b.replica?.setToken(b.token);
    }
  }, 8 * 60_000);

  const cards = async (b: Bot): Promise<Record<string, any>[]> =>
    b.replica
      ? await b.replica.from('items').where('board', DEMO_BOARD).where('kind', 'card').where('gone_at', null).run().then((r) => r.rows)
      : await b.db.rows('get items where board = $1 and kind = $2 and gone_at is null limit 200', [DEMO_BOARD, 'card']);

  const beat = (b: Bot, drag: string | null = null, dx = 0, dy = 0) =>
    b.db
      .from('cursors')
      .upsert(
        { member: b.sub, board: DEMO_BOARD, name: b.name, color: colorOf(b.sub), x: b.x, y: b.y, drag, dx, dy, drafts: 0, seen: new Date() },
        { x: b.x, y: b.y, drag, dx, dy, seen: new Date() },
      )
      .catch(() => {});

  const items = (b: Bot) => (b.replica ? b.replica.from('items') : b.db.from('items'));

  async function act(b: Bot) {
    const all = await cards(b).catch(() => []);
    const roll = Math.random();
    if (all.length && roll < 0.55) {
      // A drag: the cursor glides to the card, carries it, and drops it.
      const c = pick(all);
      const tx = Math.max(40, Math.min(1100, c.x + (Math.random() - 0.5) * 300));
      const ty = Math.max(40, Math.min(900, c.y + (Math.random() - 0.5) * 240));
      for (let s = 1; s <= 8 && running; s++) {
        b.x = c.x + ((tx - c.x) * s) / 8 + 20;
        b.y = c.y + ((ty - c.y) * s) / 8 + 20;
        await beat(b, c.key, ((tx - c.x) * s) / 8, ((ty - c.y) * s) / 8);
        await wait(120);
      }
      const op = `${b.sub}.${++b.n}.${Date.now().toString(36)}`;
      await items(b).where('key', c.key).update({ x: Math.round(tx), y: Math.round(ty), pos_op: op, pos_by: b.sub }).catch(() => {});
      await beat(b);
    } else if (roll < 0.7 && all.length < 30) {
      const op = `${b.sub}.${++b.n}.${Date.now().toString(36)}`;
      const body = `${pick(words)} ${pick(words)} ${pick(words)}`.replace(/^./, (s) => s.toUpperCase());
      await items(b)
        .insertNew({
          key: `${op}.${Math.random().toString(36).slice(2, 8)}`, board: DEMO_BOARD, kind: 'card', parent: null, target: null,
          x: Math.round(b.x), y: Math.round(b.y), w: 200, h: 120, z: Date.now() % 100000, body, color: colorOf(b.sub), author: b.sub,
          hidden: false, plus: 0, pos_op: `${op}.p`, pos_by: b.sub, text_op: `${op}.t`, text_by: b.sub, gone_op: `${op}.g`, gone_by: b.sub, gone_at: null, made: new Date(),
        })
        .catch(() => {});
    } else if (roll < 0.85 && all.length) {
      const c = pick(all);
      const op = `${b.sub}.${++b.n}.${Date.now().toString(36)}`;
      await items(b)
        .where('key', c.key)
        .where('text_op', c.text_op)
        .update({ body: `${c.body} ${pick(words)}`.slice(-140), text_op: op, text_by: b.sub }, { require: 1, reason: 'edited by someone else' })
        .catch(() => {});
    } else if (all.length) {
      await items(b).where('key', pick(all).key).update({ plus: inc(1) }).catch(() => {});
    }
  }

  async function loop(b: Bot) {
    while (running) {
      await act(b).catch(() => {});
      await wait(1500 + Math.random() * 3000);
    }
  }

  // Ines puts each newcomer on the board, once.
  async function welcome() {
    const ines = bots[0];
    while (running && ines) {
      const people = await ines.db.rows('get people select sub').catch(() => []);
      const on = new Set((await ines.db.rows('get members select member where board = $1', [DEMO_BOARD]).catch(() => [])).map((m: { member: string }) => m.member));
      for (const p of people) {
        if (!on.has(p.sub)) await ines.db.call('add_member', { board: DEMO_BOARD, member: p.sub, role: 'editor' }).catch(() => {});
      }
      await wait(2000);
    }
  }

  const loops = [...bots.map(loop), welcome()];
  console.log(`${bots.length} bots in ${DEMO_ROOM}/${DEMO_BOARD} (group moves capped at ${GROUP_CAP} cards)`);
  return {
    async stop() {
      running = false;
      clearInterval(refresh);
      await Promise.race([Promise.all(loops), wait(3000)]);
      for (const b of bots) b.replica?.close();
    },
  };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const bots = await runBots(config(), Number(process.env.ROOKERY_BOTS ?? 12));
  const stop = async () => {
    await bots.stop();
    process.exit(0);
  };
  process.on('SIGINT', stop);
  process.on('SIGTERM', stop);
}
