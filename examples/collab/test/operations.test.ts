// Operations: a room moved between nodes and a node killed, each under
// eight browser replicas writing; a write resent after the server forgot
// its key; a room's streams quota met. Every node runs `--sync always`,
// so an answered write is on disk before its answer.
//
// What a test races, it holds: the move's install on the new node is kept
// back at a relay until every replica has met the frozen room's 503; the
// lost answers and their resends are kept at a relay in front of the
// router until the server has forgotten their keys.
import assert from 'node:assert/strict';
import { after, describe, test } from 'node:test';
import { edit, Pending, reseeded, stamp } from '../public/pending.js';
import {
  board, digest, http, inc, item, MemoryStorage, placement, recorder, replica, room, start, sync, until, WASM, Fennec,
  type Env, type Replica, type Room, type Sent,
} from './harness.ts';
import { Relay, type Seen } from './proxy.ts';

const envs: Env[] = [];
const relays: Relay[] = [];
const open: Replica[] = [];

after(async () => {
  for (const r of open) await r.db.close();
  for (const p of relays) await p.stop();
  for (const e of envs) await e.stop();
});

async function env(o: Parameters<typeof start>[0]): Promise<Env> {
  const e = await start({ sync: 'always', ...o });
  envs.push(e);
  return e;
}

async function rep(R: Room, sub: string, opts: Record<string, unknown> = {}): Promise<Replica> {
  const r = await replica(R, sub, opts);
  open.push(r);
  return r;
}

/** A card of `by`'s on `b`, landed and held under the server's id by its replica. */
async function card(R: Room, by: Replica, b: string, extra: Record<string, unknown> = {}) {
  const c = item(by.sub, b, 'card', extra);
  await by.db.from('items').insertNew(c);
  const id = (await R.rows('get items select id where key = $1', [c.key]))[0].id;
  await until(async () => (await by.db.from('items').where('key', c.key).first())?.id === id, `${by.sub} holds ${c.key}`);
  return c;
}

/**
 * People dragging their cards: each replica moves its own card, one drop
 * after another's answer, until `stop` (or `n` drops). Each answered
 * drop's stamp is kept: it is what must be on the server, once.
 */
function movers(reps: Replica[], keys: string[], n = Infinity) {
  let stopped = false;
  const answered: string[] = [];
  const failed: unknown[] = [];
  const runs = reps.map(async (r, i) => {
    for (let j = 0; j < n && !stopped; j++) {
      const op = stamp(r.sub);
      try {
        await r.db.from('items').where('key', keys[i]).update({ x: 10 + j, y: 20 + i, pos_op: op, pos_by: r.sub });
        answered.push(op);
      } catch (e) {
        failed.push(e);
        return;
      }
    }
  });
  return {
    answered,
    failed,
    done: Promise.all(runs),
    async stop() {
      stopped = true;
      await Promise.all(runs);
    },
  };
}

/** The feed's move lines on `b`: each landed drop's stamp, as often as it landed. */
async function moveLines(R: Room, b: string): Promise<string[]> {
  return (await R.rows("get activity select op where board = $1 and verb = 'moved' limit 100000", [b])).map((a) => a.op);
}

async function sameAsServer(R: Room, reps: Replica[], b: string) {
  const want = digest(await R.rows('get items where board = $1 limit 100000', [b]));
  for (const r of reps) {
    await r.db.pushed();
    await until(async () => digest(await r.db.from('items').where('board', b).rows()) === want, `${r.sub}'s replica equal to the server`);
  }
}

