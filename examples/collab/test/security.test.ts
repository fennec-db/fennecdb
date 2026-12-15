// Security: who may do what, by every route, and where a draft's text
// could leak before the reveal. A matrix of operations by six identities
// (the facilitator, an editor, a viewer, a room member not on the board,
// someone from another room, no token), each refused write checked with
// the operator's token to have written nothing; then the cases a matrix
// cannot hold. The nodes run `--auth-delay 0`: the doubling wait a refused
// token earns would make the matrix's no-token column minutes long.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { after, before, describe, test } from 'node:test';
import { connect } from '@fennecdb/web';
import { ROOT } from '../src/config.ts';
import { appToken, roomTenant, signJwt } from '../src/tokens.ts';
import { edit, Pending, stamp } from '../public/pending.js';
import {
  board, http, inc, item, MemoryStorage, replica, room, start, Stream, until,
  type Answer, type Env, type Replica, type Room,
} from './harness.ts';

let env: Env;
let R: Room;
let O: Room;
const open: Replica[] = [];
const streams: Stream[] = [];
let F: Record<string, any>;
let D: Record<string, any>;
let FR: Record<string, any>;
let V: Record<string, any>;

before(async () => {
  env = await start({ nodeFlags: ['--auth-delay', '0'] });
  R = await room(env, 'dune');
  O = await room(env, 'other');
  await O.seat('stranger');
  // sb: in Gather, a frame, a face-up card and a draft, all ed1's.
  await board(R, 'sb');
  FR = item('ed1', 'sb', 'frame', { body: 'Release' });
  F = item('ed1', 'sb', 'card', { parent: FR.key, body: 'face up' });
  D = item('ed1', 'sb', 'card', { parent: FR.key, hidden: true, body: 'the secret draft' });
  assert.equal((await R.q(R.tok('ed1'), 'insert items $1', [[FR, F, D]])).status, 200);
  // sv: voting, a card to vote on. sc: closed.
  await board(R, 'sv');
  V = item('ed1', 'sv', 'card');
  await R.q(R.tok('ed1'), 'insert items $1', [V]);
  await R.call(R.tok('lead'), 'reveal', { board: 'sv' });
  await R.call(R.tok('lead'), 'open_vote', { board: 'sv', dots: 20, ends: new Date(Date.now() + 3_600_000).toISOString() });
  await board(R, 'sc');
  await R.call(R.tok('lead'), 'close_board', { board: 'sc' });
  await R.seat('extra');
});

after(async () => {
  for (const s of streams) s.close();
  for (const r of open) await r.db.close();
  await env?.stop();
});

type Who = 'lead' | 'editor' | 'viewer' | 'out' | 'stranger' | 'none';
const WHO: Who[] = ['lead', 'editor', 'viewer', 'out', 'stranger', 'none'];
const SUB: Record<Who, string> = { lead: 'lead', editor: 'ed2', viewer: 'view', out: 'out', stranger: 'stranger', none: '' };
const tokenOf = (w: Who) => (w === 'none' ? undefined : w === 'stranger' ? O.tok('stranger') : R.tok(SUB[w]));

const n = (a: Answer) => (Array.isArray(a.body) ? a.body.length : (a.body?.affected ?? a.body?.updated ?? 0));
const rows = (a: Answer) => `${a.status}:${a.status === 200 ? n(a) : ''}`;
const some = (a: Answer) => `${a.status}:${a.status === 200 ? (n(a) > 0 ? '+' : '0') : ''}`;
const st = (a: Answer) => `${a.status}`;
const why = (a: Answer) => `${a.status}:${a.body?.reason ?? ''}`;

interface Op {
  name: string;
  run(t: string | undefined, me: string): Promise<Answer>;
  see(a: Answer): string;
  want: Partial<Record<Who, string>>;
}

const BIND = {
  move: 'set items {x: $1, pos_op: $2, pos_by: $3} where key = $4',
  text: 'set items {body: $1, text_op: $2, text_by: $3} where key = $4',
  gone: 'set items {gone_at: $1, gone_op: $2, gone_by: $3} where key = $4',
};
const all4 = (s: string) => ({ lead: s, editor: s, viewer: s, out: s });
const q = (t: string | undefined, query: string, params: unknown[] = []) => R.q(t, query, params);
const boardId = async (key: string) => (await R.rows('get boards select id where key = $1', [key]))[0].id;

