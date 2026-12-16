// What the load and failover tests hold of every match they played, read
// with the operator's token once it is over and settled: the rounds rung
// once each; the server's orders, replayed through the model round by
// round, each legal when it landed and the final board the model's; each
// bot's orders sent equal to those that landed and those refused with a
// reason; and the match settled once into the lobby.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { BellEvent } from '../src/bell.ts';
import { mapNamed, type Mode } from '../src/maps.ts';
import { FenModel, REASONS } from '../src/model.ts';
import type { Played } from '../src/bots.ts';
import { ROUTER, type Harness } from './harness.ts';

export interface BotOver {
  bot: string;
  match: string;
  played: Played;
}

export async function holdGames(h: Harness, matches: string[], overs: BotOver[]): Promise<{ orders: number; refused: number }> {
  let orders = 0;
  let refused = 0;
  const reasons = new Set<string>(Object.values(REASONS));
  for (const name of matches) {
    const op = h.op(name);
    const [m] = (await op.rows('get match select phase, last, map, mode')) as { phase: string; last: number; map: string; mode: Mode }[];
    assert.equal(m.phase, 'over', `${name} ended`);
    const rounds = ((await op.rows('get rounds select n order n')) as { n: number }[]).map((r) => r.n);
    assert.deepEqual(rounds, Array.from({ length: m.last }, (_, i) => i + 1), `${name}: every round rung once`);
    const keepers = ((await op.rows('get keepers select sub order seat')) as { sub: string }[]).map((k) => k.sub);
    const landed = (await op.rows('get orders select keeper, round, src, dst order round, keeper')) as { keeper: string; round: number; src: number; dst: number }[];
    // Replayed through the model: every order the server kept was legal in
    // its round, none twice, and the board is the one the model ends on.
    const model = new FenModel(mapNamed(m.map), keepers, m.last);
    model.begin();
    for (let r = 1; r <= m.last; r++) {
      for (const o of landed.filter((x) => x.round === r)) assert.deepEqual(model.order(o), { status: 200 }, `${name}: ${JSON.stringify(o)}`);
      model.bell();
    }
    const board = (await op.rows('get board select hex, state, owner, heat order hex')) as { hex: number; state: string; owner: string; heat: number }[];
    assert.deepEqual(
      board,
      [...model.cells.values()].sort((a, b) => a.hex - b.hex).map((c) => ({ hex: c.hex, state: c.state, owner: c.owner, heat: 0 })),
      `${name}: the board is the model's`,
    );
    // Each bot: what it sent landed or was refused with a reason; none lost.
    for (const k of keepers) {
      const over = overs.filter((o) => o.match === name && o.bot === k);
      assert.equal(over.length, 1, `${name}: ${k} played it once`);
      const p = over[0].played;
      const mine = landed.filter((o) => o.keeper === k).length;
      const said = `${name}: ${k} sent ${p.sent}, ${p.answered} answered, ${p.failed} failed, ${mine} landed, refused ${JSON.stringify(p.refused)}`;
      assert.equal(p.sent, p.answered + p.failed, said);
      assert.equal(p.failed, p.refused.length, said);
      assert.equal(p.answered, mine, said);
      for (const f of p.refused) assert.ok(f.status === 409 || (f.status === 412 && reasons.has(f.reason!)), JSON.stringify(f));
      assert.equal(p.agreed, true, `${name}: ${k}'s replica ends on the server's board`);
      orders += mine;
      refused += p.refused.length;
    }
    // Settled once: the match, a result a keeper, a rating's `played` a match.
    const lobby = h.op('lobby');
    assert.deepEqual((await lobby.rows('get matches select phase where name = $1', [name])) as unknown[], [{ phase: 'settled' }]);
    assert.equal((await lobby.rows('get results where match = $1', [name])).length, keepers.length, `${name}: settled once`);
    assert.ok((await op.rows('get match select settled_seq'))[0].settled_seq > 0);
  }
  const played = (await h.op('lobby').rows('get ratings select sum(played) as n'))[0].n as number;
  assert.equal(played, overs.length, 'one match played a keeper, counted once');
  return { orders, refused };
}

/** Bellhouses as processes of their own (scripts/bell.ts), through `router`, their lines as events. */
export function bellProcesses(h: Harness, router: string, names: string[], onEvent: (e: BellEvent) => void) {
  const script = fileURLToPath(new URL('../scripts/bell.ts', import.meta.url));
  return names.map((name) => {
    const p = spawn(process.execPath, ['--import', 'tsx', script], {
      cwd: fileURLToPath(new URL('..', import.meta.url)),
      env: {
        ...process.env,
        WICKFEN_ROUTER: router,
        WICKFEN_ROUTER_TOKEN: ROUTER,
        WICKFEN_KEYS: join(h.cluster.opts.dir, 'keys'),
        WICKFEN_BELL_NAME: name,
        WICKFEN_BELL_WAIT: '2000',
      },
      stdio: ['ignore', 'pipe', 'inherit'],
    });
    let buf = '';
    p.stdout!.on('data', (d: Buffer) => {
      buf += d.toString();
      for (let i; (i = buf.indexOf('\n')) >= 0; buf = buf.slice(i + 1)) onEvent(JSON.parse(buf.slice(0, i)) as BellEvent);
    });
    // 'close', not 'exit': by then every line the process wrote has been read.
    return { name, p, exited: new Promise((r) => p.on('close', r)) };
  });
}

/**
 * The first moment `pred` holds, looked at again as each of `waiters` is
 * called -- or a rejection once the test's `signal` aborts. A test out of
 * time is let go by node:test while its body still waits, and its `finally`
 * alone stops the bots, the gate and the bellhouse processes it started:
 * a wait deaf to the signal kept them running, and the file's process
 * with them, so that no later file ran.
 */
export function until(pred: () => boolean, waiters: (() => void)[], signal: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const quit = () => reject(signal.reason ?? new Error('the test was let go'));
    if (signal.aborted) return quit();
    signal.addEventListener('abort', quit, { once: true });
    const look = () => {
      if (!pred()) return void waiters.push(look);
      signal.removeEventListener('abort', quit);
      resolve();
    };
    look();
  });
}

/** Everything heard, and a wait for the first moment `pred` holds. */
export class Heard {
  bells: BellEvent[] = [];
  overs: BotOver[] = [];
  #waiters: (() => void)[] = [];
  bell = (e: BellEvent) => this.#push(() => this.bells.push(e));
  over = (o: BotOver) => this.#push(() => this.overs.push(o));
  #push(f: () => void) {
    f();
    for (const w of this.#waiters.splice(0)) w();
  }
  until(pred: () => boolean, signal: AbortSignal): Promise<void> {
    return until(pred, this.#waiters, signal);
  }
}

/** Bell events as they come, and a wait for the first moment `pred` holds of them. */
export class Log {
  readonly events: BellEvent[] = [];
  #waiters: (() => void)[] = [];
  push = (e: BellEvent) => {
    this.events.push(e);
    for (const w of this.#waiters.splice(0)) w();
  };
  until(pred: (events: BellEvent[]) => boolean, signal: AbortSignal): Promise<void> {
    return until(() => pred(this.events), this.#waiters, signal);
  }
}
