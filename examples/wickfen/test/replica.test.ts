// Prediction and reconciliation, on real `sync()` replicas in Node -- the
// page's own client, the browser module read from disk. A keeper's order is
// an optimistic insert: local at once, then judged by `kindle`, and put
// back with the server's reason when refused.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { Fennec, sync, type FennecSync } from '@fennecdb/web';
import { wasmModule } from '../src/app.ts';
import { REASONS } from '../src/model.ts';
import { harness, type Harness, type MadeTest } from './harness.ts';

let h: Harness;
let wasm: WebAssembly.Module;
before(async () => {
  h = await harness();
  wasm = await wasmModule();
});
after(async () => {
  await h?.stop();
});

const SHAPES = [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }];

interface Refused {
  status: number;
  reason?: string;
}

/** A keeper's replica, every refusal kept, its writes sent through `fetch`. */
async function replica(m: MadeTest, keeper: string, fetch: typeof globalThis.fetch = globalThis.fetch) {
  const refused: Refused[] = [];
  const db: FennecSync = await sync({
    url: `${h.router}/t/${m.name}`,
    token: h.cluster.tokens.keeper(keeper, keeper, m.name, 3600),
    local: await Fennec.open(wasm),
    leader: false,
    shapes: SHAPES,
    fetch,
    onRefused: (e) => refused.push(e.reason === undefined ? { status: e.status } : { status: e.status, reason: e.reason }),
  });
  await db.ready();
  return { db, refused };
}

/** A match in its first round, ten minutes long. */
async function playing(): Promise<MadeTest> {
  const m = await h.match();
  await h.op(m.name).call('bell');
  return m;
}

/** Waits until `query` on the replica's own rows passes `pred`: a live query, so on the event, not a timer. */
function until<T>(db: FennecSync, query: string, pred: (rows: T[]) => boolean): Promise<T[]> {
  return new Promise((resolve) => {
    const stop = db.live(query, (rows: T[]) => {
      if (!pred(rows)) return;
      queueMicrotask(() => stop());
      resolve(rows);
    });
  });
}

/** A fetch that holds each write (a POST with an Idempotency-Key) until `release()`. */
function holdingWrites() {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  const fetch: typeof globalThis.fetch = async (url, init) => {
    if (init?.method === 'POST' && (init.headers as Record<string, string>)?.['idempotency-key']) await gate;
    return globalThis.fetch(url, init);
  };
  return { fetch, release };
}

