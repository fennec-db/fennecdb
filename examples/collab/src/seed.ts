// The demo room `dune` and its board "Q3 retro", already in Sort: twelve
// invented people, four frames and the cards they wrote face down during
// Gather, revealed by the facilitator. Written with each person's own token,
// so every feed line names its real actor and every rule is the page's.
//
// `insertMany` is how a big board is seeded: the operator's token (a scoped
// one may wake at most 400 binding runs a request, `--call-rate`), at most
// 400 items a request, and the server's `retry_after_ms` waited out when the
// room's `writes` quota says so.
import { type Config } from './config.ts';
import { RoomError, Rooms, colorOf } from './rooms.ts';
import { personToken, roomTenant } from './tokens.ts';

export const DEMO_ROOM = 'dune';
export const DEMO_CODE = 'dune-retro';
export const DEMO_BOARD = 'q3-retro';
export const PEOPLE = ['Ines', 'Mara', 'Sol', 'Theo', 'Jun', 'Aya', 'Bram', 'Cleo', 'Dev', 'Edda', 'Finn', 'Gus'];
export const subOf = (name: string) => `bot-${name.toLowerCase()}`;

const FRAMES: [string, number, number][] = [
  ['Went well', 40, 40],
  ['To improve', 620, 40],
  ['Release', 40, 520],
  ['Ideas', 620, 520],
];

const CARDS: [string, number][] = [
  ['Pairing on the importer paid off', 0],
  ['Design reviews before code, not after', 0],
  ['On-call handover notes were great', 0],
  ['Flaky deploys on Fridays', 1],
  ['Too many meetings mid-sprint', 1],
  ['Tickets without acceptance criteria', 1],
  ['Release notes written at the last minute', 2],
  ['Rollback took 40 minutes', 2],
  ['Staging drifted from production', 2],
  ['A demo day every other Friday', 3],
  ['Rotate the release captain', 3],
  ['Pin the toolchain in CI', 3],
];

export interface Poster {
  query(token: string, query: string, params?: unknown[], key?: string): Promise<{ status: number; body: unknown }>;
}

/** One statement on a room, as `token`. */
export function poster(cfg: Config, slug: string): Poster {
  return {
    async query(token, query, params = [], key) {
      const res = await fetch(`${cfg.routerUrl}/t/${roomTenant(slug)}/query`, {
        method: 'POST',
        headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json', ...(key ? { 'idempotency-key': key } : {}) },
        body: JSON.stringify({ query, params }),
        signal: AbortSignal.timeout(30_000),
      });
      const text = await res.text();
      let body: unknown = text;
      try {
        body = JSON.parse(text);
      } catch {
        // an error text
      }
      if (res.status === 429) {
        const wait = Number((body as { retry_after_ms?: number }).retry_after_ms ?? 1000);
        await new Promise((r) => setTimeout(r, wait));
        return this.query(token, query, params, key);
      }
      return { status: res.status, body };
    },
  };
}

/** Items in requests of at most 400, each request's 429 waited out as the server names it. */
export async function insertMany(p: Poster, token: string, items: Record<string, unknown>[]): Promise<void> {
  for (let i = 0; i < items.length; i += 400) {
    const r = await p.query(token, 'insert items $1', [items.slice(i, i + 400)]);
    if (r.status !== 200) throw new RoomError(502, `insert items: ${r.status} ${JSON.stringify(r.body)}`);
  }
}

let n = 0;
export function itemOf(me: string, board: string, kind: string, extra: Record<string, unknown> = {}): Record<string, unknown> {
  n++;
  const stamp = `${me}.s${n}`;
  return {
    key: `${me}.s${n}.${Math.random().toString(36).slice(2, 8)}`,
    board, kind, parent: null, target: null, x: 0, y: 0, w: 200, h: 120, z: n,
    body: null, color: '#f5d76e', author: me, hidden: false, plus: 0,
    pos_op: `${stamp}.p`, pos_by: me, text_op: `${stamp}.t`, text_by: me, gone_op: `${stamp}.g`, gone_by: me, gone_at: null,
    made: new Date().toISOString(), ...extra,
  };
}

/** The demo room, made and seeded once: false where it was there already. */
export async function seedDemo(cfg: Config, rooms: Rooms): Promise<boolean> {
  try {
    await rooms.create(DEMO_ROOM, 'Dune Labs', DEMO_CODE);
  } catch (e) {
    if (e instanceof RoomError && e.status === 409) return false;
    throw e;
  }
  const p = poster(cfg, DEMO_ROOM);
  const tok = (name: string) => personToken(cfg.jwtSecret, DEMO_ROOM, subOf(name), name, 600);
  for (const name of PEOPLE) await rooms.seat(DEMO_ROOM, subOf(name), name, colorOf(subOf(name)));
  const lead = tok('Ines');
  const call = (name: string, args: unknown) => p.query(lead, `call ${name} $1`, [args]);
  const nb = await call('new_board', { key: DEMO_BOARD, title: 'Q3 retro' });
  if (nb.status !== 200) throw new RoomError(502, `new_board: ${nb.status} ${JSON.stringify(nb.body)}`);
  for (const name of PEOPLE.slice(1)) await call('add_member', { board: DEMO_BOARD, member: subOf(name), role: 'editor' });
  // Gather: each card written face down by its author.
  const frames: string[] = [];
  for (const [title, x, y] of FRAMES) {
    const f = itemOf(subOf('Ines'), DEMO_BOARD, 'frame', { body: title, x, y, w: 540, h: 440, z: 0, color: null });
    frames.push(f.key as string);
    await p.query(lead, 'insert items $1', [f]);
  }
  const placed: number[] = [0, 0, 0, 0];
  for (const [i, [body, frame]] of CARDS.entries()) {
    const who = PEOPLE[1 + (i % (PEOPLE.length - 1))];
    const k = placed[frame]++;
    const [, fx, fy] = FRAMES[frame];
    const card = itemOf(subOf(who), DEMO_BOARD, 'card', {
      body, hidden: true, color: colorOf(subOf(who)), parent: frames[frame],
      x: fx + 24 + (k % 2) * 250, y: fy + 56 + Math.floor(k / 2) * 150,
    });
    const r = await p.query(tok(who), 'insert items $1', [card]);
    if (r.status !== 200) throw new RoomError(502, `card: ${r.status} ${JSON.stringify(r.body)}`);
  }
  // Reveal: the board is in Sort when a visitor first sees it.
  await call('reveal', { board: DEMO_BOARD });
  return true;
}
