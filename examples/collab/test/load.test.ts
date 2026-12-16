// Load, sized for CI: twenty people on one board, each holding the two
// streams a page holds -- four on full `sync()` replicas, sixteen on the
// HTTP client's subscriptions -- beating their cursors at 5 Hz while each
// makes 100 drops, 20 edits (30% on four hot cards), six dots on an
// allowance of five and ten +1s, and goes offline for 20 to 60 of its own
// operations at a point a seeded generator picks (LOAD_SEED). It counts
// operations and never runs for a time; then it holds what a room must:
// no typed text lost, no item twice, every answered change on the server
// once with its feed line, every replica equal to the server, the dots
// and the +1s adding up, every refusal the server answered reaching the
// code that made the write, and no 5xx.
//
// Every bot reaches the router through the relay (test/proxy.ts), which
// counts the answers the server gave.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { connect, type FennecHttp } from '@fennecdb/web';
import { edit, Pending, stamp } from '../public/pending.js';
import { board, digest, inc, item, MemoryStorage, replica, room, start, until, type Env, type Replica, type Room } from './harness.ts';
import { Relay } from './proxy.ts';

const BOTS = 20;
const SYNCED = 4;
const DROPS = 100;
const EDITS = 20;
const HOT = 4;
const DOTS = 5;
const PLUSES = 10;
const SEED = Number(process.env.LOAD_SEED ?? 20261216);

/** mulberry32: the same plan for the same seed. */
function rng(seed: number) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** What the bots' code was told: refusals by status, and the writes that landed. */
class Told {
  refused = new Map<number, number>();
  edits = 0;
  drops: string[] = [];
  pluses = 0;
  dots = 0;
  note(e: any) {
    const s = e?.status;
    if (s === 403 || s === 409 || s === 412) this.refused.set(s, (this.refused.get(s) ?? 0) + 1);
  }
  total() {
    return [...this.refused.values()].reduce((a, b) => a + b, 0);
  }
}

/**
 * A database handle whose every write's promise is watched: a refusal it
 * rejects with, and an edit (`text_op` in its patch) that lands, are told.
 * The page's own pending.js runs over it unchanged.
 */
function watched<T extends object>(db: T, told: Told): T {
  const wrap = (o: any): any =>
    new Proxy(o, {
      get(t, k) {
        const v = Reflect.get(t, k, t);
        if (typeof v !== 'function') return v;
        return (...args: unknown[]) => {
          const r = v.apply(t, args);
          if (r instanceof Promise) {
            const edits = k === 'update' && typeof args[0] === 'object' && args[0] !== null && 'text_op' in (args[0] as object);
            return r.then(
              (x) => {
                if (edits) told.edits++;
                return x;
              },
              (e) => {
                told.note(e);
                throw e;
              },
            );
          }
          return r && typeof r === 'object' && (typeof r.where === 'function' || typeof r.from === 'function') ? wrap(r) : r;
        };
      },
    });
  return wrap(db);
}

interface Bot {
  sub: string;
  told: Told;
  store: Pending;
  card: string;
  rep?: Replica;
  client: FennecHttp;
  streams: (() => void)[];
  tokens: string[];
  offline: boolean;
}

let env: Env;
let R: Room;
let relay: Relay;
const bots: Bot[] = [];

before(async () => {
  env = await start();
  relay = await new Relay(env.router).start();
  R = await room(env, 'busy');
});

after(async () => {
  for (const b of bots) {
    for (const s of b.streams) s();
    b.rep?.db.close();
  }
  await relay?.stop();
  await env?.stop();
});

