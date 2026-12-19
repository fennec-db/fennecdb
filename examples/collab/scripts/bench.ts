// `npm run bench`: Rookery's numbers, over clusters of its own (two tenant
// nodes and fennec-shard, every process on a port the system picks) and
// through the router, as the page reaches it. Each row is a fixed count of
// operations, p50 and p99 over them; the room's plan is lifted so what is
// measured is the database, not the quota. Results go to
// data/bench.json and data/bench.md, the machine and its load with them.
//
//   BENCH=smoke npm run bench    a minute or two, to see that every row runs
//   npm run bench                the full run: a quiet machine, a background script
//   CHROME_PATH=...              adds the page's row (Chrome's CPU and frames)
//
// Rows (the design's §7): drop to visible by room size; cursor to visible
// by people and rate, with the writer's busy share; the cursors rule
// room-wide against per board; a write to what the rules read (members
// against allowances); bindings; a storm on hot cards; the return of an
// offline queue at an added round trip; seed and resume; the page;
// memory a stream; durability; the export; the wire; the keys' bytes.
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { cpus, loadavg, platform, release, tmpdir, totalmem } from 'node:os';
import { join } from 'node:path';
import { connect, type FennecHttp } from '@fennecdb/web';
import { ROOT } from '../src/config.ts';
import { insertMany, poster } from '../src/seed.ts';
import { edit, Pending, stamp } from '../public/pending.js';
import { board, digest, inc, item, MemoryStorage, placement, replica, room, start, until, type Env, type Room } from '../test/harness.ts';
import { Relay } from '../test/proxy.ts';

const SMOKE = process.env.BENCH === 'smoke';
const pick = <T>(full: T, smoke: T): T => (SMOKE ? smoke : full);
const OPEN = { streams: 100_000, writes: 1_000_000, bytes: 0, rows: 0 };
const results: Record<string, any> = {};
const rows: [string, string, string][] = [];

const pct = (xs: number[], p: number) => {
  if (!xs.length) return NaN;
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor(s.length * p))];
};
const ms = (x: number) => (Number.isFinite(x) ? `${x.toFixed(x < 10 ? 2 : 0)} ms` : 'n/a');
const p5099 = (xs: number[]) => `p50 ${ms(pct(xs, 0.5))}, p99 ${ms(pct(xs, 0.99))}`;
const wait = (t: number) => new Promise((r) => setTimeout(r, t));

function row(name: string, measured: string, conditions: string, data: unknown) {
  rows.push([name, measured, conditions]);
  results[name] = data;
  console.log(`${name}: ${measured} (${conditions})`);
}

async function guarded(name: string, f: () => Promise<void>) {
  try {
    await f();
  } catch (e) {
    row(name, `failed: ${(e as Error).message}`, '', { error: String(e) });
  }
}

const envs: Env[] = [];
async function cluster(o: Parameters<typeof start>[0] = {}): Promise<Env> {
  const e = await start({ plan: OPEN, ...o });
  envs.push(e);
  return e;
}

/** The node holding the room, its admin token, and the process's CPU seconds and RSS (KB). */
async function nodeOf(E: Env, R: Room) {
  const node = (await placement(E, R.tenant)).node;
  const pid = E.cluster.pid(node);
  // Linux from /proc (a slim image has no ps); elsewhere ps.
  if (platform() === 'linux') {
    const stat = () => readFileSync(`/proc/${pid}/stat`, 'utf8').split(') ')[1].split(' ');
    return {
      node,
      cpu: () => (Number(stat()[11]) + Number(stat()[12])) / 100,
      rss: () => Number(/VmRSS:\s+(\d+)/.exec(readFileSync(`/proc/${pid}/status`, 'utf8'))?.[1]),
    };
  }
  const ps = (f: string) => execFileSync('ps', ['-o', `${f}=`, '-p', String(pid)]).toString().trim();
  const cpu = () => ps('time').split(/[:.]/).map(Number).reduce((a, v, i, all) => (i === all.length - 1 ? a + v / 100 : a * 60 + v), 0);
  return { node, cpu, rss: () => Number(ps('rss')) };
}

function people(R: Room, n: number, url = R.base): { sub: string; db: FennecHttp }[] {
  return Array.from({ length: n }, (_, i) => {
    const sub = `p${String(i).padStart(3, '0')}`;
    return { sub, db: connect(url, { token: R.tok(sub) }) };
  });
}

