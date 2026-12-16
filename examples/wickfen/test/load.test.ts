// Load: 8 four-keeper matches of 12 rounds of 400 ms on three nodes, each
// seat a bot playing through a `sync()` replica, two bellhouses -- one
// killed with SIGKILL at round 6 -- and the gate, every request of them
// through a proxy that loses 5% of the answers after the node wrote them.
// Every wait is for an event: the bots' `over`, the bellhouse's lines.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { wasmModule } from '../src/app.ts';
import { BotHouse, type Played } from '../src/bots.ts';
import { MATCH_SCHEMA } from '../src/cluster.ts';
import { Gate } from '../src/gate.ts';
import { bellProcesses, Heard, holdGames } from './games.ts';
import { harness, ROUTER, type Harness } from './harness.ts';
import { DroppingProxy } from './proxy.ts';

let h: Harness;
let proxy: DroppingProxy;
before(async () => {
  h = await harness({ nodes: 3 });
  proxy = new DroppingProxy(h.router, 0.05);
  await proxy.start();
});
after(async () => {
  await proxy?.stop();
  await h?.stop();
});

describe('load', { timeout: 300_000 }, () => {
  test('8 matches of 4 replica bots through a proxy losing 5% of answers: every order landed or refused once, every round rung once, every match settled once', async (t) => {
    const MATCHES = 8;
    const ROUNDS = 12;
    const heard = new Heard();
    const made: string[] = [];
    const gateErrors: string[] = [];
    const gate = new Gate({
      router: proxy.url,
      routerToken: ROUTER,
      tokens: h.cluster.tokens,
      schema: MATCH_SCHEMA,
      len: 400,
      gatherMs: 1500,
      rounds: { fen: ROUNDS },
      wait: 5000,
      onMatch: (m) => made.push(m.name),
      onError: (e) => gateErrors.push(String((e as Error).message ?? e)),
    });
    await gate.start();
    const bells = bellProcesses(h, proxy.url, ['a', 'b'], heard.bell);
    const bots = new BotHouse({
      router: proxy.url,
      tokens: h.cluster.tokens,
      wasm: await wasmModule(),
      count: MATCHES * 4,
      mode: 'fen',
      matches: 1,
      check: true,
      wait: 5000,
      onEvent: (e) => {
        if (e.kind === 'over') heard.over({ bot: e.bot, match: e.match!, played: e.detail as Played });
      },
    });
    try {
      bots.start();
      // Round 6 rung anywhere: bellhouse `a` is killed, and `b` rings on alone.
      await heard.until(() => heard.bells.some((e) => e.kind === 'rang' && e.round === 6), t.signal);
      bells[0].p.kill('SIGKILL');
      await bells[0].exited;
      // Every bot over (its orders answered, its board compared), every match settled by `b`.
      await heard.until(() => heard.overs.length === MATCHES * 4, t.signal);
      const names = [...new Set(heard.overs.map((o) => o.match))];
      assert.equal(names.length, MATCHES);
      await heard.until(() => names.every((m) => heard.bells.some((e) => e.holder === 'b' && e.match === m && e.kind === 'done')), t.signal);
      const { orders, refused } = await holdGames(h, names, heard.overs);
      // 96 rounds rung, each once (holdGames: 1..12 a match).
      assert.equal(names.length * ROUNDS, 96);
      // The loss happened: answers were cut, and nothing above came out otherwise.
      assert.ok(proxy.dropped > 0, 'no answer was lost');
      const share = proxy.dropped / (proxy.dropped + proxy.passed);
      assert.ok(share > 0.02 && share < 0.1, `lost ${(share * 100).toFixed(1)}%`);
      assert.ok(orders > MATCHES * 4 * 3, `${orders} orders landed`);
      console.log(
        `load: ${names.length} matches, ${orders} orders landed, ${refused} refused, ${proxy.dropped} of ${proxy.dropped + proxy.passed} answers lost, ` +
          `${gate.liveStats.refreshes} Live now refreshes, ${gateErrors.length} gate errors`,
      );
    } finally {
      bots.stop();
      await gate.stop();
      for (const { p, exited } of bells) {
        p.kill('SIGTERM');
        await exited;
      }
    }
  });
});
