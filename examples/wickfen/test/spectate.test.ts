// Spectators abroad, the settle into seasons, Live now and the retention
// sweep, over a cluster with a second region: west's nodes and router W,
// east's node e1 and router E (`--replica-of` W, `--near east`). Every read
// near is sent after a position named to it, and every wait is for an
// event -- an answer, a bellhouse's `settled`, a router listing a replica --
// never for a time.
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import type { Server } from 'node:http';
import { after, before, describe, test } from 'node:test';
import { Bellhouse, type BellEvent } from '../src/bell.ts';
import { churned, Gate } from '../src/gate.ts';
import { MATCH_SCHEMA } from '../src/cluster.ts';
import { wickfenServer } from '../src/server.ts';
import { after as afterPos, keyedBatch, positionOf, type Position } from '../src/position.ts';
import { placed, settle, settleLines } from '../src/settle.ts';
import { harness, ROUTER, type Harness, type MadeTest } from './harness.ts';

let h: Harness;
let app: Server;
let appUrl: string;
before(async () => {
  h = await harness({ nodes: 2, east: true });
  app = wickfenServer({ router: h.router, east: h.cluster.eastUrl, routerToken: ROUTER, tokens: h.cluster.tokens, len: 4000, gatherMs: 8000 });
  await new Promise<void>((r) => app.listen(0, '127.0.0.1', r));
  appUrl = `http://127.0.0.1:${(app.address() as { port: number }).port}`;
});
after(async () => {
  app?.closeAllConnections();
  await new Promise((r) => app?.close(r));
  await h?.stop();
});

/** A request by hand, for the headers the client keeps to itself; its rows and the position it names. */
async function ask(base: string, tenant: string, token: string, query: string, params: unknown[] = [], headers: Record<string, string> = {}) {
  const res = await fetch(`${base}/t/${tenant}/query`, {
    method: 'POST',
    headers: { authorization: `Bearer ${token}`, 'content-type': 'application/json', ...headers },
    body: JSON.stringify({ query, params }),
  });
  const body = (await res.json()) as unknown;
  const rows = (Array.isArray(body) ? body : (body as { rows?: unknown[] }).rows) as Record<string, unknown>[] | undefined;
  return { status: res.status, rows: rows ?? [], body, position: positionOf(res.headers) };
}

/** The bell rung now by the operator's hand, under the bell's token: the position its answer names. */
async function ringNow(m: MadeTest): Promise<Position> {
  await h.op(m.name).run("set match {ends_at: now()} where phase != 'over'");
  const r = await ask(h.router, m.name, h.cluster.tokens.bell(m.name), 'call bell');
  assert.equal(r.status, 200, JSON.stringify(r.body));
  assert.equal(r.rows.length, 1, 'the bell rang');
  return r.position!;
}


async function readReplicas(t: string): Promise<string[]> {
  const res = await h.cluster.shard('GET', `/_shard/tenants/${t}/read-replicas`);
  return ((await res.json()) as { read_replicas: { region: string }[] }).read_replicas.map((r) => r.region);
}

async function watchApi(match: string, near?: string) {
  const res = await fetch(`${appUrl}/api/watch`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ match, near }) });
  return { status: res.status, body: (await res.json()) as { token: string; db: string; near: string | null; match: string } };
}

/** A match listed, made and in play from round 1: the gather rung at once. */
async function playing(o: { last?: number } = {}): Promise<MadeTest> {
  const m = await h.match({ listed: true, last: o.last });
  await ringNow(m);
  return m;
}