async function seated(R: Room, b: string, n: number) {
  const subs = Array.from({ length: n }, (_, i) => `p${String(i).padStart(3, '0')}`);
  await board(R, b, { editors: subs, viewer: null });
  return subs;
}

// 1. Drop to visible, by room size, with the room's cursors beating at the adaptive rate.
async function dropToVisible() {
  for (const n of pick([10, 25, 50, 100], [10])) {
    const E = await cluster();
    const R = await room(E, `drop${n}`);
    await seated(R, 'b', n);
    const c = item('lead', 'b', 'card');
    await R.op('insert items $1', [c]);
    const folk = people(R, n);
    let target = -1;
    let got = 0;
    let t0 = 0;
    const last: number[] = [];
    const stops = folk.map((p) =>
      p.db.subscribe('items', { board: 'eq.b' }, (ev: any) => {
        if ((ev.puts ?? []).some((r: any) => r.key === c.key && r.x === target) && ++got === n) last.push(performance.now() - t0);
      }, { onError: () => {} }),
    );
    const obs = await replica(R, 'p000');
    const live: number[] = [];
    obs.db.live(obs.db.from('items').where('key', c.key), (rs: any[]) => {
      if (rs[0]?.x === target) live.push(performance.now() - t0);
    });
    await wait(500);
    let beating = true;
    const hz = Math.min(10, Math.max(1, 250 / n));
    const beats = folk.map(async (p, i) => {
      for (let k = 0; beating; k++) {
        await p.db.from('cursors').upsert({ member: p.sub, board: 'b', name: p.sub, color: '#888', x: k, y: i, drag: null, dx: 0, dy: 0, drafts: 0, seen: new Date() }, { x: k, seen: new Date() }).catch(() => {});
        await wait(1000 / hz);
      }
    });
    const writer = folk[n - 1].db;
    for (let i = 0; i < pick(200, 20); i++) {
      target = 1000 + i;
      got = 0;
      const seenLive = live.length;
      t0 = performance.now();
      await writer.from('items').where('key', c.key).update({ x: target, pos_op: stamp('w'), pos_by: folk[n - 1].sub });
      await until(() => got === n && live.length > seenLive, 'every subscriber and the replica saw the drop', 30_000);
    }
    beating = false;
    await Promise.all(beats);
    stops.forEach((s) => s());
    obs.db.close();
    row(`drop to visible, ${n} people`, `last of ${n} streams ${p5099(last)}; replica's live query ${p5099(live)}`, `${pick(200, 20)} drops, cursors at ${hz.toFixed(0)} Hz each`, { n, hz, last, live });
  }
}

// 2 and 3. Cursor to visible, by people and rate; the writer's busy share from the node's CPU.
async function cursors() {
  for (const n of pick([10, 25, 50, 100], [10])) {
    for (const hz of pick([2, 5, 10], [5])) {
      const E = await cluster();
      const R = await room(E, `cur${n}x${hz}`);
      await seated(R, 'b', n);
      const folk = people(R, n);
      const sent = new Map<number, number>();
      const seen: number[] = [];
      const stops = folk.map((p, i) =>
        p.db.subscribe('cursors', { board: 'eq.b' }, (ev: any) => {
          if (i !== 1) return;
          for (const r of ev.puts ?? ev.rows ?? []) {
            if (r.member !== 'p000' || !sent.has(r.x)) continue;
            seen.push(performance.now() - sent.get(r.x)!);
            sent.delete(r.x);
          }
        }, { onError: () => {} }),
      );
      await wait(500);
      const N = await nodeOf(E, R);
      const cpu0 = N.cpu();
      const t0 = performance.now();
      const count = pick(60, 10);
      await Promise.all(folk.map(async (p, i) => {
        for (let k = 1; k <= count; k++) {
          const at = performance.now();
          if (i === 0) sent.set(k, at);
          await p.db.from('cursors').upsert({ member: p.sub, board: 'b', name: p.sub, color: '#888', x: k, y: i, drag: null, dx: 0, dy: 0, drafts: 0, seen: new Date() }, { x: k, seen: new Date() }).catch(() => {});
          const left = 1000 / hz - (performance.now() - at);
          if (left > 0) await wait(left);
        }
      }));
      const secs = (performance.now() - t0) / 1000;
      const busy = (N.cpu() - cpu0) / secs;
      stops.forEach((s) => s());
      row(`cursor to visible, ${n} people at ${hz} Hz`, `${p5099(seen)}; the node's CPU ${(busy * 100).toFixed(0)}% of a core at ${((n * count) / secs).toFixed(0)} beats/s`, `${count} beats each`, { n, hz, seen, busy, rate: (n * count) / secs });
    }
  }
}

