// The role matrix: what each token may read and write in the lobby and in
// a match, held at the router as a page reaches it. The fog of war is the
// centre of it: before the bell no other token learns where a keeper
// ordered -- by a read, a count, a group or a replica's live stream.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { Fennec, sync } from '@fennecdb/web';
import { wasmModule } from '../src/app.ts';
import { POLICY_FILE } from '../src/cluster.ts';
import { harness, refusal, status, type Harness, type MadeTest } from './harness.ts';

let h: Harness;
let m1: MadeTest;
let m2: MadeTest;
const T: Record<string, string> = {};

before(async () => {
  h = await harness({ requestRate: 50 });
  m1 = await h.match();
  m2 = await h.match({ keepers: ['k3', 'k4'] });
  for (const m of [m1, m2]) await h.op(m.name).call('bell'); // round 1, ten minutes long
  const t = h.cluster.tokens;
  Object.assign(T, {
    A: t.keeper('k1', 'A', m1.name, 3600),
    B: t.keeper('k2', 'B', m1.name, 3600),
    C: t.keeper('k3', 'C', m2.name, 3600),
    spectator: t.spectator('v-1', m1.name),
    bell: t.bell(m1.name),
    gate: t.gate(),
    player: t.player('p-1', 'Pat'),
    expired: t.mint({ sub: 'k1', name: 'A', tenant: m1.name, role: 'keeper' }, -60),
  });
});
after(async () => {
  await h?.stop();
});

const ORDER = 'insert orders {key: $1, keeper: $2, round: $3, src: $4, dst: $5}';
const neighbour = (m: MadeTest, hex: number, i = 0) => m.fen.links.filter(([a]) => a === hex)[i][1];

/** Everything a match holds, withheld fields too, as the operator reads it. */
async function snapshot(m: MadeTest) {
  const r = await h.op(m.name).batch(
    ['get match', 'get board order hex', 'get keepers order seat', 'get orders order key', 'get rounds order n', 'get links select count(*) as n'].map((q) => [q, []]) as never,
  );
  return r.results;
}