/** Events as they come, and a wait for the first that passes `pred`. */
class Log {
  readonly events: BellEvent[] = [];
  #waiters: (() => void)[] = [];
  push = (e: BellEvent) => {
    this.events.push(e);
    for (const w of this.#waiters.splice(0)) w();
  };
  until(pred: (events: BellEvent[]) => boolean): Promise<void> {
    return new Promise((resolve) => {
      const look = () => (pred(this.events) ? resolve() : this.#waiters.push(look));
      look();
    });
  }
}

describe('spectators abroad', { timeout: 120_000 }, () => {
  test("a match's read replica in east is placed on its first spectator there, and only for a match the lobby lists", async () => {
    const m = await playing();
    assert.deepEqual(await readReplicas(m.name), [], 'none before a spectator');
    const home = await watchApi(m.name);
    assert.equal(home.status, 200);
    assert.equal(home.body.db, `/db/t/${m.name}`);
    assert.deepEqual(await readReplicas(m.name), [], 'a spectator at home places none');
    const first = await watchApi(m.name, 'east');
    assert.equal(first.status, 200);
    assert.equal(first.body.db, `/east/t/${m.name}`);
    assert.deepEqual(await readReplicas(m.name), ['east']);
    const second = await watchApi(m.name, 'east');
    assert.equal(second.status, 200);
    assert.notEqual(second.body.token, first.body.token, 'a token a spectator');
    // A tenant the lobby does not list is never placed, whatever a request names.
    const unlisted = await h.match();
    assert.equal((await watchApi(unlisted.name, 'east')).status, 404);
    assert.deepEqual(await readReplicas(unlisted.name), []);
    assert.equal((await watchApi('../lobby', 'east')).status, 400);
  });

  test('a marked read through router E never shows a match older than the bell it is sent after, and is answered near', async () => {
    const m = await playing({ last: 12 });
    await h.cluster.placeEast(m.name);
    const spec = h.cluster.tokens.spectator('v-1', m.name);
    const near0 = await h.cluster.nearReads();
    for (let i = 0; i < 6; i++) {
      const at = await ringNow(m);
      const [want] = await h.op(m.name).rows('get match select round, phase');
      const r = await ask(h.cluster.eastUrl, m.name, spec, 'get match select round, phase', [], afterPos(at, true));
      assert.equal(r.status, 200, JSON.stringify(r.body));
      assert.deepEqual(r.rows[0], want, `ring ${i + 1}: the replica's answer is the bell's or later`);
      // And the board with it: every hex the bell lit or smoked is so near.
      const homeBoard = await h.op(m.name).rows('get board select hex, state, owner order hex');
      const nearBoard = await ask(h.cluster.eastUrl, m.name, spec, 'get board select hex, state, owner order hex', [], afterPos(at, true));
      assert.deepEqual(nearBoard.rows, homeBoard);
    }
    // Each was answered by the replica in east, or -- where it could not reach
    // the bell's change in the wait -- home in its place: never as a tenant
    // with no replica there, and the first, at least, near.
    const near1 = await h.cluster.nearReads();
    assert.equal(near1.replica - near0.replica + (near1.fallback - near0.fallback), 12);
    assert.equal(near1.home, near0.home);
    assert.ok(near1.replica > near0.replica, 'the replica in east answered');
    // A read call too: `standings`, marked, is answered near, and a write so marked is refused.
    const st = await ask(h.cluster.eastUrl, m.name, spec, 'call standings', [], { 'fennec-read': 'replica' });
    assert.equal(st.status, 200);
    assert.deepEqual(st.rows, (await h.op(m.name).call('standings')).rows);
    const near2 = await h.cluster.nearReads();
    assert.equal(near2.replica - near1.replica + (near2.fallback - near1.fallback), 1);
    const bellNear = await ask(h.cluster.eastUrl, m.name, h.cluster.tokens.bell(m.name), 'call bell', [], { 'fennec-read': 'replica' });
    assert.equal(bellNear.status, 403, 'a write marked for a replica is refused, never landed');
  });

  test("a spectator abroad sees a round's orders only once its bell has rung", async () => {
    const m = await playing();
    await h.cluster.placeEast(m.name);
    const spec = h.cluster.tokens.spectator('v-2', m.name);
    const [k1, k2] = m.keepers;
    const order = (k: string, src: number) =>
      h.as(m.name, h.cluster.tokens.keeper(k, k.toUpperCase(), m.name, 600)).run(
        'insert orders {key: $1, keeper: $2, round: 1, src: $3, dst: $4}',
        [randomUUID(), k, src, m.fen.links.find(([a]) => a === src)![1]],
      );
    // Each keeper orders in round 1; a batch read at home names the tenant's position after both.
    await order(k1, m.fen.starts[0]);
    const { seq } = await h.op(m.name).batch([['get orders select key', []]] as never);
    const beforeBell = await ask(h.cluster.eastUrl, m.name, spec, 'get orders', [], afterPos({ seq: seq!, history: null }, true));
    assert.equal(beforeBell.status, 200);
    assert.deepEqual(beforeBell.rows, [], 'no order before the bell, near or not');
    await order(k2, m.fen.starts[1]);
    const rung = await ringNow(m);
    const afterBell = await ask(h.cluster.eastUrl, m.name, spec, 'get orders select keeper, round order keeper', [], afterPos(rung, true));
    assert.deepEqual(afterBell.rows, [{ keeper: k1, round: 1 }, { keeper: k2, round: 1 }]);
    const rounds = await ask(h.cluster.eastUrl, m.name, spec, 'get rounds select n', [], afterPos(rung, true));
    assert.deepEqual(rounds.rows, [{ n: 1 }]);
  });
});

describe('seasons', { timeout: 120_000 }, () => {
  test("two bellhouses settle a match once; the leaderboard read near after the settle's change holds every keeper's points", async () => {
    const m = await h.match({ mode: 'fen', listed: true, len: 150, last: 4, gatherMs: 200 });
    const log = new Log();
    const bells = ['a', 'b'].map((name) => new Bellhouse({ router: h.router, tokens: h.cluster.tokens, name, wait: 2000, onEvent: log.push }));
    for (const b of bells) b.start();
    await log.until((es) => ['a', 'b'].every((x) => es.some((e) => e.match === m.name && e.holder === x && e.kind === 'done')));
    await Promise.all(bells.map((b) => b.stop()));
    assert.equal(log.events.filter((e) => e.kind === 'error').length, 0, JSON.stringify(log.events.filter((e) => e.kind === 'error')));
    const settled = log.events.filter((e) => e.match === m.name && e.kind === 'settled');
    assert.ok(settled.length >= 1);
    // One settle landed: every keeper's result once, the match settled, each rating played once.
    const results = (await h.op('lobby').rows('get results select player, place, score, points where match = $1 order player', [m.name])) as {
      player: string;
      place: number;
      score: number;
      points: number;
    }[];
    assert.equal(results.length, 4);
    assert.deepEqual((await h.op('lobby').rows('get matches select phase where name = $1', [m.name])) as unknown[], [{ phase: 'settled' }]);
    // The places are the scores' (ties sharing one), and the points a fen pays by place.
    const pays = [5, 3, 1, 0];
    for (const r of results) {
      assert.equal(r.place, 1 + results.filter((x) => x.score > r.score).length);
      assert.equal(r.points, pays[r.place - 1]);
    }
    // The match row names the change the settle landed at, and a read near after it holds the points.
    const [row] = (await h.op(m.name).rows('get match select settled_seq, settled_history, ends_at')) as {
      settled_seq: number;
      settled_history: string;
      ends_at: string;
    }[];
    assert.ok(row.settled_seq > 0, 'the settle wrote its position into the match row');
    const player = h.cluster.tokens.player(results[0].player, 'K');
    const near = await ask(
      h.cluster.eastUrl,
      'lobby',
      player,
      'get ratings select player, points, played where season = $1 order player',
      [row.ends_at.slice(0, 7)],
      afterPos({ seq: row.settled_seq, history: row.settled_history }, true),
    );
    assert.equal(near.status, 200);
    const mine = near.rows.filter((r) => results.some((x) => x.player === r.player));
    assert.deepEqual(
      mine,
      results.map((r) => ({ player: r.player, points: r.points, played: 1 })),
    );
    // Settled again, as a bellhouse finding it unsettled would: the key
    // replays the first answer, and under another key -- the first lapsed --
    // the guard refuses it. Either way nothing is written twice.
    const keepers = (await h.op(m.name).rows('get keepers select sub, name order seat')) as { sub: string; name: string }[];
    const rows = placed('fen', keepers, (await h.op(m.name).call('standings')).rows as { owner: string; score: number }[]);
    const again = await settle(`${h.router}/t/lobby`, h.cluster.tokens.settle(), m.name, row.ends_at.slice(0, 7), rows);
    assert.ok(again.replayed || again.already);
    const lapsed = await keyedBatch(`${h.router}/t/lobby`, h.cluster.tokens.settle(), settleLines(m.name, row.ends_at.slice(0, 7), rows), `settle-${m.name}-again`);
    assert.equal(lapsed.status, 412);
    assert.equal((lapsed.body as { reason: string }).reason, 'settled already');
    assert.equal((await h.op('lobby').rows('get results where match = $1', [m.name])).length, 4, 'one result a keeper');
    assert.deepEqual(
      ((await h.op('lobby').rows('get ratings select played where player = $1', [results[0].player])) as { played: number }[]).map((r) => r.played),
      [1],
    );
    // Over, the bell's token may write the settle's position alone: any other field is refused.
    assert.equal(
      (await ask(h.router, m.name, h.cluster.tokens.bell(m.name), "set match {round: 99} where phase = 'over'")).status,
      403,
    );
  });

  test("a settled match's tenant is deleted once its retention passes, and its results stay", async () => {
    const m = await h.match({ listed: true, len: 150, last: 2, gatherMs: 100 });
    const log = new Log();
    const bell = new Bellhouse({ router: h.router, tokens: h.cluster.tokens, name: 'c', wait: 2000, onEvent: log.push });
    bell.start();
    await log.until((es) => es.some((e) => e.match === m.name && e.kind === 'done'));
    await bell.stop();
    const deleted: string[] = [];
    const keep = new Gate({ router: h.router, routerToken: ROUTER, tokens: h.cluster.tokens, schema: MATCH_SCHEMA, retainMs: 3_600_000 });
    assert.deepEqual(await keep.sweep(), [], 'kept within its hour');
    const gate = new Gate({ router: h.router, routerToken: ROUTER, tokens: h.cluster.tokens, schema: MATCH_SCHEMA, retainMs: 0, onDeleted: (n) => deleted.push(n) });
    assert.ok((await gate.sweep()).includes(m.name));
    assert.ok(deleted.includes(m.name));
    assert.equal((await h.cluster.shard('GET', `/_shard/tenants/${m.name}`)).status, 404, 'the tenant is gone');
    assert.deepEqual((await h.op('lobby').rows('get matches select phase where name = $1', [m.name])) as unknown[], [{ phase: 'deleted' }]);
    assert.equal((await h.op('lobby').rows('get results where match = $1', [m.name])).length, 2);
    assert.ok(!(await gate.sweep()).includes(m.name), 'swept once');
  });
});

describe('Live now', { timeout: 120_000 }, () => {
  test('equals a read of every match tenant, ordered by rounds left, and a tenant made or deleted mid-refresh is listed, never fails it', async () => {
    const gate = new Gate({ router: h.router, routerToken: ROUTER, tokens: h.cluster.tokens, schema: MATCH_SCHEMA, liveEvery: 0 });
    const made = await Promise.all(Array.from({ length: 6 }, (_, i) => h.match({ last: 16 }).then(async (m) => {
      if (i < 5) await h.op(m.name).run("set match {phase: 'play', round: $1}", [1 + i * 3]);
      return m;
    })));
    // Brute force: every m-* tenant the router lists, read one by one.
    const brute = async () => {
      const tenants = ((await (await h.cluster.shard('GET', '/_shard/tenants')).json()) as { name: string }[])
        .map((t) => t.name)
        .filter((n) => n.startsWith('m-'));
      const rows: { name: string; round: number; left: number }[] = [];
      for (const t of tenants) {
        for (const r of (await h.op(t).rows("get match select round, last - round as left where phase = 'play'")) as { round: number; left: number }[]) {
          rows.push({ name: t, round: r.round, left: r.left });
        }
      }
      return rows.sort((a, b) => a.left - b.left || a.name.localeCompare(b.name)).slice(0, 20);
    };
    const refresh = await gate.refreshLive();
    assert.deepEqual(refresh.failed, []);
    const want = await brute();
    assert.ok(want.length >= 5);
    assert.deepEqual(refresh.rows.map((r) => ({ name: r.name, round: r.round, left: r.left })), want);
    const cached = (await h.op('lobby').rows('get live select name, round, left order left, name')) as unknown[];
    assert.deepEqual(cached, want, "the lobby's cache is the query's answer");
    assert.ok(!refresh.rows.some((r) => r.name === made[5].name), 'a match still gathering is not live');

    // Churn: a match made and one deleted at a time, while the gate refreshes.
    let stop = false;
    let churned_ = 0;
    const churn = (async () => {
      while (!stop) {
        const m = await h.match();
        await h.cluster.shard('DELETE', `/_shard/tenants/${m.name}`).then((r) => r.body?.cancel());
        churned_++;
      }
    })();
    const failures = [];
    let refreshes = 0;
    try {
      // Until a refresh met a tenant coming or going, at most 400 refreshes.
      while (refreshes < 400 && !failures.length) {
        const r = await gate.refreshLive();
        refreshes++;
        failures.push(...r.failed);
      }
    } finally {
      stop = true;
      await churn;
    }
    assert.ok(failures.length > 0, `no refresh of ${refreshes} met a tenant made or deleted (${churned_} churned)`);
    assert.deepEqual(failures.filter((f) => !churned(f)), [], 'every failure is a tenant coming or going');
    assert.equal(gate.liveStats.partialOther, 0);
    assert.ok(gate.liveStats.churn >= 1);
    // Quiet again, the cache is the brute force's once more.
    await gate.refreshLive();
    assert.deepEqual((await h.op('lobby').rows('get live select name, round, left order left, name')) as unknown[], await brute());
  });
});