// 4. The cursors rule: room-wide `read` against `read where board in (get members ...)`.
async function cursorsRule() {
  const variant = join(tmpdir(), `rookery-policy-${process.pid}.txt`);
  writeFileSync(variant, readFileSync(join(ROOT, 'policy.txt'), 'utf8').replace(/^cursors(\s+)read\s*$/m, 'cursors$1read                                          where board in (get members select board where member = $jwt.sub)'));
  const n = pick(100, 10);
  for (const [label, policy] of [['room-wide', undefined], ['per board', variant]] as const) {
    const E = await cluster({ policy });
    const R = await room(E, 'rule');
    await seated(R, 'b', n);
    const folk = people(R, n);
    let got = 0;
    let want = -1;
    const stops = folk.map((p) => p.db.subscribe('cursors', { board: 'eq.b' }, (ev: any) => {
      if ((ev.puts ?? []).some((r: any) => r.x === want)) got++;
    }, { onError: () => {} }));
    await wait(500);
    const N = await nodeOf(E, R);
    const lat: number[] = [];
    const cpu0 = N.cpu();
    const count = pick(200, 20);
    for (let k = 1; k <= count; k++) {
      want = k;
      got = 0;
      const t0 = performance.now();
      await folk[0].db.from('cursors').upsert({ member: 'p000', board: 'b', name: 'p000', color: '#888', x: k, y: 0, drag: null, dx: 0, dy: 0, drafts: 0, seen: new Date() }, { x: k, seen: new Date() });
      await until(() => got === n, 'every stream saw the beat', 30_000);
      lat.push(performance.now() - t0);
    }
    const cpu = ((N.cpu() - cpu0) / count) * 1000;
    stops.forEach((s) => s());
    row(`cursors rule, ${label}`, `beat to the last of ${n} streams ${p5099(lat)}; node CPU ${cpu.toFixed(2)} ms a beat`, `${count} beats, ${n} scoped streams`, { label, lat, cpuMs: cpu });
  }
}

// 5. A write to what the rules read: members against allowances, at scoped items streams.
async function rulesRead() {
  const n = pick(100, 10);
  const E = await cluster();
  const R = await room(E, 'reads');
  await seated(R, 'b', n);
  await R.call(R.tok('lead'), 'reveal', { board: 'b' });
  await R.call(R.tok('lead'), 'open_vote', { board: 'b', dots: 5, ends: new Date(Date.now() + 3_600_000).toISOString() });
  const stops = people(R, n).map((p) => p.db.subscribe('items', { board: 'eq.b' }, () => {}, { onError: () => {} }));
  await wait(500);
  const N = await nodeOf(E, R);
  const count = pick(200, 20);
  for (const [label, q] of [
    ['members', "set members {role: 'editor'} where board = 'b' and member = 'p000'"],
    ['allowances', "set allowances {dots: dots} where board = 'b' and member = 'p000'"],
  ] as const) {
    const lat: number[] = [];
    const cpu0 = N.cpu();
    for (let k = 0; k < count; k++) {
      const t0 = performance.now();
      await R.op(q);
      lat.push(performance.now() - t0);
    }
    row(`a write to ${label}`, `${p5099(lat)}; node CPU ${(((N.cpu() - cpu0) / count) * 1000).toFixed(2)} ms a write`, `${count} writes, ${n} scoped items streams`, { label, lat });
  }
  stops.forEach((s) => s());
}

