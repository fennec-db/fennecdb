// Matchmaking and a match's life: tickets stamped by the server's clock,
// the gate's held quorum claim, players' held joins, a gate stopped between
// its claim and `ready`, and a visitor alone seated beside a bot.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { wasmModule } from '../src/app.ts';
import { Bellhouse, type BellEvent } from '../src/bell.ts';
import { BotHouse } from '../src/bots.ts';
import { MATCH_SCHEMA } from '../src/cluster.ts';
import { Gate, newMatchName, type MadeMatch } from '../src/gate.ts';
import { Tokens } from '../src/tokens.ts';
import { until } from './games.ts';
import { harness, refusal, ROUTER, status, type Harness } from './harness.ts';
import { DroppingProxy } from './proxy.ts';

let h: Harness;
before(async () => {
  h = await harness();
});
after(async () => {
  await h?.stop();
});

const JOIN = "set tickets {state: 'joined'} where player = $1 and state = 'ready' returning match";

function player(sub: string) {
  return h.as('lobby', h.cluster.tokens.player(sub, sub.toUpperCase()));
}

/** A gate whose matches are handed to `made` as it makes them. */
function gate(made: MadeMatch[], extra: Partial<ConstructorParameters<typeof Gate>[0]> = {}) {
  let wake = () => {};
  const g = new Gate({
    router: h.router,
    routerToken: ROUTER,
    tokens: h.cluster.tokens,
    schema: MATCH_SCHEMA,
    len: 600_000,
    gatherMs: 600_000,
    wait: 5000,
    onError: (e) => console.error('gate:', e),
    onMatch: (m) => {
      made.push(m);
      wake();
    },
    ...extra,
  });
  const next = (n: number) =>
    new Promise<void>((r) => {
      wake = () => made.length >= n && r();
      wake();
    });
  return { g, next };
}

/** Waits for `keeper`'s order of `round` in `match`: an event that must come, bounded so a failure ends. */
async function ordered(match: string, keeper: string, round: number) {
  const t0 = Date.now();
  while (!(await h.op(match).rows('get orders select round where keeper = $1 and round = $2', [keeper, round])).length) {
    if (Date.now() - t0 > 20_000) throw new Error(`timed out waiting for ${keeper}'s order in round ${round}`);
    await new Promise((r) => setTimeout(r, 10));
  }
}

/** Clears the lobby's tickets between tests: each test starts with an empty queue. */
async function clearQueue() {
  await h.op('lobby').run("del tickets where state = 'waiting' or state = 'matched' or state = 'ready' or state = 'joined'");
}

