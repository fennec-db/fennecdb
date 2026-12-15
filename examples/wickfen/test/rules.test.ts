// The rules against a model: `kindle` and `ring` on a real tenant, held to
// src/model.ts order by order and bell by bell. No game waits on a clock:
// a round lasts ten minutes, and the operator moves its bell to now and
// rings it.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { randomUUID } from 'node:crypto';
import type { FennecHttp } from '@fennecdb/web/client';
import { MODES, maps, neighbours, onBoard, type Fen } from '../src/maps.ts';
import { FenModel, REASONS, places, type Order, type Verdict } from '../src/model.ts';
import { harness, refusal, seeded, type Harness, type MadeTest } from './harness.ts';

const GAMES = Number(process.env.WICKFEN_GAMES ?? 300);
let h: Harness;

before(async () => {
  h = await harness();
});
after(async () => {
  await h?.stop();
});

const INSERT = 'insert orders {key: $1, keeper: $2, round: $3, src: $4, dst: $5}';

/** A game in progress: the tenant, its model, a client a keeper. */
class Game {
  readonly model: FenModel;
  readonly op: FennecHttp;
  readonly keeper: Map<string, FennecHttp>;
  /** Bells rung in play: one `rounds` row each. */
  rung = 0;

  constructor(readonly m: MadeTest) {
    this.model = new FenModel(m.fen, m.keepers, m.last);
    this.op = h.op(m.name);
    this.keeper = new Map(m.keepers.map((k) => [k, h.as(m.name, h.cluster.tokens.keeper(k, k, m.name, 3600))]));
  }

  static async make(fen: string, last?: number): Promise<Game> {
    const mode = fen.startsWith('duel') ? 'duel' : 'fen';
    const g = new Game(await h.match({ mode, map: fen, last }));
    await g.ring(); // the gather's deadline was its seeding: round 1
    return g;
  }

  /** An order, sent under its keeper's token: what the server answered, and what the model says. */
  async order(o: Order): Promise<{ got: { status: number; reason?: string }; want: Verdict }> {
    const got = await refusal(this.keeper.get(o.keeper)!.run(INSERT, [randomUUID(), o.keeper, o.round, o.src, o.dst]));
    return { got, want: this.model.order(o) };
  }

  /** The operator moves the bell to now and rings it, as the clock would. */
  async ring(): Promise<void> {
    await this.op.run("set match {ends_at: now()} where phase = 'play' or phase = 'gather'");
    const r = await this.op.call('bell');
    const row = (r.rows as { phase: string }[])[0];
    if (this.model.phase === 'gather') this.model.begin();
    else {
      this.model.bell();
      this.rung++;
    }
    assert.equal(row.phase, this.model.phase);
  }

  /** The board, the ready marks and the rung rounds, read with the operator's token, against the model's. */
  async check(label: string): Promise<void> {
    const r = await this.op.batch([
      ['get board select hex, state, owner, heat, by, changed_in order hex', []],
      ['get keepers select sub, ordered order seat', []],
      ['get rounds select n order n', []],
    ] as never);
    const [board, keepers, rounds] = r.results.map((x: { rows?: unknown[] }) => x.rows ?? []) as [
      { hex: number }[],
      { sub: string; ordered: number }[],
      { n: number }[],
    ];
    const want = [...this.model.cells.values()]
      .sort((a, b) => a.hex - b.hex)
      .map((c) => ({ hex: c.hex, state: c.state, owner: c.owner, heat: c.heat, by: c.by, changed_in: c.changed_in }));
    assert.deepEqual(board, want, `${label}: the board`);
    assert.deepEqual(keepers, this.m.keepers.map((k) => ({ sub: k, ordered: this.model.ordered.get(k) })), `${label}: the ready marks`);
    assert.deepEqual(rounds.map((x) => x.n), Array.from({ length: this.rung }, (_, i) => i + 1), `${label}: one rounds row a bell`);
  }
}