describe('the replica', { timeout: 180_000 }, () => {
  test('an order is local before the server answers, and the server holds the same once pushed', async () => {
    const m = await playing();
    const hold = holdingWrites();
    const { db, refused } = await replica(m, 'k1', hold.fetch);
    try {
      const [src] = m.fen.starts;
      const dst = m.fen.links.find(([a]) => a === src)![1];
      const sent = db.from('orders').insertNew({ keeper: 'k1', round: 1, src, dst });
      // The write is held before it reaches the server: what is local now is the prediction.
      assert.equal((await db.from('orders').rows()).length, 1);
      assert.equal((await h.op(m.name).rows('get orders')).length, 0);
      hold.release();
      await sent;
      await db.pushed();
      assert.deepEqual(refused, []);
      const server = await h.op(m.name).rows('get orders select key, keeper, round, src, dst');
      const local = await db.from('orders').rows();
      assert.deepEqual(local.map(({ id: _id, ...o }) => o), server);
      const [cell] = await h.op(m.name).rows('get board select heat, by where hex = $1', [dst]);
      assert.deepEqual(cell, { heat: 1, by: 'k1' });
    } finally {
      db.close();
    }
  });

  test("each guard's refusal reaches onRefused with its reason, and the replica ends where the server is", async () => {
    const m = await playing();
    const { db, refused } = await replica(m, 'k1');
    try {
      const [mine, theirs] = m.fen.starts;
      const linked = (a: number) => m.fen.links.filter(([x]) => x === a).map(([, b]) => b);
      // A neighbour made k2's lantern by the operator: closed to k1.
      const taken = linked(mine)[1];
      await h.op(m.name).run("set board {state: 'lit', owner: 'k2'} where hex = $1", [taken]);
      await until<{ state: string }>(db, `get board select state where hex = ${taken}`, (rows) => rows[0]?.state === 'lit');
      const far = m.fen.hexes.find((x) => x.kind === 'reed' && !linked(mine).includes(x.hex) && x.hex !== mine)!;
      const tries = [
        { round: 2, src: mine, dst: linked(mine)[0], reason: REASONS.bell },
        { round: 1, src: theirs, dst: linked(theirs)[0], reason: REASONS.lantern },
        { round: 1, src: mine, dst: far.hex, reason: REASONS.beside },
        { round: 1, src: mine, dst: taken, reason: REASONS.closed },
      ];
      for (const t of tries) await db.from('orders').insertNew({ keeper: 'k1', round: t.round, src: t.src, dst: t.dst }).catch(() => {});
      await db.pushed();
      assert.deepEqual(refused, tries.map((t) => ({ status: 412, reason: t.reason })));
      assert.deepEqual(await db.from('orders').rows(), []);
      assert.deepEqual(await h.op(m.name).rows('get orders'), []);
      const local = (await db.from('board').rows()).map(({ id: _id, ...c }) => c);
      const server = await h.op(m.name).rows('get board select hex, q, r, kind, value, state, owner, changed_in order hex');
      assert.deepEqual(local.sort((a, b) => (a.hex as number) - (b.hex as number)), server);
      assert.equal(local.some((c) => 'heat' in c || 'by' in c), false, 'the withheld fields never reach the replica');
    } finally {
      db.close();
    }
  });

  test('a second order in the round is a 409, put back; the ready mark reaches the other keeper', async () => {
    const m = await playing();
    const a = await replica(m, 'k1');
    const b = await replica(m, 'k2');
    try {
      const [src] = m.fen.starts;
      const [d1, d2] = m.fen.links.filter(([x]) => x === src).map(([, y]) => y);
      await a.db.from('orders').insertNew({ keeper: 'k1', round: 1, src, dst: d1 });
      await a.db.from('orders').insertNew({ keeper: 'k1', round: 1, src, dst: d2 }).catch(() => {});
      await a.db.pushed();
      assert.deepEqual(a.refused.map((r) => r.status), [409]);
      assert.equal((await a.db.from('orders').rows()).length, 1);
      // k2 is told that k1 has ordered -- the public mark -- and not where.
      await until<{ ordered: number }>(b.db, "get keepers select ordered where sub = 'k1'", (rows) => rows[0]?.ordered === 1);
      assert.deepEqual(await b.db.from('orders').rows(), []);
    } finally {
      a.db.close();
      b.db.close();
    }
  });

  test('an answer lost after the server wrote: sent again under its key, replayed, and kindled once', async () => {
    const m = await playing();
    let dropped = 0;
    const replayed: string[] = [];
    const lossy: typeof globalThis.fetch = async (url, init) => {
      const res = await globalThis.fetch(url, init);
      const write = init?.method === 'POST' && (init.headers as Record<string, string>)?.['idempotency-key'];
      if (write && dropped === 0) {
        dropped++;
        await res.arrayBuffer();
        throw new TypeError('fetch failed: the answer was lost');
      }
      if (write) replayed.push(res.headers.get('idempotent-replayed') ?? 'none');
      return res;
    };
    const { db, refused } = await replica(m, 'k1', lossy);
    try {
      const [src] = m.fen.starts;
      const dst = m.fen.links.find(([a]) => a === src)![1];
      await db.from('orders').insertNew({ keeper: 'k1', round: 1, src, dst });
      await db.pushed();
      assert.equal(dropped, 1);
      assert.deepEqual(replayed, ['true']);
      assert.deepEqual(refused, []);
      assert.equal((await h.op(m.name).rows('get orders')).length, 1);
      const [cell] = await h.op(m.name).rows('get board select heat where hex = $1', [dst]);
      assert.equal(cell.heat, 1, 'kindle ran once');
    } finally {
      db.close();
    }
  });
});