describe('matchmaking', { timeout: 180_000 }, () => {
  test('four tickets make one match, in the order the server stamped them; the fifth waits; every player is seated', async () => {
    await clearQueue();
    const made: MadeMatch[] = [];
    const { g, next } = gate(made);
    try {
      await g.start();
      const subs = ['p-a', 'p-b', 'p-c', 'p-d', 'p-e'];
      // Each holds its join before the gate can seat it: answered by the gate's `ready`.
      const joins: Promise<{ rows: unknown[] }>[] = [];
      for (const s of subs) {
        await player(s).call('queue', { mode: 'fen' });
        if (s !== 'p-e') joins.push(player(s).run(JOIN, [s], { wait: 20_000 }) as Promise<{ rows: unknown[] }>);
        if (s === 'p-d') await next(1);
      }
      const [m] = made;
      assert.equal(made.length, 1);
      assert.deepEqual(m.keepers.map((k) => k.sub), ['p-a', 'p-b', 'p-c', 'p-d']);
      const seated = await Promise.all(joins);
      assert.deepEqual(seated.map((r) => r.rows), subs.slice(0, 4).map(() => [{ match: m.name }]));
      assert.deepEqual(await h.op('lobby').rows("get tickets select player where state = 'waiting'"), [{ player: 'p-e' }]);
      // The match: four keepers by seat, its row in the lobby, waiting for its gather to end.
      assert.deepEqual(
        (await h.op(m.name).rows('get keepers select sub, seat order seat')).map((k: { sub: string }) => k.sub),
        ['p-a', 'p-b', 'p-c', 'p-d'],
      );
      assert.deepEqual(await h.op(m.name).rows('get match select phase, round, mode'), [{ phase: 'gather', round: 0, mode: 'fen' }]);
      assert.deepEqual(await h.op('lobby').rows('get matches select mode, phase where name = $1', [m.name]), [{ mode: 'fen', phase: 'playing' }]);
      // A seated player queues again once their match is theirs: the joined ticket goes first.
      assert.equal(await status(player('p-a').call('queue', { mode: 'duel' })), 200);
      // The fifth stops waiting.
      await player('p-e').call('leave');
      assert.deepEqual(await h.op('lobby').rows("get tickets where player = 'p-e'"), []);
    } finally {
      await g.stop();
    }
  });

  test('a second ticket is a 409; a bad mode a 400; a leave after the claim is "already matched"', async () => {
    await clearQueue();
    const p = player('p-f');
    await p.call('queue', { mode: 'duel' });
    assert.equal(await status(p.call('queue', { mode: 'duel' })), 409);
    assert.equal(await status(player('p-g').call('queue', { mode: 'chess' })), 400);
    await h.op('lobby').run("set tickets {state: 'matched', match: 'm-000000000001'} where player = 'p-f'");
    assert.deepEqual(await refusal(p.call('leave')), { status: 412, reason: 'already matched' });
  });

  test('a leave racing the claim lands whole either way', async () => {
    await clearQueue();
    const made: MadeMatch[] = [];
    const { g } = gate(made);
    try {
      await g.start();
      await player('p-h').call('queue', { mode: 'duel' });
      const [, left] = await Promise.all([player('p-i').call('queue', { mode: 'duel' }), refusal(player('p-h').call('leave'))]);
      const tickets = await h.op('lobby').rows('get tickets select player, state order player');
      if (left.status === 200) {
        // The leave first: p-h is gone, p-i waits alone, no match.
        assert.deepEqual(tickets, [{ player: 'p-i', state: 'waiting' }]);
      } else {
        // The claim first: both are matched together, the leave refused.
        assert.deepEqual(left, { status: 412, reason: 'already matched' });
        assert.deepEqual(new Set(tickets.map((t: { state: string }) => t.state)).size, 1);
        assert.notEqual(tickets[0].state, 'waiting');
      }
    } finally {
      await g.stop();
    }
  });

  test('`expire` drops a ticket waiting three minutes, and its player queues again', async () => {
    await clearQueue();
    await player('p-j').call('queue', { mode: 'duel' });
    await player('p-k').call('queue', { mode: 'duel' });
    await h.op('lobby').run("set tickets {at: now() - 200000} where player = 'p-j'");
    await h.op('lobby').call('expire');
    assert.deepEqual(await h.op('lobby').rows('get tickets select player'), [{ player: 'p-k' }]);
    assert.equal(await status(player('p-j').call('queue', { mode: 'duel' })), 200);
  });

  test('a gate stopped between its claim and `ready` is finished by the next: each claimed ticket in exactly one match', async () => {
    await clearQueue();
    for (const s of ['p-l', 'p-m']) await player(s).call('queue', { mode: 'duel' });
    // The claim, as the stopped gate made it, and its tenant made; then it stopped.
    const name = newMatchName();
    const gateDb = h.as('lobby', h.cluster.tokens.gate());
    await gateDb.run(
      "set tickets {state: 'matched', match: $1} where state = 'waiting' and mode = 'duel' order at limit 2 require 2 returning player",
      [name],
    );
    assert.equal((await h.cluster.shard('PUT', `/_shard/tenants/${name}`, { schema: MATCH_SCHEMA, region: 'west' })).status, 201);
    const made: MadeMatch[] = [];
    const { g } = gate(made);
    assert.equal(await g.recover(), 1);
    // Twice: the PUT is a 409, the seed replayed under its key, the lobby's row a 409 -- all passed over.
    await g.finish(name, 'duel');
    assert.deepEqual(made.map((m) => m.name), [name, name]);
    assert.deepEqual(
      (await h.op(name).rows('get keepers select sub order seat')).map((k: { sub: string }) => k.sub),
      ['p-l', 'p-m'],
    );
    assert.equal((await h.op(name).rows('get match')).length, 1);
    assert.deepEqual(await h.op('lobby').rows("get tickets select player, state, match where match = $1 order player", [name]), [
      { player: 'p-l', state: 'ready', match: name },
      { player: 'p-m', state: 'ready', match: name },
    ]);
    assert.equal((await h.op('lobby').rows('get matches where name = $1', [name])).length, 1);
  });

  test('a visitor alone is seated beside a bot, and the bot plays every round', async () => {
    await clearQueue();
    const last = 3;
    const made: MadeMatch[] = [];
    // Each round is held open (the gate's ten minutes) until the bot's order
    // for it is in, then ended by the server's clock: its `ends_at` moved to
    // now, which wakes the bellhouse's held bell. Rounds of a second raced
    // the bot's order -- a think of up to half the round, then its trip --
    // against the bell, and one after it is refused (`the bell has rung`): a
    // round with no order of the bot's. Under CI's load the order was in up
    // to 605 ms after its round's bell.
    const { g, next } = gate(made, { gatherMs: 500, rounds: { duel: last } });
    const bells: BellEvent[] = [];
    let over = () => {};
    const bellhouse = new Bellhouse({
      router: h.router,
      tokens: h.cluster.tokens,
      wait: 3000,
      onEvent: (e) => {
        bells.push(e);
        if (e.kind === 'done') over();
      },
    });
    const bots = new BotHouse({ router: h.router, tokens: h.cluster.tokens, wasm: await wasmModule(), count: 3, think: 0 });
    try {
      await g.start();
      bellhouse.start();
      bots.start();
      await player('p-visitor').call('queue', { mode: 'duel' });
      const seated = (await player('p-visitor').run(JOIN, ['p-visitor'], { wait: 20_000 })) as { rows: { match: string }[] };
      await next(1);
      const m = made[0];
      assert.equal(seated.rows[0].match, m.name);
      assert.equal(m.keepers.length, 2);
      const bot = m.keepers.find((k) => k.sub.startsWith('bot-'))!;
      assert.ok(bot, 'a bot took the other seat');
      // Only one bot queued: the other two stayed idle.
      assert.equal(bots.bots.filter((b) => b.state !== 'idle').length, 1);
      for (let round = 1; round <= last; round++) {
        await ordered(m.name, bot.sub, round);
        const ended = await h.op(m.name).run("set match {ends_at: now()} where phase = 'play' and round = $1", [round]);
        assert.equal(ended.count, 1, `round ${round} in play, ended by the server's clock`);
      }
      await new Promise<void>((r) => {
        over = () => bells.some((e) => e.kind === 'done' && e.match === m.name) && r();
        over();
      });
      const orders = await h.op(m.name).rows('get orders select round where keeper = $1 order round', [bot.sub]);
      assert.deepEqual(orders.map((o: { round: number }) => o.round), [1, 2, 3], 'the bot ordered in every round');
      const [{ lanterns }] = await h.op(m.name).rows("get board select count(*) as lanterns where owner = $1 and state = 'lit'", [bot.sub]);
      assert.equal(lanterns, 1 + last, 'and, unopposed, lit a lantern each');
    } finally {
      bots.stop();
      await Promise.all([g.stop(), bellhouse.stop()]);
    }
  });

  test('a bot whose ticket a match left ready plays that match, and a visitor alone is seated all the same', async () => {
    await clearQueue();
    const made: MadeMatch[] = [];
    const { g, next } = gate(made);
    const events: { bot: string; kind: string; match?: string }[] = [];
    let wake = () => {};
    const until = (done: () => boolean) =>
      new Promise<void>((r) => {
        wake = () => done() && r();
        wake();
      });
    const bots = new BotHouse({
      router: h.router,
      tokens: h.cluster.tokens,
      wasm: await wasmModule(),
      count: 3,
      onEvent: (e) => {
        events.push(e);
        wake();
      },
    });
    try {
      await g.start();
      // What a house restarted between the gate's `ready` and its bot's join
      // leaves: bot-1's ticket ready for a match it never joined. A second
      // `queue` is a 409, and `leave` a 412.
      for (const s of ['p-gone', 'bot-1']) await player(s).call('queue', { mode: 'duel' });
      await next(1);
      const old = made[0];
      assert.deepEqual(await h.op('lobby').rows("get tickets select state, match where player = 'bot-1'"), [{ state: 'ready', match: old.name }]);
      await h.op(old.name).run("set match {phase: 'over'}");
      bots.start();
      await player('p-v').call('queue', { mode: 'duel' });
      const seated = (await player('p-v').run(JOIN, ['p-v'], { wait: 20_000 })) as { rows: { match: string }[] };
      assert.equal(seated.rows.length, 1, 'the visitor was seated');
      await next(2);
      const m = made[1];
      assert.equal(seated.rows[0].match, m.name);
      const bot = m.keepers.find((k) => k.sub.startsWith('bot-'))!;
      assert.ok(bot, 'a bot took the other seat');
      assert.ok(events.some((e) => e.bot === 'bot-1' && e.kind === 'playing' && e.match === old.name), 'bot-1 joined the match its ticket was ready for');
      assert.deepEqual(events.filter((e) => e.kind === 'error'), []);
      await h.op(m.name).run("set match {phase: 'over'}");
      await until(() => events.some((e) => e.bot === bot.sub && e.kind === 'over' && e.match === m.name));
    } finally {
      bots.stop();
      await g.stop();
    }
  });

  test("a bot whose seating join's answer is lost, and then its ticket read's, plays the match the join seated it in", async (t) => {
    await clearQueue();
    const made: MadeMatch[] = [];
    const { g, next } = gate(made);
    // The bot alone goes through the proxy, which loses two answers after
    // the lobby wrote them: the bot's join that seated it, and the read of
    // its ticket that follows. Given up, that read once sent the bot to
    // `queue` again, which deleted its joined ticket: the match went on a
    // keeper short.
    const lost: string[] = [];
    const proxy = new DroppingProxy(h.router, 0, (sent, answer) => {
      const seating = sent.includes("{state: 'joined'}") && /"match":"[^"]/.test(answer);
      const ticket = lost.includes('join') && sent.includes('get tickets select state, match');
      const what = seating ? 'join' : ticket ? 'read' : null;
      if (!what || lost.includes(what)) return false;
      lost.push(what);
      return true;
    });
    await proxy.start();
    const events: { bot: string; kind: string; match?: string }[] = [];
    const waiters: (() => void)[] = [];
    const bots = new BotHouse({
      router: proxy.url,
      tokens: h.cluster.tokens,
      wasm: await wasmModule(),
      count: 1,
      wait: 5000,
      onEvent: (e) => {
        events.push(e);
        for (const w of waiters.splice(0)) w();
      },
    });
    try {
      await g.start();
      bots.start();
      await player('p-y').call('queue', { mode: 'duel' });
      const seated = (await player('p-y').run(JOIN, ['p-y'], { wait: 20_000 })) as { rows: { match: string }[] };
      assert.equal(seated.rows.length, 1, 'the visitor was seated');
      await next(1);
      const m = made[0];
      assert.deepEqual(m.keepers.map((k) => k.sub).sort(), ['bot-1', 'p-y']);
      // The bot's next step either way: it plays, or it errs and queues again.
      await until(() => events.some((e) => e.kind === 'playing' || e.kind === 'error'), waiters, t.signal);
      assert.deepEqual(lost, ['join', 'read'], 'both answers were lost');
      assert.deepEqual(
        events.filter((e) => e.kind === 'playing' || e.kind === 'error').map((e) => [e.kind, e.match]),
        [['playing', m.name]],
      );
      await h.op(m.name).run("set match {phase: 'over'}");
      await until(() => events.some((e) => e.kind === 'over' && e.match === m.name), waiters, t.signal);
    } finally {
      bots.stop();
      await g.stop();
      await proxy.stop();
    }
  });

  test('a bot refused tries again a second later, never at once', async () => {
    await clearQueue();
    class Lapsed extends Tokens {
      override player(sub: string, name: string): string {
        return this.mint({ sub, name, tenant: 'lobby', role: 'player' }, -60);
      }
    }
    const errors: number[] = [];
    let wake = () => {};
    const bots = new BotHouse({
      router: h.router,
      tokens: new Lapsed(h.cluster.tokens.key),
      wasm: await wasmModule(),
      count: 1,
      onEvent: (e) => {
        if (e.kind !== 'error') return;
        errors.push(performance.now());
        wake();
      },
    });
    try {
      bots.start();
      await player('p-w').call('queue', { mode: 'duel' });
      await new Promise<void>((r) => {
        wake = () => errors.length >= 3 && r();
        wake();
      });
      const gaps = errors.slice(1).map((t, i) => Math.round(t - errors[i]));
      assert.ok(gaps.every((ms) => ms >= 900), `the gaps between refused tries, in ms: ${gaps.join(', ')}`);
    } finally {
      bots.stop();
    }
  });
});