/** An order of one kind for `k`: legal, or one each guard refuses, where the board allows it. */
function pick(model: FenModel, fen: Fen, k: string, rnd: () => number): Order {
  const round = model.round;
  const any = <T>(xs: T[]): T | undefined => xs[Math.floor(rnd() * xs.length)];
  const legal = model.moves(k);
  const cells = [...model.cells.values()];
  const mine = cells.filter((c) => c.state === 'lit' && c.owner === k);
  const linked = (a: number, b: number) => model.links.has(`${a}:${b}`);
  const kinds = rnd() < 0.7 ? ['legal'] : ['bell', 'lantern', 'beside', 'closed'];
  const kind = any(kinds)!;
  const src = any(mine)!.hex;
  if (kind === 'legal' && legal.length) return { keeper: k, round, ...any(legal)! };
  if (kind === 'bell') return { keeper: k, round: rnd() < 0.5 ? round + 1 : Math.max(0, round - 1), src, dst: legal[0]?.dst ?? src };
  if (kind === 'lantern') {
    const other = any(cells.filter((c) => c.owner !== k && c.state !== 'pool'));
    const dst = cells.find((c) => other && linked(other.hex, c.hex) && c.state === 'open');
    if (other && dst) return { keeper: k, round, src: other.hex, dst: dst.hex };
  }
  if (kind === 'beside') {
    const far = any(cells.filter((c) => c.state === 'open' && !linked(src, c.hex)));
    if (far) return { keeper: k, round, src, dst: far.hex };
  }
  const closed = any(cells.filter((c) => c.state !== 'open' && linked(src, c.hex)));
  if (closed) return { keeper: k, round, src, dst: closed.hex };
  return { keeper: k, round, src, dst: fen.hexes[Math.floor(rnd() * fen.hexes.length)].hex };
}