const OPS: Op[] = [
  { name: 'read the board\'s items', run: (t) => q(t, "get items where board = 'sb'"), see: rows, want: { lead: '200:3', editor: '200:3', viewer: '200:3', out: '200:0' } },
  { name: 'read a draft\'s body', run: async (t) => {
    const a = await q(t, 'get items select body where key = $1', [D.key]);
    return { ...a, body: a.status === 200 ? a.body.map((r: any) => r.body) : a.body };
  }, see: (a) => `${a.status}:${a.status === 200 ? JSON.stringify(a.body) : ''}`, want: { lead: '200:[null]', editor: '200:[null]', viewer: '200:[null]', out: '200:[]' } },
  { name: 'read a frame\'s cards', run: (t) => q(t, 'get items select body where parent = $1 order key', [FR.key]), see: (a) => `${a.status}:${a.status === 200 ? JSON.stringify(a.body.map((r: any) => r.body).sort()) : ''}`, want: { lead: '200:["face up",null]', editor: '200:["face up",null]', viewer: '200:["face up",null]', out: '200:[]' } },
  { name: 'read the feed', run: (t) => q(t, "get activity where board = 'sb' order at desc limit 40"), see: some, want: { lead: '200:+', editor: '200:+', viewer: '200:+', out: '200:0' } },
  { name: 'read a card\'s history', run: (t) => q(t, 'get activity where item = $1 order at desc limit 50', [F.key]), see: some, want: { lead: '200:+', editor: '200:+', viewer: '200:+', out: '200:0' } },
  { name: 'read allowances (room-wide)', run: (t) => q(t, 'get allowances'), see: some, want: all4('200:+') },
  { name: 'read members (room-wide)', run: (t) => q(t, 'get members'), see: some, want: all4('200:+') },
  { name: 'read cursors (room-wide)', run: (t) => q(t, 'get cursors'), see: st, want: all4('200') },
  { name: 'add a card', run: (t, me) => q(t, 'insert items $1', [item(me, 'sb', 'card')]), see: st, want: { lead: '200', editor: '200', viewer: '403', out: '403' } },
  { name: 'move a card', run: (t, me) => q(t, BIND.move, [5, stamp(me), me, F.key]), see: rows, want: { lead: '200:1', editor: '200:1', viewer: '403:', out: '200:0' } },
  { name: 'edit a card', run: (t, me) => q(t, BIND.text, ['face up', stamp(me), me, F.key]), see: rows, want: { lead: '200:1', editor: '200:1', viewer: '403:', out: '200:0' } },
  { name: 'remove a card, and restore it', run: async (t, me) => {
    const a = await q(t, BIND.gone, [new Date().toISOString(), stamp(me), me, F.key]);
    await q(t, BIND.gone, [null, stamp(me), me, F.key]);
    return a;
  }, see: rows, want: { lead: '200:1', editor: '200:1', viewer: '403:', out: '200:0' } },
  // A draft is visible to others face down, but no update rule admits it: the write reaches no row (F8).
  { name: 'edit someone\'s draft', run: (t, me) => q(t, BIND.text, ['mine now', stamp(me), me, D.key]), see: rows, want: all4('200:0') },
  { name: 'move someone\'s draft', run: (t, me) => q(t, BIND.move, [9, stamp(me), me, D.key]), see: rows, want: all4('200:0') },
  { name: 'forge author', run: (t) => q(t, 'insert items $1', [item('ed1', 'sb', 'card')]), see: st, want: all4('403') },
  { name: 'forge pos_by', run: (t, me) => q(t, BIND.move, [7, stamp(me), 'ed1', F.key]), see: rows, want: { lead: '403:', editor: '403:', viewer: '403:', out: '200:0' } },
  { name: 'forge text_by', run: (t, me) => q(t, BIND.text, ['forged', stamp(me), 'ed1', F.key]), see: rows, want: { lead: '403:', editor: '403:', viewer: '403:', out: '200:0' } },
  { name: 'forge gone_by', run: (t, me) => q(t, BIND.gone, [new Date().toISOString(), stamp(me), 'ed1', F.key]), see: rows, want: { lead: '403:', editor: '403:', viewer: '403:', out: '200:0' } },
  { name: 'give a +1', run: (t) => q(t, 'set items {plus: plus + 1} where key = $1', [F.key]), see: rows, want: { lead: '200:1', editor: '200:1', viewer: '200:1', out: '200:0' } },
  { name: 'set plus to 1000', run: (t) => q(t, 'set items {plus: 1000} where key = $1', [F.key]), see: rows, want: { lead: '403:', editor: '403:', viewer: '403:', out: '200:0' } },
  { name: 'a hidden frame', run: (t, me) => q(t, 'insert items $1', [item(me, 'sb', 'frame', { hidden: true })]), see: st, want: all4('403') },
  { name: 'a dot', run: (t, me) => q(t, 'insert items $1', [item(me, 'sv', 'dot', { parent: V.key })]), see: st, want: { lead: '200', editor: '200', viewer: '403', out: '403' } },
  { name: 'a dot spelled DOT', run: (t, me) => q(t, 'insert items $1', [item(me, 'sv', 'DOT', { parent: V.key })]), see: st, want: all4('403') },
  { name: 'insert with plus 5', run: (t, me) => q(t, 'insert items $1', [item(me, 'sb', 'card', { plus: 5 })]), see: st, want: all4('403') },
  { name: 'write allowances', run: (t) => q(t, "set allowances {dots: 99} where board = 'sv'"), see: st, want: all4('403') },
  { name: 'write members', run: (t, me) => q(t, "insert members {board: 'sv', member: $1, role: 'lead', added: now()}", [me]), see: st, want: all4('403') },
  { name: 'write the feed', run: (t, me) => q(t, "insert activity {board: 'sb', actor: $1, verb: 'voted', at: now()}", [me]), see: st, want: all4('403') },
  { name: 'delete the feed', run: (t) => q(t, "del activity where board = 'sb'"), see: st, want: all4('403') },
  { name: 'reveal', run: (t) => R.call(t!, 'reveal', { board: 'sv' }), see: why, want: { lead: '412:already revealed', editor: '412:only a facilitator reveals', viewer: '412:only a facilitator reveals', out: '412:only a facilitator reveals' } },
  { name: 'open the vote', run: (t) => R.call(t!, 'open_vote', { board: 'sv', dots: 3, ends: new Date().toISOString() }), see: why, want: { lead: '412:the board is not sorting', editor: '412:only a facilitator opens the vote', viewer: '412:only a facilitator opens the vote', out: '412:only a facilitator opens the vote' } },
  { name: 'close the board', run: (t) => R.call(t!, 'close_board', { board: 'sc' }), see: why, want: { lead: '412:already closed', editor: '412:only a facilitator closes the board', viewer: '412:only a facilitator closes the board', out: '412:only a facilitator closes the board' } },
  { name: 'add a member', run: (t) => R.call(t!, 'add_member', { board: 'sv', member: 'extra', role: 'viewer' }), see: why, want: { lead: '200:', editor: '412:only a facilitator changes who is on the board', viewer: '412:only a facilitator changes who is on the board', out: '412:only a facilitator changes who is on the board' } },
  { name: 'call a binding', run: (t) => R.call(t!, 'spend_dot', {}), see: st, want: all4('404') },
  { name: 'read /_changes', run: (t) => http(`${R.base}/_changes`, { token: t }), see: st, want: all4('403') },
  { name: 'another room\'s cursors', run: (t) => O.q(t, 'get cursors'), see: st, want: { ...all4('403'), stranger: '200' } },
  { name: 'someone else\'s cursor', run: (t) => q(t, "put cursors {member: 'ed1', board: 'sb', name: 'x', color: 'x', x: 1, y: 1, drag: null, dx: 0, dy: 0, drafts: 0, seen: now()} if absent else set {x: 1}"), see: st, want: all4('403') },
  { name: 'settings: PUT a board', run: async (t) => http(`${R.base}/boards/${await boardId('sb')}`, { method: 'PUT', token: t, body: { key: 'sb', title: 'x' } }), see: st, want: all4('403') },
  { name: 'settings: PATCH a board', run: async (t) => http(`${R.base}/boards/${await boardId('sb')}`, { method: 'PATCH', token: t, body: { title: 'Q3 retro' } }), see: rows, want: { lead: '200:1', editor: '200:0', viewer: '200:0', out: '200:0' } },
  { name: 'match over body', run: (t) => q(t, "get items where board = 'sb' match body 'secret'"), see: st, want: all4('403') },
];