describe('operations', () => {
  test('1. a room moved between nodes under eight replicas of 200 drops each: every one met the frozen room\'s 503, waited it out, and every drop is on the server once', async () => {
    const E = await env({});
    const R = await room(E, 'moving');
    const eds = Array.from({ length: 8 }, (_, i) => `e${i + 1}`);
    await board(R, 'b1', { editors: eds, viewer: null });
    // A third node, which the router reaches through a relay: the move's
    // image install on it is kept back there, and while it waits the room
    // is frozen on its old node, so every write is answered 503.
    await E.cluster.startNode('n3');
    const toN3 = await new Relay(E.cluster.nodeUrl('n3')).start();
    relays.push(toN3);
    const added = await http(`${E.router}/_shard/nodes/n3`, {
      method: 'PUT',
      token: E.cfg.shardToken,
      body: { addr: new URL(toN3.url).host, token: E.cluster.adminToken('n3') },
    });
    assert.ok(added.status < 300, added.text);
    const from = await placement(E, R.tenant);
    assert.notEqual(from.node, 'n3');

    const recs = eds.map(() => recorder());
    const reps = await Promise.all(eds.map((s, i) => rep(R, s, { fetch: recs[i].fetch })));
    const cards = [];
    for (const r of reps) cards.push((await card(R, r, 'b1')).key);
    const w = movers(reps, cards, 200);
    await until(() => w.answered.length >= 400, '400 drops answered before the move', 60_000);

    const install = toN3.hold((s) => s.method === 'PUT' && s.path === `/_admin/tenants/${R.tenant}/file`);
    const moving = http(`${E.router}/_shard/tenants/${R.tenant}/move`, { token: E.cfg.shardToken, body: { to: 'n3' } });
    await install.arrived;
    const met = (rec: { writes: Sent[] }) => rec.writes.some((s) => s.status === 503 && s.retryAfter !== null && s.retryAfter > 0);
    await until(() => recs.every(met), 'every replica answered 503 with a Retry-After by the frozen room', 30_000);
    install.release();
    const moved = await moving;
    assert.equal(moved.status, 200, moved.text);
    await w.done;
    assert.deepEqual(w.failed, [], 'no drop refused');
    assert.equal(w.answered.length, 1600);
    assert.equal((await placement(E, R.tenant)).node, 'n3');

    // Each write the freeze refused went again under its key and was answered 200.
    for (const rec of recs) {
      const refusedKeys = rec.writes.filter((s) => s.status === 503).map((s) => s.key);
      for (const k of refusedKeys) assert.ok(rec.writes.some((s) => s.key === k && s.status === 200), `the 503'd write ${k} landed under its key`);
    }
    const rows = await R.rows('get items select key where board = $1 limit 100000', ['b1']);
    assert.equal(rows.length, 8);
    assert.equal(new Set(rows.map((r) => r.key)).size, 8);
    const lines = await moveLines(R, 'b1');
    assert.equal(lines.length, 1600, 'one feed line a drop');
    assert.deepEqual(new Set(lines), new Set(w.answered), 'the feed holds every answered drop');
    await sameAsServer(R, reps, 'b1');
    const n503 = recs.reduce((a, r) => a + r.writes.filter((s) => s.status === 503).length, 0);
    console.log(`  moved ${from.node} -> n3 under 8 replicas: 1 600 drops answered, ${n503} answered 503 during the freeze and sent again, none lost or doubled`);
  });

  test('2. the room\'s node killed under eight replicas: writes land on the promoted standby, none answered lost, none doubled, every replica equal to the server', async () => {
    // Nodes write only under the router's lease of a second; it fails a
    // silent node over once that has lapsed.
    const E = await env({ lease: 1 });
    const R = await room(E, 'killed');
    const eds = Array.from({ length: 8 }, (_, i) => `e${i + 1}`);
    await board(R, 'b2', { editors: eds, viewer: null });
    const reps = await Promise.all(eds.map((s) => rep(R, s)));
    const cards = [];
    for (const r of reps) cards.push((await card(R, r, 'b2')).key);
    const from = await placement(E, R.tenant);
    assert.ok(from.replica, 'the room has a standby');

    const w = movers(reps, cards);
    await until(() => w.answered.length >= 300, '300 drops before the kill', 60_000);
    const killedAt = performance.now();
    await E.cluster.killNode(from.node);
    const atKill = w.answered.length;
    await until(() => w.answered.length >= atKill + 300, '300 drops answered after the kill', 60_000);
    const outage = performance.now() - killedAt;
    await w.stop();
    assert.deepEqual(w.failed, [], 'no drop refused');

    assert.equal((await placement(E, R.tenant)).node, from.replica, 'promoted on its standby');
    const lines = await moveLines(R, 'b2');
    const there = new Set(lines);
    const lost = w.answered.filter((op) => !there.has(op));
    assert.equal(lost.length, 0, `answered and lost: ${lost.slice(0, 5)}`);
    assert.equal(lines.length, there.size, 'no drop landed twice');
    await sameAsServer(R, reps, 'b2');
    console.log(`  killed ${from.node}: ${w.answered.length} drops answered, none lost or doubled; writes answered again on ${from.replica} within ${outage.toFixed(0)} ms`);
  });

  test('3. past --idempotency-ttl: a compare-and-set resent is 412 and the reconcile marks it landed, an insert and a dot are 409 and spend nothing, a +1 counts twice', async () => {
    const E = await env({ nodeFlags: ['--idempotency-ttl', '2'] });
    const R = await room(E, 'forgot');
    await board(R, 'b3', { editors: ['ed1'], viewer: null });
    assert.equal((await R.call(R.tok('lead'), 'reveal', { board: 'b3' })).status, 200);
    assert.equal((await R.call(R.tok('lead'), 'open_vote', { board: 'b3', dots: 5, ends: new Date(Date.now() + 3_600_000).toISOString() })).status, 200);
    const relay = await new Relay(E.router).start();
    relays.push(relay);
    const A = await rep(R, 'ed1', { url: `${relay.url}/t/${R.tenant}` });
    const c = await card(R, A, 'b3');
    const keysKept = async () => (await R.rows('get _idempotency select at limit 100000')).length;

    /**
     * `write`'s answer lost after it ran, its resend kept back under the
     * same key until the server has forgotten every key, then let through.
     */
    async function pastTtl<T>(pick: (s: Seen) => boolean, write: () => Promise<T>): Promise<PromiseSettledResult<T>> {
      const l = relay.lose((s) => s.method === 'POST' && pick(s));
      const settled = write().then(
        (value) => ({ status: 'fulfilled', value }) as const,
        (reason) => ({ status: 'rejected', reason }) as const,
      );
      const first = await l.lost;
      const again = await l.resent;
      assert.equal(again.headers['idempotency-key'], first.headers['idempotency-key'], 'resent under its key');
      await until(async () => (await keysKept()) === 0, 'the server forgot the key', 15_000);
      l.release();
      return settled;
    }

    // A compare-and-set: the resend finds its own stamp, 412; the pending
    // store decides it landed, by the row's stamp.
    const store = new Pending(new MemoryStorage(), 'ttl');
    const ctx = { db: A.db, store, me: 'ed1', fresh: reseeded(A.db) };
    const row = await A.db.from('items').where('key', c.key).first();
    const casSettled = await pastTtl((s) => s.body.includes('text_op') && s.body.includes(c.key), () => edit(ctx, row, 'the words I wrote'));
    assert.equal(casSettled.status, 'fulfilled');
    const cas = (casSettled as PromiseFulfilledResult<any>).value;
    assert.equal(cas.landed, true, `the reconcile marked it landed: ${JSON.stringify(cas)}`);
    assert.equal(relay.statuses.get(412), 1, 'the resend was answered 412');
    assert.equal(store.list().length, 0, 'nothing left in the pending store');
    assert.equal((await R.rows("get activity where item = $1 and verb = 'edited'", [c.key])).length, 1, 'one edit line');

    // An insert: 409, the row stays, one feed line.
    const d = item('ed1', 'b3', 'card');
    const ins = await pastTtl((s) => s.body.includes(d.key), () => A.db.from('items').insertNew(d));
    assert.equal(ins.status, 'rejected');
    assert.equal((ins as PromiseRejectedResult).reason.status, 409);
    assert.equal((await R.rows('get items where key = $1', [d.key])).length, 1);
    assert.equal((await R.rows("get activity where item = $1 and verb = 'added'", [d.key])).length, 1);

    // A dot: 409, one spent, not two.
    const dot = item('ed1', 'b3', 'dot', { parent: c.key });
    const dt = await pastTtl((s) => s.body.includes(dot.key), () => A.db.from('items').insertNew(dot));
    assert.equal(dt.status, 'rejected');
    assert.equal((dt as PromiseRejectedResult).reason.status, 409);
    assert.equal((await R.rows('get allowances select dots where board = $1 and member = $2', ['b3', 'ed1']))[0].dots, 4);
    assert.equal((await R.rows("get activity where item = $1 and verb = 'voted'", [c.key])).length, 1);

    // A +1: not idempotent, so the resend past the TTL counts again (G18).
    const plus = await pastTtl((s) => s.body.includes('plus') && s.body.includes(c.key), () => A.db.from('items').where('key', c.key).update({ plus: inc(1) }));
    assert.equal(plus.status, 'fulfilled');
    assert.equal((await R.rows('get items select plus where key = $1', [c.key]))[0].plus, 2, 'one +1, counted twice');
    await sameAsServer(R, [A], 'b3');
  });

  test('4. a streams quota smaller than the replicas need: the next replica waits with quota "streams", and connects once a stream closed is let go', async () => {
    const E = await env({ plan: { streams: 2 } });
    const R = await room(E, 'narrow');
    await board(R, 'b4', { editors: ['ed1', 'ed2', 'ed3'], viewer: null });
    const A = await replica(R, 'ed1');
    const B = await rep(R, 'ed2');
    const C = await sync({
      url: R.base,
      local: await Fennec.open(WASM),
      leader: false,
      token: R.tok('ed3'),
      shapes: [{ collection: 'items', key: 'key' }],
    } as any);
    open.push({ db: C, refused: [], errors: [], sub: 'ed3' });
    await until(() => C.status()[0]?.quota === 'streams', 'the third replica told the streams quota');
    assert.equal(C.status()[0].connected, false);
    // A stream its client closed keeps its place in the quota until the
    // server next writes to it (README, Gaps found): the node's keep-alive
    // every 20 s, and through the router the router's write first. Each
    // card written here is such a write, so the closed stream is let go at
    // the next one rather than at a keep-alive.
    const t0 = performance.now();
    await A.db.close();
    let writes = 0;
    await until(async () => {
      if (C.status()[0]?.connected) return true;
      writes++;
      await R.op('insert items $1', [item('lead', 'b4', 'card')]);
      return false;
    }, 'the third replica connected once the closed stream was let go', 60_000);
    await C.ready();
    assert.equal(C.status()[0].quota, null);
    assert.ok(B.db.status()[0].connected);
    console.log(`  the third replica connected ${(performance.now() - t0).toFixed(0)} ms after a stream closed, ${writes} writes later`);
  });
});