describe('load', () => {
  test(`twenty people at once, offline in turns (seed ${SEED}): nothing typed lost, nothing twice, every replica the server's`, async () => {
    const random = rng(SEED);
    const pick = <T>(a: T[]): T => a[Math.floor(random() * a.length)];
    const subs = Array.from({ length: BOTS }, (_, i) => `b${String(i + 1).padStart(2, '0')}`);
    await board(R, 'b1', { editors: subs, viewer: null });
    assert.equal((await R.call(R.tok('lead'), 'reveal', { board: 'b1' })).status, 200);
    const hot = Array.from({ length: HOT }, () => item('lead', 'b1', 'card', { body: 'hot card' }));
    assert.equal((await R.op('insert items $1', [hot])).status, 200);
    const v = await R.call(R.tok('lead'), 'open_vote', { board: 'b1', dots: DOTS, ends: new Date(Date.now() + 3_600_000).toISOString() });
    assert.equal(v.status, 200, v.text);
    const url = `${relay.url}/t/${R.tenant}`;

    // Each person's card, and the two streams a page holds.
    for (const [i, sub] of subs.entries()) {
      const told = new Told();
      const rep = i < SYNCED ? await replica(R, sub, { url }) : undefined;
      const client = connect(url, { token: R.tok(sub) });
      const c = item(sub, 'b1', 'card', { body: `the card of ${sub}` });
      if (rep) await rep.db.from('items').insertNew(c);
      else await client.withIdempotencyKey(`load-${c.key}`).from('items').insertNew(c);
      bots.push({ sub, told, store: new Pending(new MemoryStorage(), sub), card: c.key, rep, client, streams: [], tokens: [], offline: false });
    }
    const cards = [...hot.map((h) => h.key), ...bots.map((b) => b.card)];
    let items = 0;
    const subscribe = (b: Bot) => {
      if (!b.rep) b.streams.push(b.client.subscribe('items', { board: 'eq.b1' }, () => items++, { onError: () => {} }));
      b.streams.push(b.client.subscribe('cursors', { board: 'eq.b1' }, () => {}, { onError: () => {} }));
    };
    for (const b of bots) subscribe(b);
    // A replica's drop reaches the server only through a row it holds.
    for (const b of bots.filter((x) => x.rep)) {
      await until(async () => (await b.rep!.db.from('items').where('board', 'b1').count()) === cards.length, `${b.sub} holds every card`);
    }
    const streamsWanted = BOTS * 2;
    await until(() => relay.streams((s) => s.path.includes('/changes')) >= streamsWanted, `${streamsWanted} streams open`, 30_000);

    // Cursors at 5 Hz, one beat in flight, none while offline.
    let beating = true;
    let beats = 0;
    const beaters = bots.map(async (b) => {
      while (beating) {
        if (!b.offline) {
          await b.client
            .from('cursors')
            .upsert({ member: b.sub, board: 'b1', name: b.sub, color: '#888', x: beats % 900, y: 300, drag: null, dx: 0, dy: 0, drafts: 0, seen: new Date() }, { x: beats % 900, seen: new Date() })
            .then(() => beats++, () => {});
        }
        await new Promise((r) => setTimeout(r, 200));
      }
    });

    let pluses = 0;
    const run = async (b: Bot, botNo: number) => {
      const ops: string[] = [
        ...Array<string>(DROPS).fill('drop'),
        ...Array<string>(EDITS).fill('edit'),
        ...Array<string>(DOTS + 1).fill('dot'),
        ...Array<string>(PLUSES).fill('plus'),
      ];
      for (let i = ops.length - 1; i > 0; i--) {
        const j = Math.floor(random() * (i + 1));
        [ops[i], ops[j]] = [ops[j], ops[i]];
      }
      const span = 20 + Math.floor(random() * 41);
      const from = Math.floor(random() * (ops.length - span));
      const plan = ops.map((op) => ({ op, card: op === 'edit' && random() < 0.3 ? pick(hot).key : op === 'edit' ? b.card : pick(cards), front: random() < 0.5 }));
      const db = b.rep ? watched(b.rep.db as object, b.told) : null;
      const http = watched(b.client as object, b.told);
      let waiting: Promise<unknown>[] = [];
      const deferred: (() => Promise<unknown>)[] = [];
      let x = 0;
      for (let i = 0; i < plan.length; i++) {
        if (i === from) {
          b.offline = true;
          if (b.rep) b.rep.db.setOnline(false);
          else for (const s of b.streams.splice(0)) s();
        }
        const { op, card, front } = plan[i];
        const key = (k: string) => `load-${k}`;
        const go = (): Promise<unknown> => {
          if (op === 'drop') {
            const pos = stamp(b.sub);
            x += 7;
            const patch = { x, y: 40 * botNo, pos_op: pos, pos_by: b.sub };
            const w = db ? (db as any).from('items').where('key', card).update(patch) : (http as any).withIdempotencyKey(key(pos)).from('items').where('key', card).update(patch);
            return w.then(() => b.told.drops.push(pos));
          }
          if (op === 'edit') {
            const token = `t${b.sub}x${i}`;
            b.tokens.push(token);
            const ctx = { db: db ?? http, store: b.store, me: b.sub };
            return (async () => {
              const row = await ((db ?? http) as any).from('items').where('key', card).first();
              const base = row.body ?? '';
              return edit(ctx, row, front ? `${token} ${base}` : `${base} ${token}`);
            })();
          }
          if (op === 'dot') {
            const d = item(b.sub, 'b1', 'dot', { parent: card });
            const w = db ? (db as any).from('items').insertNew(d) : (http as any).withIdempotencyKey(key(d.key)).from('items').insertNew(d);
            return w.then(() => b.told.dots++);
          }
          const w = db ? (db as any).from('items').where('key', card).update({ plus: inc(1) }) : (http as any).withIdempotencyKey(key(stamp(b.sub))).from('items').where('key', card).update({ plus: inc(1) });
          return w.then(() => pluses++);
        };
        // Offline, a replica's writes wait in its queue; a page without one
        // makes its changes once it is back.
        if (b.offline && !b.rep) deferred.push(go);
        else if (b.offline) waiting.push(go().catch(() => {}));
        else await go().catch(() => {});
        if (i === from + span - 1) {
          b.offline = false;
          if (b.rep) b.rep.db.setOnline(true);
          else subscribe(b);
          for (const g of deferred.splice(0)) await g().catch(() => {});
          await Promise.all(waiting);
          waiting = [];
        }
      }
      await Promise.all(waiting);
      if (b.rep) await b.rep.db.pushed();
    };
    const t0 = performance.now();
    await Promise.all(bots.map((b, i) => run(b, i)));
    const took = performance.now() - t0;
    beating = false;
    await Promise.all(beaters);

    // No typed text lost: each edit's words are in an edit the feed holds, or in a note kept.
    // Compared as whole words: a token is a prefix of others (`tb01x7` of
    // `tb01x77`), so a substring would hide the loss of the shorter one.
    const words = (texts: unknown[]) => new Set(texts.flatMap((t) => String(t ?? '').split(/\s+/)));
    const edited = await R.rows("get activity select body, op where board = 'b1' and verb = 'edited' limit 100000");
    const feedWords = words(edited.map((e) => e.body));
    const lost: string[] = [];
    let noted = 0;
    for (const b of bots) {
      const kept = b.store.list().filter((e) => e.note || e.lost || e.removed);
      noted += kept.length;
      const keptWords = words(kept.map((e) => e.mine));
      for (const t of b.tokens) if (!feedWords.has(t) && !keptWords.has(t)) lost.push(t);
    }
    assert.deepEqual(lost, [], 'no typed text lost');

    // No item twice.
    const rows = await R.rows("get items where board = 'b1' limit 100000");
    assert.equal(new Set(rows.map((r) => r.key)).size, rows.length, 'no key twice');

    // Every answered drop on the server, once; feed lines equal the landed changes.
    const moved = (await R.rows("get activity select op where board = 'b1' and verb = 'moved' limit 100000")).map((a) => a.op);
    const drops = bots.flatMap((b) => b.told.drops);
    assert.equal(drops.length, BOTS * DROPS, 'every drop answered');
    assert.deepEqual(new Set(moved), new Set(drops), 'the feed holds the answered drops');
    assert.equal(moved.length, drops.length, 'one feed line a drop');
    const landedEdits = bots.reduce((a, b) => a + b.told.edits, 0);
    assert.equal(edited.length, landedEdits, 'one feed line an edit that landed');

    // The dots: spent and left are the allowance, for each person.
    const dotRows = rows.filter((r) => r.kind === 'dot' && !r.gone_at);
    const left = await R.rows("get allowances select member, dots where board = 'b1' limit 1000");
    for (const b of bots) {
      const spent = dotRows.filter((d) => d.author === b.sub).length;
      const has = left.find((a) => a.member === b.sub)?.dots;
      assert.equal(spent + has, DOTS, `${b.sub}: ${spent} spent and ${has} left`);
      assert.equal(spent, b.told.dots, `${b.sub}: every dot told landed is on the board`);
    }
    const voted = await R.rows("get activity select item where board = 'b1' and verb = 'voted' limit 100000");
    assert.equal(voted.length, dotRows.length);

    // +1s: what landed is what the cards hold.
    assert.equal(rows.reduce((a, r) => a + (r.plus ?? 0), 0), pluses, '+1s landed are the +1s held');

    // Every replica equal to the server.
    const want = digest(rows);
    for (const b of bots.filter((x) => x.rep)) {
      await until(async () => digest(await b.rep!.db.from('items').where('board', 'b1').rows()) === want, `${b.sub}'s replica equal to the server`, 30_000);
    }

    // Every refusal the server answered reached the code that wrote it; no 5xx.
    const answered = (s: number) => relay.statuses.get(s) ?? 0;
    const told = bots.reduce((a, b) => a + b.told.total(), 0);
    assert.equal(told, answered(403) + answered(409) + answered(412), `refusals told: ${told}; answered: ${JSON.stringify([...relay.statuses])}`);
    const fives = [...relay.statuses.keys()].filter((s) => s >= 500);
    assert.deepEqual(fives, [], 'no 5xx');
    assert.equal(relay.statuses.get(0) ?? 0, 0, 'no answer lost by the relay');
    console.log(
      `  ${BOTS} people, ${BOTS * (DROPS + EDITS + DOTS + 1 + PLUSES)} operations in ${(took / 1000).toFixed(1)} s: ${drops.length} drops, ${landedEdits} edits landed (${noted} kept as notes), ` +
        `${dotRows.length} dots, ${pluses} +1s, ${beats} cursor beats, ${items} item events; answers ${JSON.stringify(Object.fromEntries(relay.statuses))}`,
    );
  });
});