// 6. Bindings: a drop (log_move) against a +1 (none), and a group move of 50 cards.
async function bindings() {
  const E = await cluster();
  const R = await room(E, 'bind');
  await seated(R, 'b', 1);
  await R.call(R.tok('lead'), 'reveal', { board: 'b' });
  const cards = Array.from({ length: 50 }, () => item('p000', 'b', 'card'));
  await R.op('insert items $1', [cards]);
  const db = people(R, 1)[0].db;
  const count = pick(500, 50);
  const time = async (f: () => Promise<unknown>) => {
    const lat: number[] = [];
    for (let k = 0; k < count; k++) {
      const t0 = performance.now();
      await f();
      lat.push(performance.now() - t0);
    }
    return lat;
  };
  const drop = await time(() => db.from('items').where('key', cards[0].key).update({ x: Math.random() * 900, pos_op: stamp('p000'), pos_by: 'p000' }));
  const plus = await time(() => db.from('items').where('key', cards[0].key).update({ plus: inc(1) }));
  const group = await time(() => db.from('items').where('key', 'in', cards.map((c) => c.key)).update({ x: Math.random() * 900, pos_op: stamp('p000'), pos_by: 'p000' }));
  row('bindings', `a drop ${p5099(drop)}; a +1 (no binding) ${p5099(plus)}; a group move of 50 ${p5099(group)}`, `${count} writes each, one person's token`, { drop, plus, group });
}

// 7. A storm: sixteen replicas editing four hot cards.
async function storm() {
  const E = await cluster();
  const R = await room(E, 'storm');
  const subs = await seated(R, 'b', 16);
  await R.call(R.tok('lead'), 'reveal', { board: 'b' });
  const hot = Array.from({ length: 4 }, () => item('lead', 'b', 'card', { body: 'a hot card' }));
  await R.op('insert items $1', [hot]);
  const reps = await Promise.all(subs.map((s) => replica(R, s)));
  for (const r of reps) await until(async () => (await r.db.from('items').count()) === 4, 'the hot cards');
  let refused = 0;
  const t0 = performance.now();
  const outcomes = await Promise.all(reps.map(async (r, i) => {
    const store = new Pending(new MemoryStorage(), r.sub);
    const out = { merged: 0, notes: 0 };
    for (let k = 0; k < pick(20, 5); k++) {
      const c = hot[(i + k) % 4];
      const rowNow = await r.db.from('items').where('key', c.key).first();
      const res = await edit({ db: r.db, store, me: r.sub }, rowNow, k % 2 ? `${rowNow.body} ${r.sub}${k}` : `${r.sub}${k} ${rowNow.body}`);
      if (res.merged) out.merged++;
      if (res.note) out.notes++;
      if (res.merged || res.note) refused++;
    }
    return out;
  }));
  const want = digest(await R.rows("get items where board = 'b'"));
  for (const r of reps) await until(async () => digest(await r.db.from('items').where('board', 'b').rows()) === want, 'converged', 60_000);
  const secs = (performance.now() - t0) / 1000;
  const merged = outcomes.reduce((a, o) => a + o.merged, 0);
  const notes = outcomes.reduce((a, o) => a + o.notes, 0);
  reps.forEach((r) => r.db.close());
  row('storm', `${(refused / secs).toFixed(1)} refusals/s; ${merged} merged and sent again, ${notes} merge notes; converged in ${secs.toFixed(1)} s`, `16 replicas, ${pick(20, 5)} edits each on 4 hot cards`, { merged, notes, secs });
}

// 8. Return: an offline queue sent at an added round trip.
async function returning() {
  const E = await cluster();
  const R = await room(E, 'ret');
  await seated(R, 'b', 1);
  const relay = await new Relay(E.router).start();
  try {
    for (const q of pick([100, 500], [20])) {
      for (const rtt of pick([0, 50, 150], [0, 50])) {
        relay.delay = 0;
        const A = await replica(R, 'p000', { url: `${relay.url}/t/${R.tenant}` });
        const c = item('p000', 'b', 'card');
        await A.db.from('items').insertNew(c);
        A.db.setOnline(false);
        for (let k = 0; k < q; k++) void A.db.from('items').where('key', c.key).update({ x: k, pos_op: stamp('p000'), pos_by: 'p000' }).catch(() => {});
        relay.delay = rtt;
        const t0 = performance.now();
        A.db.setOnline(true);
        await A.db.pushed();
        const took = performance.now() - t0;
        A.db.close();
        row(`return, ${q} queued at +${rtt} ms`, `${(took / 1000).toFixed(2)} s to pushed(), ${(took / q).toFixed(1)} ms a write`, 'one write at a time (G12)', { q, rtt, took });
      }
    }
  } finally {
    await relay.stop();
  }
}

