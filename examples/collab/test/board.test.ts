// Correctness: what a board does when many people write it at once,
// offline, twice, or after a reload. One cluster for the file; each test a
// board of its own. Every wait is for an event -- a replica's row, a
// stream's change at a `Fennec-Seq`, `pushed()`, a refusal -- bounded only
// so a failure ends.
import assert from 'node:assert/strict';
import { after, before, describe, test } from 'node:test';
import { edit, EDITED, Pending, reconcile, stamp } from '../public/pending.js';
import { insertMany, poster } from '../src/seed.ts';
import {
  board, expr, inc, item, MemoryStorage, recorder, replica, room, settle, start, Stream, until,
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
    const B2 = await rep('ed2', { persist: key });
    const asked = Date.now();
    await B2.db.pushed();
    assert.equal(B2.refused.length, 1);
    assert.equal(B2.refused[0].reason, EDITED);
    assert.equal(B2.refused[0].status, 412);
    assert.equal('params' in B2.refused[0], false, 'a refusal after a reload carries no values (G11)');
    // F7: the shape reseeds after pushed(); read "theirs" once the replica holds the server's stamp.
    const fresh = async (k: string) => {
      const want = (await row(k)).text_op;
      await until(async () => (await local(B2, k))?.text_op === want, 'the reseed');
    };
    const landed = async (k: string, op: string) =>
      (await B2.db.remote.rows('get activity select op where item = $1 and op = $2 limit 1', [k, op])).length > 0;
    const out = await reconcile({ db: B2.db, store: new Pending(storage, 'p6'), me: 'ed2', fresh }, landed, asked);
    assert.equal(out.merged.length, 1, JSON.stringify(out));
    assert.equal((await row(c.key)).body, 'omega beta gamma epsilon');
  });

  test('7. undo: mine goes back; refused once another moved it; a group all or none; redo; a removal undone', async () => {
    await board(R, 'b7');
    const A = await rep('ed1');
    const B = await rep('ed2');
    const c = await card(A, 'b7', { x: 10, y: 10 }, B);
    const items = (r: Replica) => r.db.from('items');
    const op1 = stamp('ed1');
    await items(A).where('key', c.key).update({ x: 300, y: 300, pos_op: op1, pos_by: 'ed1' });
    const op2 = stamp('ed1');
    assert.equal(await items(A).where('key', c.key).where('pos_op', op1).update({ x: 10, y: 10, pos_op: op2, pos_by: 'ed1' }, { require: 1, reason: 'moved since' }), 1);
    assert.equal((await row(c.key)).x, 10);
    // Redo: the undo's own stamp guards it.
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
});

export { insertMany, poster };
