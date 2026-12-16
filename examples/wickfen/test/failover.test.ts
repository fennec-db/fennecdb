// Failover: 8 duels of replica bots on three west nodes, every tenant with
// a failover copy on another node (`--replicas`) and the router failing a
// node over on a 3-second lease (`--auto-failover 3`). Once every match has
// rung its third round, the node holding the most matches is killed with
// SIGKILL. The nodes run `--sync always`, under which a write is answered
// once its standby was sent it: an answered order is in the copy promoted.
// Every wait is for an event: a bellhouse's ring, the bots' `over`.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { wasmModule } from '../src/app.ts';
import { Bellhouse } from '../src/bell.ts';
import { BotHouse, type Played } from '../src/bots.ts';
import { MATCH_SCHEMA } from '../src/cluster.ts';
import { Gate } from '../src/gate.ts';
import { Heard, holdGames } from './games.ts';
import { harness, ROUTER, type Harness } from './harness.ts';

let h: Harness;
before(async () => {
  h = await harness({ nodes: 3, replicas: true, lease: 3, sync: 'always' });
});
after(async () => {
  await h?.stop();
});

describe('failover', { timeout: 300_000 }, () => {
  test('a node killed under 8 live matches: no answered order lost or applied twice, the late rounds rung, every match ended and settled', async (t) => {
    const MATCHES = 8;
    const ROUNDS = 14;
    const heard = new Heard();
    const gate = new Gate({
      router: h.router,
      routerToken: ROUTER,
      tokens: h.cluster.tokens,
      schema: MATCH_SCHEMA,
      len: 500,
      gatherMs: 1500,
      rounds: { duel: ROUNDS },
      wait: 5000,
    });
    await gate.start();
    const bells = ['a', 'b'].map((name) => new Bellhouse({ router: h.router, tokens: h.cluster.tokens, name, wait: 2000, onEvent: heard.bell }));
    for (const b of bells) b.start();
    const bots = new BotHouse({
      router: h.router,
      tokens: h.cluster.tokens,
      wasm: await wasmModule(),
      count: MATCHES * 2,
      mode: 'duel',
      matches: 1,
      check: true,
      wait: 5000,
      onEvent: (e) => {
        if (e.kind === 'over') heard.over({ bot: e.bot, match: e.match!, played: e.detail as Played });
      },
    });
    try {
      bots.start();
      // Every match in play, its third round rung.
      const third = () => new Set(heard.bells.filter((e) => e.kind === 'rang' && (e.round ?? 0) >= 3).map((e) => e.match));
      await heard.until(() => third().size === MATCHES, t.signal);
      const names = [...third()];
      const placed = (await (await h.cluster.shard('GET', '/_shard/tenants')).json()) as { name: string; node: string }[];
      const count = (n: string) => placed.filter((t) => names.includes(t.name) && t.node === n).length;
      const victim = h.cluster.nodeNames.reduce((a, b) => (count(b) > count(a) ? b : a));
      const moved = placed.filter((t) => t.node === victim).map((t) => t.name);
      assert.ok(count(victim) > 0);
      await h.cluster.kill(victim);
      // Every bot over, and every match settled and let be by a bellhouse.
      await heard.until(() => heard.overs.length === MATCHES * 2, t.signal);
      await heard.until(() => names.every((m) => heard.bells.some((e) => e.match === m && e.kind === 'done')), t.signal);
      // The killed node's tenants live elsewhere now.
      const now = (await (await h.cluster.shard('GET', '/_shard/tenants')).json()) as { name: string; node: string }[];
      for (const t of moved) assert.notEqual(now.find((x) => x.name === t)?.node, victim, `${t} failed over`);
      assert.deepEqual([...new Set(heard.overs.map((o) => o.match))].sort(), [...names].sort());
      const { orders, refused } = await holdGames(h, names, heard.overs);
      console.log(`failover: ${victim} killed holding ${moved.length} tenants; ${orders} orders landed, ${refused} refused`);
    } finally {
      bots.stop();
      await gate.stop();
      await Promise.all(bells.map((b) => b.stop()));
    }
  });
});