// 9. Seed and resume: a board of 2 000 items in Node (fake-indexeddb under persist).
async function seed() {
  const E = await cluster();
  const R = await room(E, 'seed');
  await seated(R, 'b', 1);
  await R.call(R.tok('lead'), 'reveal', { board: 'b' });
  await insertMany(poster(E.cfg, R.slug), E.cfg.operatorToken, Array.from({ length: pick(2000, 400) }, () => item('lead', 'b', 'card')));
  const key = `bench:${process.pid}`;
  let t0 = performance.now();
  const first = await replica(R, 'p000', { persist: key });
  const seedMs = performance.now() - t0;
  first.db.close();
  t0 = performance.now();
  const again = await replica(R, 'p000', { persist: key });
  const reopenMs = performance.now() - t0;
  again.db.close();
  row('seed and resume', `seed to ready() ${ms(seedMs)}; a persisted reopen ${ms(reopenMs)}`, `${pick(2000, 400)} items, Node 22+, persist over fake-indexeddb`, { seedMs, reopenMs });
}

// 11. Memory a stream on the node.
async function memory() {
  const E = await cluster();
  const R = await room(E, 'mem');
  const n = pick(200, 20);
  await seated(R, 'b', n);
  const N = await nodeOf(E, R);
  const before = N.rss();
  // Read once every stream has seeded, so the figure is n streams' and not a time's.
  let open = 0;
  const stops = people(R, n).map((p) => p.db.subscribe('items', { board: 'eq.b' }, () => {}, { onError: () => {}, onState: (s: string) => s === 'open' && open++ }));
  await until(() => open >= n, 'every stream open', 60_000);
  const after = N.rss();
  stops.forEach((s) => s());
  row('memory', `${((after - before) / n).toFixed(1)} KB RSS a stream`, `${n} scoped items streams on one node`, { n, before, after });
}

// 12. Durability: a cursor beat at --sync 250 against always.
async function durability() {
  for (const sync of ['250', 'always']) {
    const E = await cluster({ sync });
    const R = await room(E, `sync${sync}`);
    await seated(R, 'b', 10);
    const folk = people(R, 10);
    const lat: number[] = [];
    await Promise.all(folk.map(async (p) => {
      for (let k = 0; k < pick(200, 20); k++) {
        const t0 = performance.now();
        await p.db.from('cursors').upsert({ member: p.sub, board: 'b', name: p.sub, color: '#888', x: k, y: 0, drag: null, dx: 0, dy: 0, drafts: 0, seen: new Date() }, { x: k, seen: new Date() });
        lat.push(performance.now() - t0);
      }
    }));
    row(`durability, --sync ${sync}`, `a cursor beat ${p5099(lat)}`, `10 people beating as fast as answered`, { sync, lat });
  }
}

// 13. The export: one read-only /batch, one snapshot.
async function exported() {
  const E = await cluster();
  const R = await room(E, 'exp');
  await seated(R, 'b', 1);
  await R.call(R.tok('lead'), 'reveal', { board: 'b' });
  await insertMany(poster(E.cfg, R.slug), E.cfg.operatorToken, Array.from({ length: pick(2000, 200) }, () => item('lead', 'b', 'card')));
  const feed = Array.from({ length: pick(10_000, 1000) }, (_, i) => ({ board: 'b', actor: 'lead', verb: 'moved', op: `x.${i}`, at: new Date().toISOString() }));
  for (let i = 0; i < feed.length; i += 400) await R.op('insert activity $1', [feed.slice(i, i + 400)]);
  const db = people(R, 1)[0].db;
  const lat: number[] = [];
  let size = 0;
  for (let k = 0; k < pick(20, 3); k++) {
    const t0 = performance.now();
    const out = await db.batch([['get boards where key = $1', ['b']], ["get items where board = $1 limit 100000", ['b']], ['get members where board = $1', ['b']], ['get activity where board = $1 order at desc limit 100000', ['b']]] as any);
    lat.push(performance.now() - t0);
    size = JSON.stringify(out).length;
  }
  row('export', `${p5099(lat)}; ${(size / 1e6).toFixed(2)} MB of JSON`, `${pick(2000, 200)} items and ${feed.length} feed lines, one /batch`, { lat, size });
}

