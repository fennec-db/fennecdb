// Correctness: what a board does when many people write it at once,
// offline, twice, or after a reload. One cluster for the file; each test a
// board of its own. Every wait is for an event -- a replica's row, a
// stream's change at a `Fennec-Seq`, `pushed()`, a refusal -- bounded only
// so a failure ends.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { echoed, edit, EDITED, faceDown, insertCard, Pending, reconcile, reseeded, REVEALED, stamp } from '../public/pending.js';
import { insertMany, poster } from '../src/seed.ts';
import {
  board, expr, Gate, inc, item, MemoryStorage, recorder, replica, room, settle, start, Stream, until,
  type Env, type Replica, type Room,
} from './harness.ts';

let env: Env;
let R: Room;
const open: Replica[] = [];
const streams: Stream[] = [];

before(async () => {
  env = await start();
  R = await room(env, 'dune');
});

after(async () => {
  for (const s of streams) s.close();
  for (const r of open) await r.db.close();
  await env?.stop();
});

async function rep(sub: string, opts: Record<string, unknown> = {}): Promise<Replica> {
  const r = await replica(R, sub, opts);
  open.push(r);
  return r;
}

function stream(path: string, sub: string): Stream {
  const s = new Stream(`${R.base}/${path}`, R.tok(sub));
  streams.push(s);
  return s;
}

const row = async (key: string) => (await R.rows('get items where key = $1', [key]))[0];
const local = (r: Replica, key: string) => r.db.from('items').where('key', key).first() as Promise<any>;
const ctxOf = (r: Replica, store: Pending) => ({ db: r.db, store, me: r.sub });
const pending = (name: string) => new Pending(new MemoryStorage(), name);
/** The page's `landed`: the feed's own record of an edit. */
const landedIn = (r: Replica) => async (k: string, op: string) =>
  (await r.db.remote.rows('get activity select op where item = $1 and op = $2 limit 1', [k, op])).length > 0;

/**
 * A card on `b`, landed and echoed: every replica given holds it under the
 * server's id, so a `require` reaches it (G8: until the echo the writer's
 * replica holds it under a temporary id no guard may name).
 */
async function card(by: Replica, b: string, extra: Record<string, unknown> = {}, ...also: Replica[]) {
  const c = item(by.sub, b, 'card', extra);
  await by.db.from('items').insertNew(c);
  const id = (await row(c.key)).id;
  for (const r of [by, ...also]) await until(async () => (await local(r, c.key))?.id === id, `${r.sub} has ${c.key}`);
  return c;
}

async function voting(b: string, dots = 5, ends = new Date(Date.now() + 3_600_000)) {
  assert.equal((await R.call(R.tok('lead'), 'reveal', { board: b })).status, 200);
  const v = await R.call(R.tok('lead'), 'open_vote', { board: b, dots, ends: ends.toISOString() });
  assert.equal(v.status, 200, v.text);
}