describe('the role matrix', { timeout: 180_000 }, () => {
  test("before the bell, another keeper's order is nothing to every other token: get, count, group, the withheld fields", async () => {
    const [srcA] = m1.fen.starts;
    const dst = neighbour(m1, srcA);
    assert.equal(await status(h.as(m1.name, T.A).run(ORDER, [randomUUID(), 'k1', 1, srcA, dst])), 200);
    for (const who of ['B', 'spectator']) {
      const db = h.as(m1.name, T[who]);
      assert.deepEqual(await db.rows('get orders'), [], who);
      assert.deepEqual(await db.rows('get orders select count(*) as n'), [{ n: 0 }], who);
      assert.deepEqual(await db.rows('get orders select keeper, count(*) as n group keeper'), [], who);
    }
    // A sees their own.
    assert.equal((await h.as(m1.name, T.A).rows('get orders')).length, 1);
    // heat and by are withheld: absent from a row, and naming them -- to
    // read, filter or order -- is refused.
    const [cell] = await h.as(m1.name, T.B).rows('get board where hex = $1', [dst]);
    assert.equal(cell.hex, dst);
    assert.equal('heat' in cell || 'by' in cell, false);
    assert.equal(await status(h.as(m1.name, T.B).rows('get board select hex, heat, by where hex = $1', [dst])), 403);
    assert.equal(await status(h.as(m1.name, T.B).rows('get board where heat = 1')), 403);
    assert.equal(await status(h.as(m1.name, T.B).rows('get board order heat')), 403);
    assert.equal(await status(h.as(m1.name, T.B).rows("get board where by = 'k1'")), 403);
    // The spectator sees whose lantern is whose -- the board's owners name
    // the keepers' subs anyway -- and never their presence.
    const [k] = await h.as(m1.name, T.spectator).rows('get keepers order seat');
    assert.equal('seen' in k, false);
    assert.equal(k.ordered, 1, 'the ready mark is public');
  });

  test('the matrix: 8 tokens, the reads and writes each is allowed and refused', async () => {
    const before = await snapshot(m1);
    const [srcA, srcB] = m1.fen.starts;
    const L = 'lobby';
    // [who, tenant, statement, params, status]
    const cases: [string, string, string, unknown[], number][] = [
      // A keeper: their match, never another's, never the lobby.
      ['A', m1.name, 'get match', [], 200],
      ['A', m1.name, 'get rounds', [], 200],
      ['A', m2.name, 'get match', [], 403],
      ['C', m1.name, 'get board', [], 403],
      ['A', L, 'get tickets', [], 403],
      ['A', m1.name, ORDER, [randomUUID(), 'k2', 1, srcB, neighbour(m1, srcB)], 403],
      ['A', m1.name, "set orders {dst: 0} where keeper = 'k1'", [], 403],
      ['A', m1.name, "del orders where keeper = 'k1'", [], 403],
      ['A', m1.name, "set board {state: 'lit', owner: 'k1'} where hex = $1", [neighbour(m1, srcA, 2)], 403],
      ['A', m1.name, "insert board {hex: 999, state: 'lit', owner: 'k1'}", [], 403],
      ['A', m1.name, 'set match {round: 9}', [], 403],
      ['A', m1.name, "set match {ends_at: now()} where phase = 'play'", [], 403],
      // A collection a role has no line for is not there to it: 404.
      ['A', m1.name, 'insert links {a: 0, b: 80}', [], 404],
      ['A', m1.name, 'insert rounds {n: 1, at: now()}', [], 403],
      ['A', m1.name, "set keepers {ordered: 5} where sub = 'k1'", [], 403],
      ['A', m1.name, "set keepers {name: 'Z'} where sub = 'k1'", [], 403],
      ['A', m1.name, 'call bell', [], 404],
      ['A', m1.name, 'call abandon', [], 404],
      ['A', m1.name, 'call standings', [], 200],
      // A spectator: reads the public match, writes nothing.
      ['spectator', m1.name, 'get board', [], 200],
      ['spectator', m1.name, ORDER, [randomUUID(), 'v-1', 1, srcA, neighbour(m1, srcA)], 403],
      ['spectator', m1.name, "set keepers {seen: now()} where sub = 'k1'", [], 403],
      ['spectator', m1.name, 'call standings', [], 200],
      ['spectator', m1.name, 'call bell', [], 404],
      // The bell: the clock and the match row, nothing it may write by hand
      // but the settle's position into an over match. `round` is no field
      // its update line names, so a `set` of it is refused whatever the
      // match's phase: in play here, over in test/spectate.test.ts (F11,
      // where in play it was 200 having written nothing).
      ['bell', m1.name, 'set match {round: 99}', [], 403],
      ['bell', m1.name, "set board {state: 'smoke'} where hex = 0", [], 404],
      ['bell', m2.name, 'get match', [], 403],
      // The gate: the lobby, not a match; a match only as playing.
      ['gate', m1.name, 'get match', [], 403],
      ['gate', L, "insert matches {name: 'm-000000000000', phase: 'settled'}", [], 403],
      ['gate', L, "insert tickets {player: 'x', state: 'waiting'}", [], 403],
      // A player: their own ticket through `queue` alone.
      ['player', L, "insert tickets {player: 'p-1', mode: 'duel', state: 'waiting', at: now()}", [], 403],
      ['player', L, "insert matches {name: 'm-000000000000', phase: 'playing'}", [], 403],
      ['player', L, 'call expire', [], 404],
      ['player', m1.name, 'get match', [], 403],
      // A lapsed token and none.
      ['expired', m1.name, 'get match', [], 401],
      ['none', m1.name, 'get match', [], 401],
    ];
    const wrong: string[] = [];
    for (const [who, t, q, params, want] of cases) {
      const db = who === 'none' ? h.as(t, '') : h.as(t, T[who]);
      const got = await status(db.run(q, params));
      if (got !== want) wrong.push(`${who} on ${t === L ? 'lobby' : t === m1.name ? 'm1' : 'm2'}: ${q} -> ${got}, not ${want}`);
    }
    assert.deepEqual(wrong, []);
    assert.equal(cases.length, 36);
    // A filter a rule adds writes nothing past it: A's beat on B's row, a
    // player joining another's seat change nothing. A player claiming waiting
    // tickets is refused outright: its update line names `state` alone, and a
    // field no update line names is a 403 before any row is read (fennecdb
    // #917, F11).
    assert.equal((await h.as(m1.name, T.A).run("set keepers {seen: now()} where sub = 'k2'")).count, 0);
    await h.as(L, h.cluster.tokens.player('p-2', 'Quin')).call('queue', { mode: 'duel' });
    await h.op(L).run("set tickets {state: 'ready', match: 'm-000000000000'} where player = 'p-2'");
    const tickets = await h.op(L).rows('get tickets order player');
    const P = h.as(L, T.player);
    assert.equal(await status(P.run("set tickets {state: 'matched', match: 'm-000000000000'} where state = 'waiting'")), 403);
    assert.equal((await P.run("set tickets {state: 'joined'} where player = 'p-2' and state = 'ready'")).count, 0);
    assert.deepEqual(await h.op(L).rows('get tickets order player'), tickets);
    // Every refused write wrote nothing.
    assert.deepEqual(await snapshot(m1), before);
  });

  test("the side channel: k2's replica is told nothing of k1's order until the bell, and its ready mark at once", async () => {
    const m = await h.match();
    await h.op(m.name).call('bell');
    const events: { path: string; data: string }[] = [];
    const tapped: typeof globalThis.fetch = async (url, init) => {
      const res = await globalThis.fetch(url, init);
      const path = new URL(String(url)).pathname;
      if (!path.endsWith('/changes') || !res.body) return res;
      const [mine, theirs] = res.body.tee();
      void (async () => {
        const dec = new TextDecoder();
        let buf = '';
        try {
          for await (const chunk of mine) {
            buf += dec.decode(chunk, { stream: true });
            for (let i; (i = buf.indexOf('\n\n')) >= 0; buf = buf.slice(i + 2)) {
              const raw = buf.slice(0, i);
              if (/^event: ?change$/m.test(raw)) events.push({ path, data: raw });
            }
          }
        } catch {
          // closed
        }
      })();
      return new Response(theirs, { status: res.status, headers: res.headers });
    };
    const b = await sync({
      url: `${h.router}/t/${m.name}`,
      token: h.cluster.tokens.keeper('k2', 'B', m.name, 3600),
      local: await Fennec.open(await wasmModule()),
      leader: false,
      fetch: tapped,
      // The board with no `select`: the token's rule hides heat and by, and a
      // write that changed nothing else is told to no stream.
      shapes: [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }],
    });
    try {
      await b.ready();
      const seen = (bit: string) => events.filter((e) => e.path.includes(`/${bit}/`)).length;
      const [board0, keepers0, orders0] = [seen('board'), seen('keepers'), seen('orders')];
      const [src] = m.fen.starts;
      const dst = neighbour(m, src);
      const key = randomUUID();
      const ordered = (await h.as(m.name, h.cluster.tokens.keeper('k1', 'A', m.name, 3600)).run(ORDER, [key, 'k1', 1, src, dst])) as { seq: number };
      // The ready mark: the public part, at once.
      await new Promise<void>((resolve) => {
        const stop = b.live("get keepers select ordered where sub = 'k1'", (rows: { ordered: number }[]) => {
          if (rows[0]?.ordered !== 1) return;
          queueMicrotask(() => stop());
          resolve();
        });
      });
      assert.equal(seen('keepers'), keepers0 + 1);
      const [boardAtMark, ordersAtMark] = [seen('board'), seen('orders')];
      // The bell; the board stream's next event is the bell's change, with nothing before it.
      await h.op(m.name).run("set match {ends_at: now()} where phase = 'play'");
      await h.op(m.name).call('bell');
      await new Promise<void>((resolve) => {
        const stop = b.live('get board select owner where hex = $1', (rows: { owner: string }[]) => {
          if (rows[0]?.owner !== 'k1') return;
          queueMicrotask(() => stop());
          resolve();
        }, { params: [dst] });
      });
      await new Promise<void>((resolve) => {
        const stop = b.live('get orders', (rows: unknown[]) => {
          if (rows.length !== 1) return;
          queueMicrotask(() => stop());
          resolve();
        });
      });
      assert.equal(boardAtMark, board0, 'no board event between the order and the bell');
      assert.equal(seen('board'), board0 + 1, "one board event: the bell's");
      assert.ok(events.filter((e) => e.path.includes('/board/')).at(-1)!.data.includes('"lit"'));
      // The orders stream: nothing by the ready mark, and the one event that
      // tells k1's order is a change past the order's own -- the bell's --
      // however late an event the order's write sent would have come.
      assert.equal(ordersAtMark, orders0, 'no orders event by the ready mark');
      const told = events.filter((e) => e.path.includes('/orders/') && e.data.includes(key));
      assert.equal(told.length, 1, "k1's order told to k2 once");
      const seq = Number(/"seq":(\d+)/.exec(told[0].data)?.[1]);
      assert.ok(Number.isSafeInteger(ordered.seq), 'the order was answered with its change');
      assert.ok(seq > ordered.seq, `told at change ${seq}, the order's own ${ordered.seq}: before the bell`);
    } finally {
      b.close();
    }
  });

  test("a key another keeper used is a 409 to whoever takes it, and stops nobody's next order", async () => {
    const m = await h.match();
    const op = h.op(m.name);
    await op.call('bell');
    const [srcA, srcB] = m.fen.starts;
    const A = h.as(m.name, h.cluster.tokens.keeper('k1', 'A', m.name, 3600));
    const B = h.as(m.name, h.cluster.tokens.keeper('k2', 'B', m.name, 3600));
    const keyB = randomUUID();
    assert.equal(await status(B.run(ORDER, [keyB, 'k2', 1, srcB, neighbour(m, srcB)])), 200);
    await op.run("set match {ends_at: now()} where phase = 'play'");
    await op.call('bell');
    // Round 2: A takes B's key from round 1, which A can read now.
    const [seenB] = await A.rows("get orders select key where keeper = 'k2'");
    assert.equal(seenB.key, keyB);
    assert.equal(await status(A.run(ORDER, [keyB, 'k1', 2, srcA, neighbour(m, srcA)])), 409);
    assert.equal(await status(B.run(ORDER, [randomUUID(), 'k2', 2, srcB, neighbour(m, srcB, 1)])), 200);
    assert.equal(await status(A.run(ORDER, [randomUUID(), 'k1', 2, srcA, neighbour(m, srcA)])), 200);
    assert.deepEqual(await op.rows("get orders select keeper where key = $1", [keyB]), [{ keeper: 'k2' }]);
  });

  test('every order the policy admits is judged: 45 kinds of order, the heat on the board always the orders landed', async () => {
    const m = await h.match();
    const op = h.op(m.name);
    await op.call('bell');
    await op.run("set match {ends_at: now()} where phase = 'play'");
    await op.call('bell'); // round 2: a past round to name
    const A = h.as(m.name, h.cluster.tokens.keeper('k1', 'A', m.name, 3600));
    const [own, other] = m.fen.starts;
    const smoke = neighbour(m, own, 1);
    const lit = neighbour(m, own, 2);
    await op.run("set board {state: 'smoke'} where hex = $1", [smoke]);
    await op.run("set board {state: 'lit', owner: 'k2'} where hex = $1", [lit]);
    const pool = m.fen.hexes.find((x) => x.kind === 'pool')!.hex;
    const open = neighbour(m, own, 0);
    const far = m.fen.hexes.find((x) => x.kind === 'reed' && !m.fen.links.some(([a, b]) => a === own && b === x.hex) && x.hex !== own)!.hex;
    const statuses = new Map<number, number>();
    for (const round of [1, 2, 3]) {
      for (const src of [own, other, open]) {
        for (const dst of [open, lit, smoke, pool, far]) {
          const r = await refusal(A.run(ORDER, [randomUUID(), 'k1', round, src, dst]));
          statuses.set(r.status, (statuses.get(r.status) ?? 0) + 1);
          const [{ n }] = await op.rows('get orders select count(*) as n where round = 2');
          const heat = (await op.rows('get board select heat where heat >= 1')).reduce((s: number, c: { heat: number }) => s + c.heat, 0);
          assert.equal(heat, n, `round ${round}, ${src} to ${dst}: ${r.status}`);
        }
      }
    }
    // One landed (round 2, own lantern, open reed); everything else refused by `kindle` or by the one-a-round index.
    assert.equal(statuses.get(200), 1);
    assert.equal((statuses.get(412) ?? 0) + (statuses.get(409) ?? 0), 44);
    assert.equal((await op.rows('get orders')).length, 1);
  });

  test('a held bell before its moment is answered at the wait, having written nothing', async () => {
    const bell = h.as(m1.name, T.bell);
    const t0 = Date.now();
    const r = await bell.call('bell', null, { wait: 300 });
    assert.ok(Date.now() - t0 >= 300, 'held for its wait');
    // `bell` answers the row it wrote: none.
    assert.deepEqual(r.rows, []);
    assert.deepEqual((await bell.rows('get match select phase, round')).map((x: { phase: string; round: number }) => [x.phase, x.round]), [['play', 1]]);
    assert.equal((await h.op(m1.name).rows('get rounds')).length, 0);
  });

  test('past --request-rate a flooding keeper is answered 429, and the other keeper orders all the same', async () => {
    const m = await h.match();
    await h.op(m.name).call('bell');
    const A = h.as(m.name, h.cluster.tokens.keeper('k1', 'A', m.name, 3600));
    const B = h.as(m.name, h.cluster.tokens.keeper('k2', 'B', m.name, 3600));
    const flood = await Promise.all(Array.from({ length: 120 }, () => status(A.rows('get match'))));
    assert.ok(flood.filter((s) => s === 429).length > 0, 'some of the flood refused');
    const [, srcB] = m.fen.starts;
    assert.equal(await status(B.run(ORDER, [randomUUID(), 'k2', 1, srcB, neighbour(m, srcB)])), 200);
  });
});

describe('the wake grant', { timeout: 180_000 }, () => {
  test("without `kindle wake` a keeper's order is refused (403): no order lands unjudged", async () => {
    const dir = mkdtempSync(join(tmpdir(), 'wickfen-policy-'));
    const policy = join(dir, 'policy.txt');
    writeFileSync(policy, readFileSync(POLICY_FILE, 'utf8').replace(/^kindle\s+wake.*$/m, ''));
    const g = await harness({ policy });
    try {
      const m = await g.match();
      await g.op(m.name).call('bell');
      const [src] = m.fen.starts;
      const A = g.as(m.name, g.cluster.tokens.keeper('k1', 'A', m.name, 3600));
      assert.equal(await status(A.run(ORDER, [randomUUID(), 'k1', 1, src, neighbour(m, src)])), 403);
      assert.deepEqual(await g.op(m.name).rows('get orders'), []);
    } finally {
      await g.stop();
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