/** Everything a refused write could have touched, read by the operator. */
async function digest(): Promise<string> {
  const parts = await Promise.all([
    R.rows('get items select key, x, body, plus, hidden, gone_at, author, text_op, pos_op order key'),
    R.rows('get activity select id order id'),
    R.rows('get allowances select board, member, dots order board, member'),
    R.rows('get members select board, member, role order board, member'),
    R.rows('get cursors select member, board, x'),
    R.rows('get boards select key, title, phase, locked order key'),
  ]);
  return JSON.stringify(parts);
}

describe('security', () => {
  test(`the matrix: ${OPS.length} operations by ${WHO.length} identities, each refused write writing nothing`, async () => {
    const got: string[] = [];
    const wanted: string[] = [];
    for (const op of OPS) {
      for (const who of WHO) {
        const want = op.want[who] ?? (who === 'stranger' ? '403' : who === 'none' ? '401' : '?');
        const was = await digest();
        const a = await op.run(tokenOf(who), SUB[who] || 'anon');
        const seen = who === 'stranger' || who === 'none' ? st(a) : op.see(a);
        got.push(`${op.name} / ${who}: ${seen}`);
        wanted.push(`${op.name} / ${who}: ${want}`);
        const read = op.name.startsWith('read') || op.name === 'match over body';
        const landed = a.status === 200 && !/:0$/.test(seen);
        if (!read && !landed) {
          assert.equal(await digest(), was, `${op.name} / ${who} (${seen}) wrote something`);
        }
      }
    }
    assert.deepEqual(got, wanted);
  });

  test('forged tokens: none, a wrong secret, no exp, another tenant, expired: each refused, nothing read', async () => {
    const now = Math.floor(Date.now() / 1000);
    const claims = { sub: 'ed1', tenant: R.tenant, role: 'person', name: 'ed1', exp: now + 600 };
    const b64 = (o: unknown) => Buffer.from(JSON.stringify(o)).toString('base64url');
    const forged = {
      'alg none': `${b64({ alg: 'none', typ: 'JWT' })}.${b64(claims)}.`,
      'wrong secret': signJwt(claims, 'not-the-secret-0123456789abcdef0123456789'),
      'no exp': signJwt({ ...claims, exp: undefined }, env.cfg.jwtSecret),
      'another tenant': signJwt({ ...claims, tenant: O.tenant }, env.cfg.jwtSecret),
      expired: signJwt({ ...claims, exp: now - 60 }, env.cfg.jwtSecret),
    };
    const got = Object.fromEntries(await Promise.all(Object.entries(forged).map(async ([k, t]) => [k, (await q(t, "get items where board = 'sb'")).status])));
    assert.deepEqual(got, { 'alg none': 401, 'wrong secret': 401, 'no exp': 401, 'another tenant': 403, expired: 401 });
    const exp = await q(forged.expired, 'get members');
    assert.match(exp.text, /token_expired/, 'an expired token is told so by its code');
  });

  test('a draft before the reveal: no body by count, by order, group or facet, or by a stream\'s seed and changes', async () => {
    const t = R.tok('ed2');
    assert.deepEqual((await q(t, 'get items where body = $1 select count()', [D.body])).body, [{ count: 0 }]);
    for (const text of ["get items where board = 'sb' order body", "get items where board = 'sb' select body, count() group body", "get items where board = 'sb' facet body"]) {
      assert.equal((await q(t, text)).status, 403, text);
    }
    const s = new Stream(`${R.base}/items/changes?board=eq.sb`, t);
    streams.push(s);
    await until(() => s.of('seed').length, 'seeded');
    await q(R.tok('ed1'), BIND.text, ['the secret draft, edited', stamp('ed1'), 'ed1', D.key]);
    await q(R.tok('ed1'), BIND.move, [77, stamp('ed1'), 'ed1', D.key]);
    await until(() => s.of('change').some((c) => c.puts.some((r: any) => r.key === D.key && r.x === 77)), 'the draft\'s move');
    assert.equal(JSON.stringify(s.events).includes('secret'), false);
    const drafts = s.of('seed')[0].rows.filter((r: any) => r.hidden);
    assert.ok(drafts.length && drafts.every((r: any) => r.body === null && r.text_op === null && r.text_by === null));
  });

  test('a draft before the reveal: no body in a polled live, the feed, a card\'s history or the export', async () => {
    const db = connect(R.base, { token: R.tok('ed2') });
    const live = await new Promise<any[]>((res) => {
      const stop = db.live(['get items where board = $1', ['sb']], (r) => {
        stop();
        res(r);
      }, { poll: 2000 });
    });
    assert.equal(live.find((r) => r.key === D.key)?.body, null);
    const feed = await db.rows("get activity where board = 'sb'");
    const hist = await db.rows('get activity where item = $1', [D.key]);
    const exp = await db.batch(["get boards where key = 'sb'", "get items where board = 'sb'", "get members where board = 'sb'", "get activity where board = 'sb' order at desc limit 500"]);
    for (const [what, v] of Object.entries({ feed, hist, exp })) assert.equal(JSON.stringify(v).includes('secret'), false, what);
    assert.equal(hist[0]?.verb, 'drafted');
    assert.ok(hist.every((h: any) => h.body === null && h.was === null), 'no line of a draft holds its text');
    const own = await connect(R.base, { token: R.tok('ed1') }).rows('get items select body where key = $1', [D.key]);
    assert.match(own[0].body, /secret/, 'its author reads it');
  });

  test('no binding\'s name reaches a scoped token; the operator is told it', async () => {
    await board(R, 's5');
    const c = item('ed1', 's5', 'card');
    await q(R.tok('ed1'), 'insert items $1', [c]);
    await R.call(R.tok('lead'), 'reveal', { board: 's5' });
    await R.call(R.tok('lead'), 'open_vote', { board: 's5', dots: 1, ends: new Date(Date.now() + 3_600_000).toISOString() });
    assert.equal((await q(R.tok('ed1'), 'insert items $1', [item('ed1', 's5', 'dot', { parent: c.key })])).status, 200);
    const scoped = await q(R.tok('ed1'), 'insert items $1', [item('ed1', 's5', 'dot', { parent: c.key })]);
    assert.equal(scoped.status, 412);
    assert.equal(scoped.body.reason, 'no dots left');
    for (const name of ['spend_dot', 'refund_dot', 'log_add', 'log_draft', 'log_move', 'log_edit', 'log_gone', 'log_restore', 'allowances']) {
      assert.equal(scoped.text.includes(name), false, name);
    }
    const op = await R.op('insert items $1', [item('ed1', 's5', 'dot', { parent: c.key })]);
    assert.equal(op.body.binding, 'spend_dot');
  });

  test('an insert that leaves plus out lands with plus 0, as the rule pins it', async () => {
    const c = item('ed2', 'sb', 'card');
    delete c.plus;
    assert.equal((await q(R.tok('ed2'), 'insert items $1', [c])).status, 200);
    assert.equal((await R.rows('get items select plus where key = $1', [c.key]))[0].plus, 0);
  });

  test('settings: an editor\'s PATCH reaches no row (200, nothing written); the phase is no field of it', async () => {
    const id = await boardId('sb');
    const was = await R.rows('get boards where key = $1', ['sb']);
    const ed = await http(`${R.base}/boards/${id}`, { method: 'PATCH', token: R.tok('ed2'), body: { title: 'mine' } });
    assert.deepEqual([ed.status, ed.body], [200, { updated: 0 }]);
    const phase = await http(`${R.base}/boards/${id}`, { method: 'PATCH', token: R.tok('lead'), body: { phase: 'decide' } });
    assert.equal(phase.status, 403);
    assert.deepEqual(await R.rows('get boards where key = $1', ['sb']), was);
  });

  test('--call-rate: a request waking more binding runs than a second\'s worth is 400, the second of two big ones 429', async () => {
    await board(R, 's8');
    const many = Array.from({ length: 401 }, () => item('ed2', 's8', 'card'));
    const over = await q(R.tok('ed2'), 'insert items $1', [many]);
    assert.equal(over.status, 400);
    assert.match(over.text, /write fewer rows/);
    assert.equal((await R.rows("get items where board = 's8'")).length, 0);
    await R.op('insert items $1', [many.slice(0, 300).map((c) => ({ ...c, author: 'ed2' }))]);
    const keys = many.slice(0, 300).map((c) => c.key);
    const first = await q(R.tok('ed2'), 'set items {x: x + 1, pos_op: $1, pos_by: $2} where key in $3', [stamp('ed2'), 'ed2', keys]);
    const second = await q(R.tok('ed2'), 'set items {x: x + 1, pos_op: $1, pos_by: $2} where key in $3', [stamp('ed2'), 'ed2', keys]);
    assert.deepEqual([first.status, second.status], [200, 429]);
  });

  test('a token past exp ends the stream with token_expired; the replica asks for another and goes on', async () => {
    const exp = Math.floor(Date.now() / 1000) + 2;
    const s = new Stream(`${R.base}/items/changes?board=eq.sb`, R.tok('ed2', { exp }));
    streams.push(s);
    const asks: any[] = [];
    const A = await replica(R, 'ed2', { token: R.tok('ed2', { exp }), tokenProvider: (w: any) => (asks.push(w), R.tok('ed2')) });
    open.push(A);
    const ended = await until(() => s.of('error')[0], 'the stream ended at exp', 10_000);
    assert.deepEqual([ended.status, ended.code], [401, 'token_expired']);
    await until(() => asks.length, 'the replica asked for a token', 10_000);
    assert.equal(asks[0].errorCode, 'token_expired');
    const c = item('ed2', 'sb', 'card');
    assert.equal(await A.db.from('items').insertNew(c), 1);
    await until(() => A.db.status()[0].connected && A.db.status()[0].token === null, 'the stream open again');
  });

  test('removed while offline: queued edits refused, the text kept in the pending store, the rows gone from the replica and its store', async () => {
    await board(R, 's10');
    const c = item('ed2', 's10', 'card', { body: 'before' });
    await q(R.tok('ed2'), 'insert items $1', [c]);
    const key = `rookery:dune:ed2:${Math.random()}`;
    const A = await replica(R, 'ed2', { persist: key });
    await until(async () => (await A.db.from('items').where('key', c.key).first() as any)?.id === (await R.rows('get items select id where key = $1', [c.key]))[0].id, 'echoed');
    A.db.setOnline(false);
    const store = new Pending(new MemoryStorage(), 'p10');
    const pe = edit({ db: A.db, store, me: 'ed2' }, await A.db.from('items').where('key', c.key).first() as any, 'after, offline');
    assert.equal((await R.call(R.tok('lead'), 'remove_member', { board: 's10', member: 'ed2' })).status, 200);
    A.db.setOnline(true);
    const r = await pe;
    assert.ok(r.gone || r.refused || r.note, JSON.stringify(r));
    assert.equal(store.forCard(c.key).mine, 'after, offline', 'no typed text lost');
    assert.ok(A.refused.length >= 1);
    await until(async () => (await A.db.from('items').where('board', 's10').count()) === 0, 'rows left the replica');
    assert.equal((await R.rows('get items select body where key = $1', [c.key]))[0].body, 'before');
    await A.db.close();
    const B = await replica(R, 'ed2', { persist: key });
    open.push(B);
    assert.equal(await B.db.from('items').where('board', 's10').count(), 0, 'nor in its IndexedDB');
  });

  test('one account per replica: a second person in the same browser opens another key; the first\'s waiting writes stay', async () => {
    const k1 = `rookery:dune:ed1:${Math.random()}`;
    const A = await replica(R, 'ed1', { persist: k1 });
    A.db.setOnline(false);
    const c = item('ed1', 'sb', 'card', { body: 'waits for ed1' });
    A.db.from('items').insertNew(c).catch(() => {});
    await A.db.close();
    const B = await replica(R, 'ed2', { persist: `rookery:dune:ed2:${Math.random()}` });
    open.push(B);
    assert.equal(await B.db.from('items').where('key', c.key).count(), 0);
    const A2 = await replica(R, 'ed1', { persist: k1 });
    open.push(A2);
    await A2.db.pushed();
    assert.equal((await R.rows('get items select author where key = $1', [c.key]))[0].author, 'ed1');
  });

  test('the page renders text as text: no HTML sink in its modules, and the CSP header on every page', async () => {
    const pub = join(ROOT, 'public');
    for (const f of readdirSync(pub).filter((x) => x.endsWith('.js'))) {
      const src = readFileSync(join(pub, f), 'utf8');
      assert.doesNotMatch(src, /innerHTML|outerHTML|insertAdjacentHTML|document\.write|eval\(|new Function/, f);
    }
    for (const path of ['/', '/r/dune', '/r/dune/b/sb', '/app.js']) {
      const res = await fetch(`${env.app}${path}`);
      const csp = res.headers.get('content-security-policy') ?? '';
      assert.match(csp, /script-src 'self' 'wasm-unsafe-eval'/, path);
      assert.match(csp, new RegExp(`connect-src 'self' ${env.router.replace(/[.:/]/g, '\\$&')}`), path);
      assert.match(csp, /frame-ancestors 'none'/, path);
    }
    const xss = item('ed1', 'sb', 'card', { body: '<img src=x onerror=alert(1)></textarea><script>alert(2)</script>' });
    await q(R.tok('ed1'), 'insert items $1', [xss]);
    assert.equal((await R.rows('get items select body where key = $1', [xss.key]))[0].body, xss.body, 'stored as typed');
  });

  test('a style goes in through CSSOM, never as an attribute the CSP refuses', async () => {
    // The CSP's style-src is 'self' alone: a browser drops a style attribute
    // a script sets, so the editor's place and a person's colour go by CSSOM.
    const csp = (await fetch(`${env.app}/`)).headers.get('content-security-policy') ?? '';
    assert.match(csp, /style-src 'self'(;|$)/);
    const attrs: string[] = [];
    const props: string[][] = [];
    class N {}
    class El extends N {
      className = '';
      style = { setProperty: (k: string, v: string) => props.push([k, v]) };
      setAttribute(k: string) {
        attrs.push(k);
      }
      addEventListener() {}
      append() {}
    }
    const g = globalThis as any;
    const was = { document: g.document, Node: g.Node };
    g.Node = N;
    g.document = { createElement: () => new El(), createTextNode: () => new N() };
    try {
      const { h } = await import('../public/ui.js');
      h('textarea', { class: 'editor', style: 'left:4px;top:5px;width:6px;height:7px' });
      h('li', { style: '--c:#e4572e' }, 'Ada');
    } finally {
      g.document = was.document;
      g.Node = was.Node;
    }
    assert.deepEqual(attrs, []);
    assert.deepEqual(props, [['left', '4px'], ['top', '5px'], ['width', '6px'], ['height', '7px'], ['--c', '#e4572e']]);
  });

  test('new rooms: five an hour from one address, then 429', async () => {
    const tag = Math.random().toString(36).slice(2, 7);
    const made = [];
    for (let i = 0; i < 6; i++) {
      const res = await fetch(`${env.app}/api/rooms`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ room: `nr-${tag}-${i}`, name: 'Ada' }) });
      made.push(res.status);
    }
    assert.deepEqual(made, [201, 201, 201, 201, 201, 429]);
    const placed = (i: number) => http(`${env.router}/_shard/tenants/${roomTenant(`nr-${tag}-${i}`)}`, { token: env.cfg.shardToken });
    assert.deepEqual([(await placed(4)).status, (await placed(5)).status], [200, 404], 'the sixth placed no tenant');
  });

  test('join: a wrong code is 403, past ten a minute 429; the right one sets an HttpOnly cookie that refreshes the token', async () => {
    const post = (path: string, body: unknown, cookie = '') =>
      fetch(`${env.app}${path}`, { method: 'POST', headers: { 'content-type': 'application/json', cookie }, body: JSON.stringify(body) });
    const res = await post('/api/join', { room: 'dune', code: 'test-code-123', name: 'Ada' });
    assert.equal(res.status, 200);
    const cookie = res.headers.get('set-cookie')!;
    assert.match(cookie, /HttpOnly; SameSite=Strict/);
    const body = await res.json();
    assert.equal(body.tenant, R.tenant);
    const t = await post('/api/token', { room: 'dune' }, cookie.split(';')[0]);
    assert.equal(t.status, 200);
    assert.equal((await t.json()).sub, body.sub, 'the cookie keeps who joined');
    const forged = cookie.split(';')[0].replace(/\.[^.]+$/, '.AAAA');
    assert.equal((await post('/api/token', { room: 'dune' }, forged)).status, 401);
    const wrong = [];
    for (let i = 0; i < 11; i++) wrong.push((await post('/api/join', { room: 'other', code: 'wrong-code', name: 'Eve' })).status);
    assert.deepEqual(wrong, [...Array(10).fill(403), 429]);
    assert.equal((await post('/api/join', { room: 'other', code: 'test-code-123', name: 'Eve' })).status, 429, 'past the limit, the right code waits too');
    assert.deepEqual(await R.rows('get people select name where sub = $1', [body.sub]), [{ name: 'Ada' }]);
  });

  test('the app\'s token reaches people alone: no board, item or feed', async () => {
    const app = appToken(env.cfg.jwtSecret, R.tenant);
    assert.deepEqual((await q(app, "get items where board = 'sb'")).body, []);
    assert.deepEqual((await q(app, "get activity where board = 'sb'")).body, []);
    assert.equal((await q(app, 'insert items $1', [item('app', 'sb', 'card')])).status, 403);
    assert.equal((await R.call(app, 'reveal', { board: 'sb' })).status, 404);
  });

  test('a role change counts at the next statement, with no token rotated', async () => {
    await board(R, 's15');
    const t = R.tok('ed2');
    assert.equal((await q(t, 'insert items $1', [item('ed2', 's15', 'card')])).status, 200);
    assert.equal((await R.call(R.tok('lead'), 'add_member', { board: 's15', member: 'ed2', role: 'viewer' })).status, 200);
    assert.equal((await q(t, 'insert items $1', [item('ed2', 's15', 'card')])).status, 403);
    assert.equal((await R.call(R.tok('lead'), 'add_member', { board: 's15', member: 'ed2', role: 'editor' })).status, 200);
    assert.equal((await q(t, 'insert items $1', [item('ed2', 's15', 'card')])).status, 200);
  });

  test('a person may not undo someone else\'s change: the stamp guards it and the rule pins the actor', async () => {
    const c = item('ed1', 'sb', 'card');
    await q(R.tok('ed1'), 'insert items $1', [c]);
    const op = stamp('ed1');
    await q(R.tok('ed1'), BIND.move, [400, op, 'ed1', c.key]);
    const undo = await q(R.tok('ed2'), "set items {x: $1, pos_op: $2, pos_by: $3} where key = $4 and pos_op = $5 require 1 else 'moved since'", [c.x, stamp('ed2'), 'ed1', c.key, op]);
    assert.equal(undo.status, 403, 'an undo in another\'s name');
    assert.equal((await R.rows('get items select x where key = $1', [c.key]))[0].x, 400);
  });

  test('a dot is never restored, never moved, never taken back by another', async () => {
    const dot = item('ed1', 'sv', 'dot', { parent: V.key });
    assert.equal((await q(R.tok('ed1'), 'insert items $1', [dot])).status, 200);
    assert.equal((await q(R.tok('ed1'), BIND.move, [1, stamp('ed1'), 'ed1', dot.key])).status, 403, 'moved');
    assert.equal((await q(R.tok('ed2'), BIND.gone, [new Date().toISOString(), stamp('ed2'), 'ed2', dot.key])).status, 403, 'taken back by another');
    assert.equal((await q(R.tok('ed1'), BIND.gone, [new Date().toISOString(), stamp('ed1'), 'ed1', dot.key])).status, 200, 'taken back');
    assert.equal((await q(R.tok('ed1'), BIND.gone, [null, stamp('ed1'), 'ed1', dot.key])).status, 403, 'restored');
  });

  test('a viewer reads and gives +1s, and writes nothing else through the replica: each refusal put back and told', async () => {
    const A = await replica(R, 'view');
    open.push(A);
    await until(async () => (await A.db.from('items').where('key', F.key).first() as any)?.id === (await R.rows('get items select id where key = $1', [F.key]))[0].id, 'echoed');
    const before = await R.rows('get items select x, body where key = $1', [F.key]);
    const refusals = await Promise.allSettled([
      A.db.from('items').where('key', F.key).update({ x: 3, pos_op: stamp('view'), pos_by: 'view' }),
      A.db.from('items').insertNew(item('view', 'sb', 'card')),
    ]);
    assert.deepEqual(refusals.map((r) => r.status === 'rejected' && (r.reason as any).status), [403, 403]);
    assert.equal(A.refused.length, 2);
    assert.equal(await A.db.from('items').where('key', F.key).update({ plus: inc(1) }), 1);
    assert.deepEqual(await R.rows('get items select x, body where key = $1', [F.key]), before);
    await until(async () => (await A.db.from('items').where('key', F.key).first() as any).x === before[0].x, 'put back');
  });

  test('the scheduled end_votes is the server\'s: a person cannot run it, the operator can', async () => {
    await board(R, 's19');
    await R.call(R.tok('lead'), 'reveal', { board: 's19' });
    await R.call(R.tok('lead'), 'open_vote', { board: 's19', dots: 3, ends: new Date(Date.now() - 1000).toISOString() });
    for (const who of ['lead', 'ed2']) assert.equal((await R.q(R.tok(who), 'call end_votes')).status, 404, who);
    assert.equal((await R.rows("get boards select phase where key = 's19'"))[0].phase, 'vote');
    assert.equal((await R.op('call end_votes')).status, 200);
    assert.equal((await R.rows("get boards select phase where key = 's19'"))[0].phase, 'decide');
  });

  test('a cursor\'s beat changes its position alone: a name tag or colour is set once, at the insert', async () => {
    const put = (set: string) =>
      q(R.tok('ed2'), `put cursors {member: 'ed2', board: 'sb', name: 'ed2', color: '#123', x: 1, y: 1, drag: null, dx: 0, dy: 0, drafts: 0, seen: now()} if absent else set {${set}}`);
    assert.equal((await put('x: 5, seen: now()')).status, 200, 'the first beat inserts');
    assert.equal((await put('x: 5, seen: now()')).status, 200, 'the next sets');
    assert.equal((await put("name: 'lead'")).status, 403);
    assert.equal((await put("color: '#fff'")).status, 403);
    assert.equal((await put("member: 'lead'")).status, 403);
    assert.deepEqual(await R.rows("get cursors select name, color, x where member = 'ed2' and board = 'sb'"), [{ name: 'ed2', color: '#123', x: 5 }]);
  });

  test('a person in one room reaches nothing of another, by any route', async () => {
    const t = O.tok('stranger');
    const routes = await Promise.all([
      q(t, 'get items'),
      http(`${R.base}/items`, { token: t }),
      http(`${R.base}/batch`, { token: t, body: JSON.stringify({ query: 'get items' }), headers: { 'content-type': 'application/x-ndjson' } }),
      R.call(t, 'reveal', { board: 'sb' }),
    ]);
    assert.deepEqual(routes.map((r) => r.status), [403, 403, 403, 403]);
    const s = new Stream(`${R.base}/items/changes`, t);
    streams.push(s);
    await s.opened;
    assert.equal(s.status, 403);
  });
});