describe('the rules against a model', () => {
  test('every map is its own half turn and mirror, its seats one orbit', () => {
    for (const fen of [...maps().duel, ...maps().fen]) {
      const at = new Map(fen.hexes.map((x) => [`${x.q},${x.r}`, x]));
      for (const x of fen.hexes) {
        for (const [q, r] of [[-x.q, -x.r], [x.r, x.q]]) assert.equal(at.get(`${q},${r}`)?.kind, x.kind, `${fen.name} (${x.q}, ${x.r})`);
      }
      assert.equal(fen.starts.length, MODES[fen.mode].keepers);
      for (const s of fen.starts) {
        const x = fen.hexes.find((y) => y.hex === s)!;
        assert.equal(Math.max(Math.abs(x.q), Math.abs(x.r), Math.abs(x.q + x.r)), fen.radius, `${fen.name}: a seat on the rim`);
      }
    }
  });

  test(`${GAMES} seeded games over the six maps: every order judged as the model judges it, every board after every bell the model's`, async () => {
    const all = [...maps().duel, ...maps().fen];
    let orders = 0;
    let refused = 0;
    for (let i = 0; i < GAMES; i++) {
      const fen = all[i % all.length];
      const rnd = seeded(1000 + i);
      const g = await Game.make(fen.name, 6 + (i % 5));
      while (g.model.phase === 'play') {
        const ks = [...g.m.keepers].sort(() => rnd() - 0.5);
        for (const k of ks) {
          const o = pick(g.model, fen, k, rnd);
          const { got, want } = await g.order(o);
          assert.deepEqual(got, want, `game ${i} on ${fen.name}, round ${g.model.round}: ${JSON.stringify(o)}`);
          orders++;
          if (got.status !== 200) refused++;
          // Now and then a second order in the round: one a keeper a round.
          if (got.status === 200 && rnd() < 0.15) {
            const again = await g.order({ ...o, dst: g.model.moves(k)[0]?.dst ?? o.dst });
            assert.deepEqual(again.got, { status: 409 }, `game ${i}: a second order`);
            assert.deepEqual(again.want, { status: 409 });
          }
        }
        await g.ring();
        await g.check(`game ${i} on ${fen.name}, after bell ${g.model.phase === 'over' ? 'last' : g.model.round - 1}`);
      }
      const standings = (await g.op.call('standings')).rows as { owner: string; score: number }[];
      const scores = g.model.scores();
      for (const { owner, score } of standings) assert.equal(score, scores.get(owner), `game ${i}: ${owner}'s score`);
    }
    // Both halves of the rules ran: orders that land, and each refusal.
    assert.ok(orders > GAMES * 10 && refused > orders * 0.15, `${orders} orders, ${refused} refused`);
  });

  test('every keeper on one hex: smoke, closed the next round, lifted at the bell after', async () => {
    const g = await Game.make('fen-cross');
    // A reed hex with four reed neighbours, each made a keeper's lantern by the operator.
    const fen = g.m.fen;
    const at = new Map(fen.hexes.map((x) => [`${x.q},${x.r}`, x]));
    const target = fen.hexes.find((x) => {
      if (x.kind !== 'reed' || fen.starts.includes(x.hex)) return false;
      return neighbours(x.q, x.r).filter(([q, r]) => onBoard(q, r, fen.radius) && at.get(`${q},${r}`)?.kind === 'reed').length >= 4;
    })!;
    const ring = neighbours(target.q, target.r).map(([q, r]) => at.get(`${q},${r}`)).filter((x) => x?.kind === 'reed').slice(0, 4);
    for (const [i, x] of ring.entries()) {
      const k = g.m.keepers[i];
      await g.op.run("set board {state: 'lit', owner: $1} where hex = $2", [k, x!.hex]);
      Object.assign(g.model.cells.get(x!.hex)!, { state: 'lit', owner: k });
    }
    for (const [i, x] of ring.entries()) {
      const { got } = await g.order({ keeper: g.m.keepers[i], round: 1, src: x!.hex, dst: target.hex });
      assert.equal(got.status, 200);
    }
    await g.ring();
    await g.check('after bell 1');
    assert.equal(g.model.cells.get(target.hex)!.state, 'smoke');
    const closed = await g.order({ keeper: g.m.keepers[0], round: 2, src: ring[0]!.hex, dst: target.hex });
    assert.deepEqual(closed.got, { status: 412, reason: REASONS.closed });
    await g.ring();
    await g.check('after bell 2');
    assert.equal(g.model.cells.get(target.hex)!.state, 'open', 'the smoke lifted');
    const lit = await g.order({ keeper: g.m.keepers[0], round: 3, src: ring[0]!.hex, dst: target.hex });
    assert.equal(lit.got.status, 200);
    await g.ring();
    await g.check('after bell 3');
    assert.equal(g.model.cells.get(target.hex)!.owner, g.m.keepers[0]);
  });

  test('a keeper boxed in has no order to give, and the match goes on', async () => {
    const g = await Game.make('duel-eye');
    const [a, b] = g.m.keepers;
    const start = g.m.fen.starts[0];
    for (const c of g.model.cells.values()) {
      if (!g.model.links.has(`${start}:${c.hex}`) || c.state !== 'open') continue;
      await g.op.run("set board {state: 'lit', owner: $1} where hex = $2", [b, c.hex]);
      Object.assign(c, { state: 'lit', owner: b });
    }
    assert.deepEqual(g.model.moves(a), []);
    const tried = await g.order({ keeper: a, round: 1, src: start, dst: [...g.model.cells.values()].find((c) => g.model.links.has(`${start}:${c.hex}`))!.hex });
    assert.deepEqual(tried.got, { status: 412, reason: REASONS.closed });
    await g.ring();
    await g.check('after a round passed');
    assert.equal(g.model.round, 2);
  });

  test('tied keepers share a place; standings are the scores', async () => {
    assert.deepEqual(places(new Map([['a', 9], ['b', 9], ['c', 4], ['d', 4], ['e', 1]])).map((p) => p.place), [1, 1, 3, 3, 5]);
    const g = await Game.make('duel-eye');
    const standings = (await g.op.call('standings')).rows as { owner: string; score: number; lanterns: number }[];
    assert.deepEqual(standings.map((s) => [s.score, s.lanterns]), [[1, 1], [1, 1]]);
    assert.deepEqual(places(new Map(standings.map((s) => [s.owner, s.score]))).map((p) => p.place), [1, 1]);
  });

  test('`abandon`, a minute after a missed bell, ends the match and resolves the round in play', async () => {
    const g = await Game.make('duel-twin-pools');
    const [a] = g.m.keepers;
    const move = g.model.moves(a)[0];
    assert.equal((await g.order({ keeper: a, round: 1, ...move })).got.status, 200);
    await g.op.run("set match {ends_at: now() - 61000} where phase = 'play'");
    // A scheduled statement, run now by the operator: the run spends no slot.
    await g.op.call('abandon');
    g.model.bell();
    g.model.phase = 'over';
    g.rung++;
    const [m] = await g.op.rows('get match select phase, round');
    assert.deepEqual(m, { phase: 'over', round: 1 });
    await g.check('after abandon');
    assert.equal(g.model.cells.get(move.dst)!.owner, a);
  });
});