describe('board', () => {
  test('1. a drop is in the dropper\'s replica before its answer, and in another\'s at the write\'s Fennec-Seq', async () => {
    await board(R, 'b1');
    const rec = recorder();
    const A = await rep('ed1', { fetch: rec.fetch });
    const B = await rep('ed2');
    const c = await card(A, 'b1', {}, B);
    const changes = stream('items/changes?board=eq.b1', 'ed2');
    await changes.opened;
    const op = stamp('ed1');
    const p = A.db.from('items').where('key', c.key).update({ x: 512, y: 384, pos_op: op, pos_by: 'ed1' });
    assert.equal((await local(A, c.key)).x, 512, 'optimistic: in the replica before the answer');
    assert.equal(await p, 1);
    const seq = rec.writes.at(-1)!.seq;
    assert.ok(seq > 0);
    await until(async () => (await local(B, c.key)).x === 512, 'B has the drop');
    assert.ok(B.db.status()[0].cursor >= seq, 'B holds the change the write numbered');
    const ev = await until(() => changes.of('change').find((e) => e.puts.some((r: any) => r.key === c.key && r.x === 512)), 'the drop on the stream');
    assert.equal(ev.seq, seq, 'the change is the one the write\'s Fennec-Seq names');
  });

  test('2. two replicas drop one card: every replica and the server end at the later-answered drop', async () => {
    await board(R, 'b2');
    const ra = recorder();
    const rb = recorder();
    const A = await rep('ed1', { fetch: ra.fetch });
    const B = await rep('ed2', { fetch: rb.fetch });
    const c = await card(A, 'b2', {}, B);
    const before = [ra.writes.length, rb.writes.length];
    await Promise.all([
      A.db.from('items').where('key', c.key).update({ x: 100, y: 100, pos_op: stamp('ed1'), pos_by: 'ed1' }),
      B.db.from('items').where('key', c.key).update({ x: 900, y: 900, pos_op: stamp('ed2'), pos_by: 'ed2' }),
    ]);
    const sa = ra.writes[before[0]].seq;
    const sb = rb.writes[before[1]].seq;
    assert.notEqual(sa, sb);
    const want = sa > sb ? 100 : 900;
    assert.equal((await row(c.key)).x, want);
    await until(async () => (await local(A, c.key)).x === want && (await local(B, c.key)).x === want, 'both replicas at the later drop');
  });

  test('3. eight replicas edit one card from one stamp: one lands, seven are refused and put back', async () => {
    const eds = Array.from({ length: 8 }, (_, i) => `e${i}`);
    await board(R, 'b3', { editors: eds });
    const reps = await Promise.all(eds.map((e) => rep(e)));
    const c = await card(reps[0], 'b3', {}, ...reps);
    const outcome = await settle(
      reps.map((r) =>
        r.db.from('items').where('key', c.key).where('text_op', c.text_op)
          .update({ body: `by ${r.sub}`, text_op: stamp(r.sub), text_by: r.sub }, { require: 1, reason: EDITED }),
      ),
    );
    assert.equal(outcome.ok, 1);
    assert.deepEqual(outcome.reasons, Array(7).fill(EDITED));
    const server = await row(c.key);
    for (const r of reps) {
      await until(async () => (await local(r, c.key)).text_op === server.text_op, `${r.sub} equals the server`);
      assert.equal((await local(r, c.key)).body, server.body);
    }
  });

  test('4. clean merge: two offline edits of different words both survive, as two feed lines', async () => {
    await board(R, 'b4');
    const A = await rep('ed1');
    const B = await rep('ed2');
    const c = await card(A, 'b4', { body: 'the quick brown fox jumps over the dog' }, B);
    A.db.setOnline(false);
    B.db.setOnline(false);
    const sa = pending('a4');
    const sb = pending('b4');
    const pa = edit(ctxOf(A, sa), c, 'the slow brown fox jumps over the dog');
    const pb = edit(ctxOf(B, sb), c, 'the quick brown fox jumps over the lazy dog');
    A.db.setOnline(true);
    assert.deepEqual(await pa, { landed: true, op: (await row(c.key)).text_op });
    B.db.setOnline(true);
    const rb = (await pb) as any;
    assert.equal(rb.landed, true);
    assert.equal(rb.merged, true);
    assert.equal((await row(c.key)).body, 'the slow brown fox jumps over the lazy dog');
    assert.equal((await R.rows("get activity where item = $1 and verb = 'edited'", [c.key])).length, 2);
    assert.equal(sb.list().length, 0, 'the pending store emptied');
  });

  test('5. conflicting merge: a note with mine, theirs and base; the store keeps my text', async () => {
    await board(R, 'b5');
    const A = await rep('ed1');
    const B = await rep('ed2');
    const c = await card(A, 'b5', { body: 'ship the importer on friday' }, B);
    B.db.setOnline(false);
    const sb = pending('b5');
    const pb = edit(ctxOf(B, sb), c, 'ship the importer on monday');
    await edit(ctxOf(A, pending('a5')), c, 'ship the importer on thursday');
    B.db.setOnline(true);
    const r = (await pb) as any;
    assert.ok(r.note, JSON.stringify(r));
    assert.equal(r.note.mine, 'ship the importer on monday');
    assert.equal(r.note.theirs, 'ship the importer on thursday');
    assert.equal(r.note.base, 'ship the importer on friday');
    assert.deepEqual(r.note.conflicts, [{ mine: 'monday', base: 'friday', theirs: 'thursday' }]);
    assert.equal(sb.forCard(c.key).mine, 'ship the importer on monday');
    assert.equal((await row(c.key)).body, 'ship the importer on thursday');
  });

  test('6. refused after a reload: the reconcile at pushed() merges from the pending store', async () => {
    await board(R, 'b6');
    const A = await rep('ed1');
    const storage = new MemoryStorage();
    const key = `rookery:dune:ed2:${Math.random()}`;
    const B = await replica(R, 'ed2', { persist: key });
    const c = await card(A, 'b6', { body: 'alpha beta gamma delta' });
    await until(async () => await local(B, c.key), 'B has the card');
    B.db.setOnline(false);
    edit(ctxOf(B, new Pending(storage, 'p6')), c, 'alpha beta gamma epsilon').catch(() => {});
    await edit(ctxOf(A, pending('a6')), c, 'omega beta gamma delta');
    await B.db.close();
    // The reopened replica's stream is held: what the shape reseeds after
    // pushed() comes only once the reconcile asks the server for the row's
    // stamp, as the page's `fresh` does (F7). A reconcile that read the
    // replica at once would merge over the row it held before the reload.
    const gate = new Gate();
    gate.held = true;
    const B2 = await rep('ed2', { persist: key, fetch: gate.fetch });
    const asked = Date.now();
    await B2.db.pushed();
    assert.equal(B2.refused.length, 1);
    assert.equal(B2.refused[0].reason, EDITED);
    assert.equal(B2.refused[0].status, 412);
    assert.equal('params' in B2.refused[0], false, 'a refusal after a reload carries no values (G11)');
    gate.onAsk = (body) => body.includes('get items select text_op') && gate.release();
    const ctx = { db: B2.db, store: new Pending(storage, 'p6'), me: 'ed2', fresh: reseeded(B2.db) };
    const out = await reconcile(ctx, landedIn(B2), asked).finally(() => gate.release());
    assert.equal(out.merged.length, 1, JSON.stringify(out));
    assert.equal(B2.refused.length, 1, 'merged over the server\'s stamp: nothing more refused');
    assert.equal((await row(c.key)).body, 'omega beta gamma epsilon');
  });

  test('7. undo: mine goes back; refused once another moved it; a group all or none; redo; a removal undone', async () => {
    await board(R, 'b7');
    const A = await rep('ed1');
    const B = await rep('ed2');
    const c = await card(A, 'b7', { x: 10, y: 10 }, B);
    const items = (r: Replica) => r.db.from('items');
    // Each undo and redo first waits until the replica holds the stamp it is
    // guarded on, as the page's `back` does (`echoed`, G20): an older echo of
    // mine, come down the stream after a newer write was answered, rolls the
    // row back in the replica, whose own check then refuses the `require` --
    // the redo under load, "unmet: moved since", nothing sent.
    const mine = async (k: string, field: string, op: string) =>
      assert.equal((await echoed(A.db, k, field, op, 'ed1', 15_000))?.[field], op, `A holds ${field} ${op}`);
    const op1 = stamp('ed1');
    await items(A).where('key', c.key).update({ x: 300, y: 300, pos_op: op1, pos_by: 'ed1' });
    await mine(c.key, 'pos_op', op1);
    const op2 = stamp('ed1');
    assert.equal(await items(A).where('key', c.key).where('pos_op', op1).update({ x: 10, y: 10, pos_op: op2, pos_by: 'ed1' }, { require: 1, reason: 'moved since' }), 1);
    assert.equal((await row(c.key)).x, 10);
    // Redo: the undo's own stamp guards it.
    await mine(c.key, 'pos_op', op2);
    const op3 = stamp('ed1');
    assert.equal(await items(A).where('key', c.key).where('pos_op', op2).update({ x: 300, y: 300, pos_op: op3, pos_by: 'ed1' }, { require: 1, reason: 'moved since' }), 1);
    // Another's move in between: the undo is refused, the card stays theirs.
    const op4 = stamp('ed2');
    await items(B).where('key', c.key).update({ x: 700, y: 700, pos_op: op4, pos_by: 'ed2' });
    await until(async () => (await local(A, c.key)).pos_op === op4, 'A sees B\'s move');
    await assert.rejects(items(A).where('key', c.key).where('pos_op', op3).update({ x: 10, y: 10, pos_op: stamp('ed1'), pos_by: 'ed1' }, { require: 1, reason: 'moved since' }), (e: any) => e.reason === 'moved since');
    assert.equal((await row(c.key)).x, 700);
    // A group: three cards moved by one op; one moved by B since; the undo moves none.
    const g = [await card(A, 'b7', { x: 0, y: 0 }, B), await card(A, 'b7', { x: 0, y: 0 }, B), await card(A, 'b7', { x: 0, y: 0 }, B)];
    const keys = g.map((x) => x.key);
    const gop = stamp('ed1');
    assert.equal(await items(A).where('key', 'in', keys).update({ x: expr('x + ?', 50), y: expr('y + ?', 50), pos_op: gop, pos_by: 'ed1' }), 3);
    await until(async () => (await local(B, keys[1])).pos_op === gop, 'B sees the group move');
    await items(B).where('key', keys[1]).update({ x: 999, pos_op: stamp('ed2'), pos_by: 'ed2' });
    await until(async () => (await local(A, keys[1])).x === 999, 'A sees B\'s move of one');
    await assert.rejects(
      items(A).where('pos_op', gop).update({ x: expr('x - ?', 50), y: expr('y - ?', 50), pos_op: stamp('ed1'), pos_by: 'ed1' }, { require: 3, reason: 'some of these moved since' }),
      (e: any) => e.reason === 'some of these moved since',
    );
    assert.deepEqual((await R.rows('get items select x where key in $1 order key', [[keys[0], keys[2]]])).map((r: any) => r.x), [50, 50]);
    // A removal undone over its own stamp.
    const g1 = stamp('ed1');
    await items(A).where('key', c.key).update({ gone_at: new Date(), gone_op: g1, gone_by: 'ed1' });
    assert.ok((await row(c.key)).gone_at);
    await mine(c.key, 'gone_op', g1);
    assert.equal(await items(A).where('key', c.key).where('gone_op', g1).update({ gone_at: null, gone_op: stamp('ed1'), gone_by: 'ed1' }, { require: 1, reason: 'restored or removed since' }), 1);
    assert.equal((await row(c.key)).gone_at, null);
    assert.deepEqual((await R.rows("get activity select verb where item = $1 and verb in ['removed', 'restored'] order at", [c.key])).map((r: any) => r.verb), ['removed', 'restored']);
  });

  test('8. history: three edits, three lines with the text before and after; a restore is a fourth; no draft text', async () => {
    await board(R, 'b8');
    const A = await rep('ed1');
    const s = pending('a8');
    const c = await card(A, 'b8', { body: 'v1' });
    for (const text of ['v2', 'v3', 'v4']) await edit(ctxOf(A, s), await local(A, c.key), text);
    const hist = async () => R.rows("get activity select body, was where item = $1 and verb = 'edited' order at desc", [c.key]);
    assert.deepEqual(await hist(), [{ body: 'v4', was: 'v3' }, { body: 'v3', was: 'v2' }, { body: 'v2', was: 'v1' }]);
    await edit(ctxOf(A, s), await local(A, c.key), 'v1');
    assert.deepEqual((await hist())[0], { body: 'v1', was: 'v4' });
    assert.equal((await hist()).length, 4);
    const d = await card(A, 'b8', { hidden: true, body: 'secret draft words' });
    await edit(ctxOf(A, s), await local(A, d.key), 'secret draft words, longer');
    const lines = await R.rows('get activity select verb, body, was where board = $1', ['b8']);
    assert.equal(lines.filter((l: any) => JSON.stringify(l).includes('secret')).length, 0);
    assert.deepEqual((await R.rows('get activity select verb, body where item = $1', [d.key])), [{ verb: 'drafted', body: null }]);
  });

  test('9. dots: allowance 5, sixteen at once from four replicas of one person: five land, eleven refused', async () => {
    await board(R, 'b9');
    const c = await card(await rep('ed2'), 'b9');
    await voting('b9');
    const reps = await Promise.all([1, 2, 3, 4].map(() => rep('ed1')));
    const outcome = await settle(reps.flatMap((r) => [0, 1, 2, 3].map(() => r.db.from('items').insertNew(item('ed1', 'b9', 'dot', { parent: c.key })))));
    assert.equal(outcome.ok, 5);
    assert.deepEqual(outcome.reasons, Array(11).fill('no dots left'));
    assert.equal((await R.rows("get items where board = 'b9' and kind = 'dot'")).length, 5);
    assert.deepEqual(await R.rows("get allowances select dots where board = 'b9' and member = 'ed1'"), [{ dots: 0 }]);
    for (const r of reps) await until(async () => (await r.db.from('items').where('board', 'b9').where('kind', 'dot').count()) === 5, 'replica at 5 dots');
  });

  test('10. dots at scale: thirty people, allowance 5, half again as many tries: 150 dots, every allowance 0', async () => {
    const people = Array.from({ length: 30 }, (_, i) => `v${i}`);
    await board(R, 'b10', { editors: people, viewer: null });
    const c = item('lead', 'b10', 'card');
    assert.equal((await R.q(R.tok('lead'), 'insert items $1', [c])).status, 200);
    await voting('b10');
    const answers = await Promise.all(
      people.map(async (p) => {
        const got: number[] = [];
        for (let i = 0; i < 8; i++) got.push((await R.q(R.tok(p), 'insert items $1', [item(p, 'b10', 'dot', { parent: c.key })])).status);
        return got;
      }),
    );
    assert.equal(answers.flat().filter((s) => s === 200).length, 150);
    assert.equal(answers.flat().filter((s) => s === 412).length, 90);
    assert.equal((await R.rows("get items where board = 'b10' and kind = 'dot'")).length, 150);
    assert.deepEqual([...new Set((await R.rows("get allowances select dots where board = 'b10' and member != 'lead'")).map((a: any) => a.dots))], [0]);
  });

  test('11. a dot after the deadline is refused; one taken back is refunded once; a removed dot is never restored', async () => {
    await board(R, 'b11');
    const A = await rep('ed1');
    const c = await card(A, 'b11');
    await voting('b11', 2);
    const dot = item('ed1', 'b11', 'dot', { parent: c.key });
    await A.db.from('items').insertNew(dot);
    assert.deepEqual(await R.rows("get allowances select dots where board = 'b11' and member = 'ed1'"), [{ dots: 1 }]);
    const g = stamp('ed1');
    await A.db.from('items').where('key', dot.key).update({ gone_at: new Date(), gone_op: g, gone_by: 'ed1' });
    assert.deepEqual(await R.rows("get allowances select dots where board = 'b11' and member = 'ed1'"), [{ dots: 2 }]);
    assert.equal((await R.rows("get activity where item = $1 and verb = 'took back a dot'", [c.key])).length, 1);
    await assert.rejects(A.db.from('items').where('key', dot.key).update({ gone_at: null, gone_op: stamp('ed1'), gone_by: 'ed1' }), (e: any) => e.status === 403);
    assert.ok((await row(dot.key)).gone_at, 'still taken back');
    await until(async () => (await local(A, dot.key)).gone_at, 'the restore put back in the replica');
    await board(R, 'b11late');
    const c2 = await card(A, 'b11late');
    await voting('b11late', 5, new Date(Date.now() - 1000));
    await assert.rejects(A.db.from('items').insertNew(item('ed1', 'b11late', 'dot', { parent: c2.key })), (e: any) => e.reason === 'voting is closed');
    assert.equal((await R.rows("get items where board = 'b11late' and kind = 'dot'")).length, 0);
  });

  test('12. +1: ten replicas offline give twenty each; the server and every replica come to 200', async () => {
    const viewers = Array.from({ length: 10 }, (_, i) => `w${i}`);
    await board(R, 'b12', { editors: viewers });
    const reps = await Promise.all(viewers.map((v) => rep(v)));
    const c = await card(reps[0], 'b12', {}, ...reps);
    for (const r of reps) r.db.setOnline(false);
    const ps = reps.flatMap((r) => Array.from({ length: 20 }, () => r.db.from('items').where('key', c.key).update({ plus: inc(1) })));
    for (const r of reps) r.db.setOnline(true);
    assert.equal((await settle(ps)).ok, 200);
    for (const r of reps) await r.db.pushed();
    assert.equal((await row(c.key)).plus, 200);
    for (const r of reps) await until(async () => (await local(r, c.key)).plus === 200, `${r.sub} at 200`);
  });

  test('13. the offline queue: fifty writes go in order, the ten conflicting ones refused and put back, the rest once', async () => {
    await board(R, 'b13');
    const A = await rep('ed1');
    const B = await rep('ed2');
    const theirs: Record<string, any>[] = [];
    for (let i = 0; i < 20; i++) theirs.push(await card(B, 'b13', { body: `card ${i}` }, A));
    A.db.setOnline(false);
    const ps: Promise<unknown>[] = [];
    const order: [string, string][] = [];
    const mine: string[] = [];
    const items = A.db.from('items') as any;
    for (let i = 0; i < 10; i++) {
      for (const step of ['add', 'move', 'edit', 'add', 'move']) {
        if (step === 'add') {
          const c = item('ed1', 'b13', 'card');
          mine.push(c.key);
          order.push(['added', c.pos_op]);
          ps.push(A.db.from('items').insertNew(c));
        } else if (step === 'move') {
          const op = stamp('ed1');
          order.push(['moved', op]);
          ps.push(A.db.from('items').where('key', theirs[i].key).update({ x: expr('x + ?', 5), pos_op: op, pos_by: 'ed1' }));
        } else {
          const t = theirs[10 + i];
          ps.push(items.where('key', t.key).where('text_op', t.text_op).update({ body: 'mine', text_op: stamp('ed1'), text_by: 'ed1' }, { require: 1, reason: EDITED }));
        }
      }
    }
    for (let i = 10; i < 20; i++) {
      await B.db.from('items').where('key', theirs[i].key).where('text_op', theirs[i].text_op).update({ body: 'theirs', text_op: stamp('ed2'), text_by: 'ed2' }, { require: 1, reason: EDITED });
    }
    A.db.setOnline(true);
    const outcome = await settle(ps);
    assert.equal(outcome.ok, 40);
    assert.deepEqual(outcome.reasons, Array(10).fill(EDITED));
    assert.equal(A.refused.length, 10, 'onRefused told of each');
    const lines = await R.rows("get activity select verb, op where board = 'b13' and actor = 'ed1' order id");
    assert.deepEqual(lines.map((l: any) => [l.verb, l.op]), order, 'in the order they were made, each once');
    assert.equal((await R.rows('get items select key where key in $1', [mine])).length, 20);
    for (let i = 10; i < 20; i++) {
      await until(async () => (await local(A, theirs[i].key)).body === 'theirs', 'the refused edit put back');
    }
  });

  test('14. a lost answer: ten writes resent under their keys, one row and one feed line each', async () => {
    await board(R, 'b14');
    const once = new Set<string>();
    let lost = 0;
    let replayed = 0;
    const lossy: typeof fetch = async (u, init) => {
      const res = await fetch(u, init);
      const key = new Headers(init?.headers).get('idempotency-key');
      if (res.headers.get('idempotent-replayed') === 'true') replayed++;
      if ((init?.method ?? 'GET') === 'POST' && key && !once.has(key)) {
        once.add(key);
        lost++;
        await res.arrayBuffer();
        throw new TypeError('fetch failed: the answer was lost on the way back');
      }
      return res;
    };
    const A = await rep('ed1', { fetch: lossy });
    const cards = Array.from({ length: 10 }, () => item('ed1', 'b14', 'card'));
    assert.equal((await settle(cards.map((c) => A.db.from('items').insertNew(c)))).ok, 10);
    assert.equal(lost, 10, 'each first answer dropped after the server wrote it');
    assert.equal(replayed, 10, 'each resend answered from the kept answer');
    const keys = cards.map((c) => c.key);
    assert.equal((await R.rows('get items select key where key in $1', [keys])).length, 10);
    assert.equal((await R.rows("get activity select item where item in $1 and verb = 'added'", [keys])).length, 10);
  });

  test('15. the feed: one line per landed move, edit, removal and vote, in the write\'s own change; none for a refusal', async () => {
    await board(R, 'b15');
    const ed = R.tok('ed1');
    const c1 = item('ed1', 'b15', 'card');
    const c2 = item('ed1', 'b15', 'card');
    assert.equal((await R.q(ed, 'insert items $1', [[c1, c2]])).status, 200);
    const feed = stream('activity/changes?board=eq.b15', 'ed1');
    await until(() => feed.of('seed').length, 'the feed seeded');
    const landed: [number, string][] = [];
    // Each line is waited for on the feed before the next write goes. A
    // stream tells in one change every write that landed since its last
    // look, at the counter it read then: a write landing before the
    // stream's thread had looked at the one before shared its change, and
    // the feed held one change too few: the vote's opening and its dot in
    // one, the stream's thread among those of the sixty replicas the tests
    // before left open, each woken by a write to items.
    const w = async (verb: string, a: Promise<{ status: number; seq: number }>) => {
      const r = await a;
      assert.equal(r.status, 200);
      landed.push([r.seq, verb]);
      await until(() => feed.of('change').some((c: any) => c.seq >= r.seq), `the feed's line for ${verb}`);
    };
    await w('moved', R.q(ed, 'set items {x: $1, pos_op: $2, pos_by: $3} where key = $4', [70, stamp('ed1'), 'ed1', c1.key]));
    const op = stamp('ed1');
    await w('edited', R.q(ed, "set items {body: $1, text_op: $2, text_by: $3} where key = $4 and text_op = $5 require 1 else 'edited by someone else'", ['new', op, 'ed1', c1.key, c1.text_op]));
    const stale = await R.q(ed, "set items {body: $1, text_op: $2, text_by: $3} where key = $4 and text_op = $5 require 1 else 'edited by someone else'", ['lost', stamp('ed1'), 'ed1', c1.key, c1.text_op]);
    assert.equal(stale.status, 412);
    await w('removed', R.q(ed, 'set items {gone_at: now(), gone_op: $1, gone_by: $2} where key = $3', [stamp('ed1'), 'ed1', c2.key]));
    await w('revealed', R.call(R.tok('lead'), 'reveal', { board: 'b15' }));
    await w('opened the vote', R.call(R.tok('lead'), 'open_vote', { board: 'b15', dots: 3, ends: new Date(Date.now() + 3_600_000).toISOString() }));
    await w('voted', R.q(ed, 'insert items $1', [item('ed1', 'b15', 'dot', { parent: c1.key })]));
    assert.deepEqual(feed.of('change').map((e: any) => [e.seq, e.puts.map((r: any) => r.verb).join()]), landed);
    assert.equal((await R.rows("get activity where board = 'b15' and body = 'lost'")).length, 0);
  });

  test('16. reveal: drafts face down to others, face up at the call\'s change; a withdrawn one stays down; a late draft goes face up', async () => {
    const eds = ['e0', 'e1', 'e2', 'e3', 'e4'];
    await board(R, 'b16', { editors: eds });
    const reps = await Promise.all(eds.map((e) => rep(e)));
    const drafts: Record<string, any>[] = [];
    for (const r of reps) {
      for (let i = 0; i < 3; i++) {
        const d = item(r.sub, 'b16', 'card', { hidden: true, body: `draft ${i} of ${r.sub}` });
        drafts.push(d);
        await r.db.from('items').insertNew(d);
      }
    }
    const withdrawn = drafts[0];
    await reps[0].db.from('items').where('key', withdrawn.key).update({ gone_at: new Date(), gone_op: stamp('e0'), gone_by: 'e0' });
    const all = (r: Replica) => r.db.from('items').where('board', 'b16').run().then((x: any) => x.rows);
    for (const r of reps) {
      const rows = await until(async () => ((await all(r)).length === 15 && (await local(r, withdrawn.key)).gone_at ? all(r) : null), `${r.sub} holds 15`);
      const others = rows.filter((x: any) => x.author !== r.sub);
      assert.equal(others.length, 12);
      assert.ok(others.every((x: any) => x.body === null && x.text_op === null && x.hidden === true), 'face down: no body, no stamp');
      assert.ok(rows.filter((x: any) => x.author === r.sub).every((x: any) => x.body !== null), 'my own face up to me');
    }
    const rv = await R.call(R.tok('lead'), 'reveal', { board: 'b16' });
    assert.equal(rv.status, 200);
    for (const r of reps) {
      await until(async () => (await all(r)).filter((x: any) => x.body !== null).length === (r.sub === 'e0' ? 15 : 14), `${r.sub} face up`);
      assert.ok(r.db.status()[0].cursor >= rv.seq);
      const w = await local(r, withdrawn.key);
      if (r.sub !== 'e0') assert.equal(w.body, null, 'the withdrawn draft stays face down');
    }
    assert.equal((await row(withdrawn.key)).hidden, true);
    const late = item('e1', 'b16', 'card', { hidden: true, body: 'late' });
    await assert.rejects(reps[1].db.from('items').insertNew(late), (e: any) => e.reason === 'the cards were revealed');
    assert.equal(await reps[1].db.from('items').insertNew({ ...late, key: `${late.key}.up`, hidden: false }), 1);
  });

  test('17. pre-work: ten drafts written offline land face down once each, the token renewed at the 401', async () => {
    await board(R, 'b17');
    const key = `rookery:dune:ed1:${Math.random()}`;
    const P = await replica(R, 'ed1', { persist: key });
    P.db.setOnline(false);
    const drafts = Array.from({ length: 10 }, (_, i) => item('ed1', 'b17', 'card', { hidden: true, body: `pre-work ${i}` }));
    for (const d of drafts) P.db.from('items').insertNew(d).catch(() => {});
    await P.db.close();
    const asks: any[] = [];
    const P2 = await rep('ed1', {
      persist: key,
      token: R.tok('ed1', { exp: Math.floor(Date.now() / 1000) - 60 }),
      tokenProvider: (why: any) => {
        asks.push(why);
        return R.tok('ed1');
      },
    });
    await P2.db.pushed();
    assert.ok(asks.length >= 1);
    assert.equal(asks[0].errorCode, 'token_expired');
    const keys = drafts.map((d) => d.key);
    const landed = await R.rows('get items select hidden where key in $1', [keys]);
    assert.equal(landed.length, 10);
    assert.ok(landed.every((x: any) => x.hidden === true));
    assert.equal((await R.rows("get activity where item in $1 and verb = 'drafted'", [keys])).length, 10);
  });

  test('18. a closed board refuses a move, an edit, an insert and a removal, each put back; a +1 lands', async () => {
    await board(R, 'b18');
    const A = await rep('ed1');
    const c = await card(A, 'b18', { body: 'keep' });
    const c2 = await card(A, 'b18');
    assert.equal((await R.call(R.tok('lead'), 'close_board', { board: 'b18' })).status, 200);
    const items = () => A.db.from('items') as any;
    const outcome = await settle([
      items().where('key', c.key).update({ x: 999, pos_op: stamp('ed1'), pos_by: 'ed1' }),
      items().where('key', c.key).where('text_op', c.text_op).update({ body: 'changed', text_op: stamp('ed1'), text_by: 'ed1' }, { require: 1, reason: EDITED }),
      items().insertNew(item('ed1', 'b18', 'card')),
      items().where('key', c2.key).update({ gone_at: new Date(), gone_op: stamp('ed1'), gone_by: 'ed1' }),
    ]);
    assert.deepEqual(outcome, { ok: 0, reasons: Array(4).fill('the board is closed') });
    assert.equal(await items().where('key', c.key).update({ plus: inc(1) }), 1);
    const server = await row(c.key);
    assert.deepEqual([server.x, server.body, server.plus], [c.x, 'keep', 1]);
    await until(async () => {
      const l = await local(A, c.key);
      return l.x === c.x && l.body === 'keep' && l.plus === 1 && (await local(A, c2.key)).gone_at === null;
    }, 'each put back in the replica');
    assert.equal(await A.db.from('items').where('board', 'b18').count(), 2);
  });

  test('19. settings: two PATCHes under one ETag, one 200 and one 412; a resend under its key replays 200', async () => {
    await board(R, 'b19');
    const lead = R.tok('lead');
    const id = (await R.rows("get boards select id where key = 'b19'"))[0].id;
    const g = await fetch(`${R.base}/boards/${id}`, { headers: { authorization: `Bearer ${lead}` } });
    const tag = g.headers.get('etag')!;
    assert.ok(tag);
    const patch = (title: string, key: string) =>
      fetch(`${R.base}/boards/${id}`, { method: 'PATCH', headers: { authorization: `Bearer ${lead}`, 'content-type': 'application/json', 'if-match': tag, 'idempotency-key': key }, body: JSON.stringify({ title }) });
    const [a, b] = [await patch('Retro, renamed', 'settings-1'), await patch('Retro, mine', 'settings-2')];
    assert.deepEqual([a.status, b.status], [200, 412]);
    assert.equal('title' in (await b.json()), false, 'a 412 carries no new values: the dialog GETs again');
    const again = await patch('Retro, renamed', 'settings-1');
    assert.equal(again.status, 200);
    assert.equal(again.headers.get('idempotent-replayed'), 'true');
    const now = await fetch(`${R.base}/boards/${id}`, { headers: { authorization: `Bearer ${lead}` } });
    assert.equal((await now.json()).title, 'Retro, renamed');
    assert.notEqual(now.headers.get('etag'), tag);
  });

  test('20. membership: added, a replica seeds the board at once; removed, its stream drops the rows in that change and its queued write is refused', async () => {
    await board(R, 'b20');
    const A = await rep('ed1');
    for (let i = 0; i < 5; i++) await card(A, 'b20');
    await R.seat('late');
    const L = await rep('late');
    const raw = stream('items/changes?board=eq.b20', 'late');
    assert.equal(await L.db.from('items').where('board', 'b20').count(), 0);
    assert.equal((await R.call(R.tok('lead'), 'add_member', { board: 'b20', member: 'late', role: 'editor' })).status, 200);
    await until(async () => (await L.db.from('items').where('board', 'b20').count()) === 5, 'late seeded with the board');
    const one = (await L.db.from('items').where('board', 'b20').first()) as any;
    await until(async () => (await local(L, one.key))?.id === (await row(one.key)).id, 'echoed');
    L.db.setOnline(false);
    const moved = L.db.from('items').where('key', one.key).update({ x: 1, pos_op: stamp('late'), pos_by: 'late' });
    const added = L.db.from('items').insertNew(item('late', 'b20', 'card'));
    const rm = await R.call(R.tok('lead'), 'remove_member', { board: 'b20', member: 'late' });
    assert.equal(rm.status, 200);
    const gone = await until(() => raw.of('change').find((e) => e.seq === rm.seq), 'the removal on late\'s stream');
    assert.equal(gone.dels.length, 5, 'the board\'s rows deleted in the change that removed them');
    L.db.setOnline(true);
    // The insert is outside what the token may write: 403, put back, told.
    // The move reaches no row the token may see: answered, nothing written.
    await assert.rejects(added, (e: any) => e.status === 403);
    assert.equal(L.refused.at(-1).status, 403);
    await moved;
    assert.equal((await row(one.key)).x, one.x);
    assert.equal((await R.rows("get activity where board = 'b20' and actor = 'late'")).length, 0);
    await until(async () => (await L.db.from('items').where('board', 'b20').count()) === 0, 'the rows left the replica');
  });

  test('21. a deadline already past refuses the next dot with no wait; end_votes, run now, relabels the board', async () => {
    await board(R, 'b21');
    const c = item('ed1', 'b21', 'card');
    await R.q(R.tok('ed1'), 'insert items $1', [c]);
    const boards = stream('boards/changes', 'lead');
    await until(() => boards.of('seed').length, 'boards seeded');
    await voting('b21', 3, new Date(Date.now() - 1000));
    const dot = await R.q(R.tok('ed1'), 'insert items $1', [item('ed1', 'b21', 'dot', { parent: c.key })]);
    assert.equal(dot.status, 412);
    assert.equal(dot.body.reason, 'voting is closed');
    const run = await R.q(env.cfg.operatorToken, 'call end_votes');
    assert.equal(run.status, 200, run.text);
    const ev = await until(() => boards.of('change').find((e) => e.seq === run.seq), 'end_votes on the stream');
    assert.equal(ev.puts.find((b: any) => b.key === 'b21').phase, 'decide');
  });

  test('22. a cursor beat is an upsert; fifteen seconds after its last beat the row leaves, told to the stream', async () => {
    await board(R, 'b22');
    const ed = R.tok('ed1');
    const beat = (seen: Date) =>
      R.q(ed, 'put cursors {member: $1, board: $2, name: $3, color: $4, x: $5, y: $6, drag: null, dx: 0, dy: 0, drafts: 0, seen: $7} if absent else set {x: $5, y: $6, seen: $7}', ['ed1', 'b22', 'ed1', '#888', 10, 20, seen.toISOString()]);
    const s = stream('cursors/changes?board=eq.b22', 'ed2');
    await until(() => s.of('seed').length, 'cursors seeded');
    assert.equal((await beat(new Date())).status, 200);
    assert.equal((await beat(new Date())).status, 200);
    const rows = await R.rows("get cursors where member = 'ed1' and board = 'b22'");
    assert.equal(rows.length, 1, 'two beats, one row');
    assert.equal((await beat(new Date(Date.now() - 14_800))).status, 200);
    const del = await until(() => s.of('change').find((e) => e.dels.includes(rows[0].id)), 'the deletion at the row\'s time');
    assert.ok(del);
    assert.equal((await R.rows("get cursors where member = 'ed1' and board = 'b22'")).length, 0);
  });

  test('23. find on board: match on the replica finds a card written offline, with highlight offsets', async () => {
    await board(R, 'b23');
    const A = await rep('ed1');
    A.db.setOnline(false);
    const c = item('ed1', 'b23', 'card', { body: 'Rollback took forty minutes' });
    A.db.from('items').insertNew(c).catch(() => {});
    const found = await A.db.from('items').where('board', 'b23').match('body', 'rollback').select('key').highlight('body').run();
    assert.deepEqual(found.rows.map((r: any) => [r.key, r['highlight(body)']]), [[c.key, [[0, 8]]]]);
    A.db.setOnline(true);
    await A.db.pushed();
  });

  test('24. a seed in parts: a board of 6 000 items lands whole, and a write made meanwhile is kept', async () => {
    await board(R, 'b24');
    // A replica that holds the room, offline, writes a card; meanwhile the
    // board grows by 6 000 items. Back online, its scoped stream reseeds the
    // whole shape (G5), in parts past 1 MiB, landed in one block over the
    // write still waiting.
    const A = await rep('ed1');
    A.db.setOnline(false);
    const meanwhile = item('ed1', 'b24', 'card', { body: 'written while offline' });
    const wrote = A.db.from('items').insertNew(meanwhile);
    const big = Array.from({ length: 6000 }, (_, i) => item('ed1', 'b24', 'card', { body: `card ${i} `.padEnd(240, 'lorem ipsum ') }));
    await insertMany(poster(env.cfg, R.slug), env.cfg.operatorToken, big);
    const raw = stream('items/changes?board=eq.b24', 'ed1');
    await until(() => raw.of('seed').some((p) => p.more === undefined && p.part), 'the raw seed\'s last part');
    assert.ok(raw.of('seed').length > 1, 'over 1 MiB, the seed comes in parts');
    assert.equal(await A.db.from('items').where('board', 'b24').count(), 1, 'only the waiting write, before the reseed');
    A.db.setOnline(true);
    assert.equal(await wrote, 1);
    await until(async () => (await A.db.from('items').where('board', 'b24').count()) === 6001, 'the replica whole, the write kept');
    assert.equal((await R.rows("get items select id where board = 'b24'")).length, 6001);
  });

  test('25. turns: an edit over someone else\'s, after one of mine landed, lands as written; so does one over my other tab\'s', async () => {
    await board(R, 'b25');
    // B's sub sorts before A's, as a stamp of A's own older one would.
    const A = await rep('ed2');
    const A2 = await rep('ed2');
    const B = await rep('ed1');
    const c = await card(A, 'b25', { body: 'alpha beta gamma' }, A2, B);
    const sa = pending('a25');
    const r1 = await edit(ctxOf(A, sa), await local(A, c.key), 'alpha beta gamma delta');
    assert.equal(r1.landed, true);
    await until(async () => (await local(B, c.key))?.text_op === r1.op, 'B has A\'s edit');
    const r2 = await edit(ctxOf(B, pending('b25')), await local(B, c.key), 'alpha BETA gamma delta');
    assert.equal(r2.landed, true);
    await until(async () => (await local(A, c.key))?.text_op === r2.op, 'A has B\'s edit');
    // A changes the word B just changed, over B's text: nobody between, so no merge and no note.
    const r3 = await edit(ctxOf(A, sa), await local(A, c.key), 'alpha BETAS gamma delta');
    assert.deepEqual(r3, { landed: true, op: (await row(c.key)).text_op });
    // My other tab edits next; this tab's next edit is over that newer stamp of mine, not a rollback.
    await until(async () => (await local(A2, c.key))?.text_op === r3.op, 'the other tab has it');
    const r4 = await edit(ctxOf(A2, pending('a25b')), await local(A2, c.key), 'alpha BETAS gamma epsilon');
    assert.equal(r4.landed, true);
    await until(async () => (await local(A, c.key))?.text_op === r4.op, 'this tab has the other\'s');
    const r5 = await edit(ctxOf(A, sa), await local(A, c.key), 'alpha BETA gamma epsilon');
    assert.deepEqual(r5, { landed: true, op: (await row(c.key)).text_op });
    assert.equal((await row(c.key)).body, 'alpha BETA gamma epsilon');
  });

  test('26. G20: an edit made while an older echo of mine has rolled the row back waits for its own echo, then lands over it', async () => {
    await board(R, 'b26');
    const gate = new Gate();
    const A = await rep('ed1', { fetch: gate.fetch });
    const s = pending('a26');
    const c = await card(A, 'b26', { body: 'v1' });
    gate.held = true;
    const e1 = await edit(ctxOf(A, s), await local(A, c.key), 'v2');
    // e2 is written once the stream sent e1's echo: a stream tells in one
    // change every write that landed since its last look, so an e2 landing
    // before the stream's thread had looked at e1 shared its change, and no
    // echo of e1 alone ever came to roll the row back (as board 15's feed).
    await until(() => gate.holds((event) => event.includes(e1.op)), 'the stream sent e1\'s echo');
    const e2 = await edit(ctxOf(A, s), await local(A, c.key), 'v3');
    assert.equal(e1.landed && e2.landed, true, 'both answered before either echo');
    // e1's echo alone: the stream's row overwrites the one e2 answered.
    gate.release((event) => event.includes(e1.op));
    const back = await until(async () => {
      const r = await local(A, c.key);
      return r?.text_op === e1.op && r;
    }, 'the row rolled back to v2');
    assert.equal(back.body, 'v2');
    let settled = false;
    const p3 = edit(ctxOf(A, s), back, 'v4').finally(() => (settled = true));
    await until(() => settled || s.echoing.has(c.key), 'the edit waiting for its echo');
    gate.release();
    assert.deepEqual(await p3, { landed: true, op: (await row(c.key)).text_op });
    const hist = await R.rows("get activity select body, was where item = $1 and verb = 'edited' order at desc", [c.key]);
    assert.deepEqual(hist, [{ body: 'v4', was: 'v3' }, { body: 'v3', was: 'v2' }, { body: 'v2', was: 'v1' }]);
  });

  test('27. a draft written offline and edited twice: both land in order, and the reconcile raises no note', async () => {
    await board(R, 'b27');
    const A = await rep('ed1');
    const store = pending('a27');
    const ctx = ctxOf(A, store);
    A.db.setOnline(false);
    const d = item('ed1', 'b27', 'card', { hidden: true, body: '' });
    const ins = insertCard(ctx, d);
    const e1 = edit(ctx, await local(A, d.key), 'standups run long');
    await until(async () => (await local(A, d.key))?.body === 'standups run long', 'the first edit in the replica');
    const e2 = edit(ctx, await local(A, d.key), 'standups run long on Mondays');
    A.db.setOnline(true);
    assert.deepEqual(await ins, { key: d.key });
    assert.deepEqual([(await e1).sent, (await e2).sent], [true, true], 'unguarded: the insert was unanswered (G8)');
    await A.db.pushed();
    assert.equal((await row(d.key)).body, 'standups run long on Mondays');
    assert.equal(store.list().length, 2, 'an unguarded edit waits for the reconcile');
    // A draft's edits write no feed line: the second, on the row, decides the first it chained on.
    const out = await reconcile(ctx, landedIn(A));
    assert.deepEqual([out.landed.length, out.notes.length, out.merged.length], [2, 0, 0], JSON.stringify(out));
    assert.deepEqual(store.list(), []);
    assert.equal((await row(d.key)).body, 'standups run long on Mondays');
  });

  test('28. a card placed before the board is heard is a draft; met by the reveal, it goes up face up with the text typed into it', async () => {
    await board(R, 'b28');
    const A = await rep('ed1');
    const store = pending('a28');
    const ctx = ctxOf(A, store);
    // The page has heard no board yet (opened offline, or before its first poll).
    const early = item('ed1', 'b28', 'card', { hidden: faceDown(null), body: '' });
    assert.deepEqual(await insertCard(ctx, early), { key: early.key });
    await edit(ctx, await local(A, early.key), 'written before the board was heard');
    await A.db.pushed();
    assert.equal((await row(early.key)).hidden, true, 'face down in Gather');
    assert.deepEqual(await R.rows('get activity select verb, body where item = $1', [early.key]), [{ verb: 'drafted', body: null }]);
    // Offline: a draft placed and its text typed while the lead reveals.
    A.db.setOnline(false);
    const d = item('ed1', 'b28', 'card', { hidden: faceDown(null), body: '' });
    const ins = insertCard(ctx, d);
    const typed = edit(ctx, await local(A, d.key), 'my idea, typed offline');
    assert.equal((await R.call(R.tok('lead'), 'reveal', { board: 'b28' })).status, 200);
    A.db.setOnline(true);
    assert.deepEqual(await ins, { key: `${d.key}.up`, up: true });
    await typed;
    await A.db.pushed();
    const up = await row(`${d.key}.up`);
    assert.deepEqual({ body: up.body, hidden: up.hidden }, { body: 'my idea, typed offline', hidden: false });
    assert.equal(await row(d.key), undefined);
    assert.deepEqual(store.list().filter((e) => e.key !== early.key), [], 'the text went up with the card');
    // An edit begun on the old key follows the card.
    await edit(ctx, d, 'my idea, finished');
    await A.db.pushed();
    assert.equal((await row(`${d.key}.up`)).body, 'my idea, finished');
  });

  test('29. after a reload, a draft the reveal refused goes up face up from the pending store', async () => {
    await board(R, 'b29');
    const key = `rookery:dune:ed1:${Math.random()}`;
    const storage = new MemoryStorage();
    const A = await replica(R, 'ed1', { persist: key });
    A.db.setOnline(false);
    const d = item('ed1', 'b29', 'card', { hidden: true, body: '' });
    const ctx = { db: A.db, store: new Pending(storage, 'p29'), me: 'ed1' };
    void insertCard(ctx, d);
    edit(ctx, await local(A, d.key), 'pre-work, typed offline').catch(() => {});
    await until(async () => (await local(A, d.key))?.body === 'pre-work, typed offline', 'the text in the replica');
    await A.db.close();
    assert.equal((await R.call(R.tok('lead'), 'reveal', { board: 'b29' })).status, 200);
    const A2 = await rep('ed1', { persist: key });
    const asked = Date.now();
    await A2.db.pushed();
    assert.deepEqual(A2.refused.map((e: any) => e.reason), [REVEALED], 'the refusal names no card (G11)');
    const ctx2 = { db: A2.db, store: new Pending(storage, 'p29'), me: 'ed1', fresh: reseeded(A2.db) };
    const out = await reconcile(ctx2, landedIn(A2), asked);
    assert.deepEqual(out.up.map((u: any) => u.up), [`${d.key}.up`], JSON.stringify(out));
    const up = await row(`${d.key}.up`);
    assert.deepEqual({ body: up.body, hidden: up.hidden }, { body: 'pre-work, typed offline', hidden: false });
    assert.deepEqual(ctx2.store.list(), []);
  });
});