// 15. The wire: bytes a change on a stream, with and without --http-gzip.
// A node compresses nothing for a client on this host or a private network
// unless told to (`--http-gzip-local`): every client here is on loopback,
// so without it both cases would measure the same uncompressed bytes.
async function wire() {
  const per: Record<string, number> = {};
  for (const gz of [false, true]) {
    const E = await cluster({ nodeFlags: gz ? ['--http-gzip', '256', '--http-gzip-local'] : ['--http-gzip', 'off'] });
    const R = await room(E, 'wire');
    await seated(R, 'b', 1);
    const relay = await new Relay(E.router).start();
    const c = item('lead', 'b', 'card');
    await R.op('insert items $1', [c]);
    const db = connect(`${relay.url}/t/${R.tenant}`, { token: R.tok('p000') });
    let n = 0;
    const stop = db.subscribe('items', { board: 'eq.b' }, (ev: any) => (n += (ev.puts ?? []).length), { onError: () => {} });
    await until(() => relay.streams() === 1, 'the stream open');
    const b0 = relay.bytes();
    const count = pick(500, 50);
    for (let k = 0; k < count; k++) await R.op('set items {x: $1} where key = $2', [k, c.key]);
    await until(() => n >= count, 'every change heard');
    const bytes = (per[String(gz)] = (relay.bytes() - b0) / count);
    stop();
    await relay.stop();
    row(`wire, ${gz ? 'with' : 'without'} --http-gzip`, `${bytes.toFixed(0)} B a change on the stream`, `${count} moves of one card`, { gz, per: bytes });
  }
  if (per.true >= per.false) throw new Error(`the wire row compared nothing: ${per.true} B a change with --http-gzip, ${per.false} B without`);
}

// 16. The keys: what `_idempotency` keeps a key -- its row as the operator
// reads it, in JSON, a stand-in for the record's bytes (the file grows by
// whole segments, so its size is no measure) -- extrapolated to 7 days.
async function keys() {
  const E = await cluster();
  const R = await room(E, 'keys');
  await seated(R, 'b', 1);
  const c = item('lead', 'b', 'card');
  await R.op('insert items $1', [c]);
  const db = people(R, 1)[0].db;
  const count = pick(5000, 500);
  for (let k = 0; k < count; k++) await db.withIdempotencyKey(`bench-${k}-${process.pid}`).from('items').where('key', c.key).update({ x: k, pos_op: stamp('p000'), pos_by: 'p000' });
  const kept = await R.rows('get _idempotency limit 100000');
  const perKey = JSON.stringify(kept).length / kept.length;
  const week = perKey * 5 * 604_800;
  row('the keys', `about ${perKey.toFixed(0)} B a key; at 5 drops/s for 7 days about ${(week / 1e9).toFixed(2)} GB of _idempotency`, `${count} keyed drops; a key's row as JSON`, { perKey, keys: kept.length, week });
}

// 10. The page: Chrome's CPU and frames while the board takes 250 cursor events/s and 5 drops/s.
async function page() {
  const CHROME = process.env.CHROME_PATH;
  if (!CHROME) return row('the page', 'not run: CHROME_PATH names no Chrome', '', null);
  const { default: puppeteer } = await import('puppeteer-core');
  const E = await cluster();
  const R = await room(E, 'page');
  const n = 50;
  await seated(R, 'b', n);
  await R.call(R.tok('lead'), 'reveal', { board: 'b' });
  const cards = Array.from({ length: 200 }, (_, i) => item('lead', 'b', 'card', { x: 40 + (i % 20) * 60, y: 40 + Math.floor(i / 20) * 60, w: 50, h: 40 }));
  await R.op('insert items $1', [cards]);
  const browser = await puppeteer.launch({ executablePath: CHROME, headless: true, args: ['--no-sandbox'], defaultViewport: { width: 1440, height: 900 } });
  try {
    const ctx = await browser.createBrowserContext();
    const tab = await ctx.newPage();
    await tab.goto(`${E.app}/`);
    const seat = await tab.evaluate(async (slug: string) => (await fetch('/api/join', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ room: slug, code: 'test-code-123', name: 'Viewer' }) })).json(), R.slug);
    await R.call(R.tok('lead'), 'add_member', { board: 'b', member: seat.sub, role: 'editor' });
    await tab.goto(`${E.app}/r/${R.slug}/b/b`);
    await tab.waitForSelector('.stage svg');
    const folk = people(R, n);
    let on = true;
    const t0 = performance.now();
    const beats = folk.map(async (p, i) => {
      for (let k = 0; on; k++) {
        await p.db.from('cursors').upsert({ member: p.sub, board: 'b', name: p.sub, color: '#888', x: (k * 7) % 1200, y: i * 15, drag: null, dx: 0, dy: 0, drafts: 0, seen: new Date() }, { x: (k * 7) % 1200, seen: new Date() }).catch(() => {});
        await wait(200);
      }
    });
    const drops = (async () => {
      for (let k = 0; on; k++) {
        await folk[0].db.from('items').where('key', cards[k % 200].key).update({ x: (k * 13) % 1200, pos_op: stamp('p000'), pos_by: 'p000' }).catch(() => {});
        await wait(200);
      }
    })();
    const cdp = await tab.createCDPSession();
    await cdp.send('Performance.enable');
    const m = async () => Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((x: any) => [x.name, x.value]));
    const m0 = await m();
    // A string, not a function: tsx compiles with esbuild's keepNames, which
    // wraps the named callback in `__name(...)`, a helper the page lacks
    // ("__name is not defined" ended the row on 16 December).
    const frames = (await tab.evaluate(`new Promise((r) => {
      const out = [];
      let last = performance.now();
      const end = last + ${pick(30, 5)} * 1000;
      const f = (t) => {
        out.push(t - last);
        last = t;
        if (t < end) requestAnimationFrame(f);
        else r(out);
      };
      requestAnimationFrame(f);
    })`)) as number[];
    const m1 = await m();
    on = false;
    await Promise.all([...beats, drops]);
    const secs = (performance.now() - t0) / 1000;
    const cpu = ((m1.TaskDuration - m0.TaskDuration) / (m1.Timestamp - m0.Timestamp)) * 1000;
    row('the page', `${cpu.toFixed(0)} ms of CPU a second; frames ${p5099(frames)}`, `${n} cursors at 5 Hz and 5 drops/s, 200 cards, ${secs.toFixed(0)} s`, { cpu, frames });
  } finally {
    await browser.close();
  }
}

const t0 = Date.now();
const load = loadavg()[0];
// BENCH_ROWS=keys,wire runs those rows alone.
const only = (process.env.BENCH_ROWS ?? '').split(',').filter(Boolean);
for (const [name, f] of [
  ['drop to visible', dropToVisible],
  ['cursors', cursors],
  ['cursors rule', cursorsRule],
  ['rules read', rulesRead],
  ['bindings', bindings],
  ['storm', storm],
  ['return', returning],
  ['seed', seed],
  ['page', page],
  ['memory', memory],
  ['durability', durability],
  ['export', exported],
  ['wire', wire],
  ['keys', keys],
] as const) {
  if (only.length && !only.includes(name)) continue;
  await guarded(name, f);
  for (const e of envs.splice(0)) await e.stop();
}

const machine = `${cpus()[0]?.model ?? '?'}, ${cpus().length} cores, ${(totalmem() / 2 ** 30).toFixed(0)} GiB, ${platform()} ${release()}, Node ${process.version}`;
const head = `Measured ${new Date().toISOString()} on ${machine}; one-minute load ${load.toFixed(2)} at the start, ${loadavg()[0].toFixed(2)} at the end; ${((Date.now() - t0) / 60000).toFixed(1)} min${SMOKE ? '; BENCH=smoke, sizes cut: not figures to quote' : ''}. Nodes: --sync 250 but where a row says, the plan lifted.`;
mkdirSync(join(ROOT, 'data'), { recursive: true });
writeFileSync(join(ROOT, 'data/bench.json'), JSON.stringify({ head, machine, smoke: SMOKE, results }, null, 1));
writeFileSync(join(ROOT, 'data/bench.md'), `${head}\n\n| Row | Measured | Conditions |\n| --- | --- | --- |\n${rows.map((r) => `| ${r.join(' | ')} |`).join('\n')}\n`);
console.log(`\nwrote data/bench.json and data/bench.md`);
process.exit(0);
