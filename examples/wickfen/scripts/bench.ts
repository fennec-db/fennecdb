// `npm run bench`: Wickfen's measurements, M1-M14 of its design -- M9, the
// page's connection budget, in Chrome (scripts/budget.ts, CHROME_PATH). Each
// runs over a cluster of its own -- three west nodes and router W, e1 and
// router E in east -- reached as the app reaches it, through the routers,
// under `--sync 250` and then `--sync always`. Writes
// bench-results/<time>.json and .md, the one-minute load average beside
// each table.
//
//   WICKFEN_BENCH_SIZE=smoke   a minute or two, to prove the script works (one --sync)
//   WICKFEN_BENCH_SYNC=250     one --sync alone
//   WICKFEN_BENCH_ONLY=M3,M11  those measurements alone (M4 and M5 run together)
//
// The clients are bounded: the spectators' polls go through a keep-alive
// pool of 256 sockets, every other load is a fixed number of requests in
// flight, so a run never opens a socket a request (an unbounded loopback
// load exhausts the ephemeral ports). The full run wants a quiet machine.
//
// Every timed client sends through `node:http` (`httpFetch`), not the
// runtime's `fetch`: on macOS, Node 26.7's `fetch` held a request on a
// keep-alive connection idle half a second to four seconds until about four
// seconds after the one before it -- a read after a 1 s pause took 3 s --
// where Python's http.client against the same server, and Node 22's `fetch`
// on Linux, took a millisecond. A measurement that pauses (M12's orders
// sent near the bell) read the client's wait, not the server's.
import { mkdirSync, statSync, writeFileSync } from 'node:fs';
import { Agent, request } from 'node:http';
import { Readable } from 'node:stream';
import { execFileSync } from 'node:child_process';
import { loadavg } from 'node:os';
import { join } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';
import { Fennec, sync, type FennecSync } from '@fennecdb/web';
import { connect } from '@fennecdb/web/client';
import { wasmModule } from '../src/app.ts';
import { Bellhouse, type BellEvent } from '../src/bell.ts';
import { MATCH_SCHEMA } from '../src/cluster.ts';
import { churned, Gate, LIVE_QUERY, MATCH_QUOTA, type Failed } from '../src/gate.ts';
import { moves } from '../src/model.ts';
import { neighbours } from '../src/maps.ts';
import { chromeAt, m9 } from './budget.ts';
import { harness, ROUTER, type Harness, type MadeTest } from '../test/harness.ts';

const SMOKE = process.env.WICKFEN_BENCH_SIZE === 'smoke';
const size = <T>(smoke: T, full: T): T => (SMOKE ? smoke : full);
const SYNCS = process.env.WICKFEN_BENCH_SYNC ? [process.env.WICKFEN_BENCH_SYNC] : size(['250'], ['250', 'always']);
const OUT = fileURLToPath(new URL('../bench-results/', import.meta.url));
const IDS = ['M1', 'M2', 'M3', 'M4', 'M5', 'M6', 'M7', 'M8', 'M9', 'M10', 'M11', 'M12', 'M13', 'M14'];
const ONLY = process.env.WICKFEN_BENCH_ONLY?.split(',').map((s) => s.trim().toUpperCase()).filter(Boolean);
for (const id of ONLY ?? []) if (!IDS.includes(id)) throw new Error(`WICKFEN_BENCH_ONLY: no measurement ${id} (${IDS.join(', ')})`);
const want = (...ids: string[]) => !ONLY || ids.some((id) => ONLY.includes(id));
// M9's Chrome, found before anything runs (scripts/budget.ts).
const CHROME = want('M9') ? chromeAt() : '';

type Row = Record<string, string | number>;
interface Table {
  id: string;
  title: string;
  rows: Row[];
  load: number;
  note?: string;
}
const tables: Table[] = [];
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const ms = (x: number) => Math.round(x * 100) / 100;

function pct(xs: number[], p: number): number {
  if (!xs.length) return NaN;
  const s = [...xs].sort((a, b) => a - b);
  return ms(s[Math.min(s.length - 1, Math.floor((p / 100) * s.length))]);
}
const stats = (xs: number[]) => ({ n: xs.length, p50: pct(xs, 50), p99: pct(xs, 99), max: ms(Math.max(...xs)) });

function table(id: string, title: string, rows: Row[], note?: string) {
  // A row that measured nothing is a failed run, never a result: the full
  // run of 16 December printed M3's rows at 500 and 1 000 streams with n=0.
  const empty = rows.find((r) => r.n === 0);
  if (empty) throw new Error(`${id}: the row ${JSON.stringify(empty)} measured nothing`);
  const t = { id, title, rows, load: Math.round(loadavg()[0] * 100) / 100, note };
  tables.push(t);
  console.log(`${id} ${title}`);
  for (const r of rows) console.log('   ', JSON.stringify(r));
}

/** A live stream of `collection` of tenant `t`, read and kept: each event's arrival and its `seq`. */
function stream(base: string, t: string, collection: string, token: string) {
  const ctl = new AbortController();
  const events: { at: number; name: string; seq?: number }[] = [];
  const ready = (async () => {
    const res = await streamFetch(`${base}/t/${t}/${collection}/changes`, { headers: { authorization: `Bearer ${token}`, accept: 'text/event-stream' }, signal: ctl.signal });
    if (!res.ok) throw new Error(`stream ${t}/${collection}: ${res.status}`);
    const reader = res.body!.getReader();
    const dec = new TextDecoder();
    let buf = '';
    void (async () => {
      try {
        for (;;) {
          const { done, value } = await reader.read();
          if (done) return;
          buf += dec.decode(value, { stream: true });
          for (let i; (i = buf.indexOf('\n\n')) >= 0; buf = buf.slice(i + 2)) {
            const block = buf.slice(0, i);
            const name = /^event: ?(.*)$/m.exec(block)?.[1] ?? 'message';
            const data = /^data: ?(.*)$/m.exec(block)?.[1];
            let seq: number | undefined;
            try {
              seq = data ? (JSON.parse(data) as { seq?: number }).seq : undefined;
            } catch {
              seq = undefined;
            }
            events.push({ at: performance.now(), name, seq });
          }
        }
      } catch {
        // closed
      }
    })();
  })();
  return { events, ready, close: () => ctl.abort() };
}

/** A POST through a bounded keep-alive pool: its time, status and the headers asked for. */
const pool = new Agent({ keepAlive: true, maxSockets: 256 });
function post(url: string, headers: Record<string, string>, body: string): Promise<{ status: number; ms: number; seq: number }> {
  const u = new URL(url);
  const t0 = performance.now();
  return new Promise((resolve, reject) => {
    const req = request(
      { host: u.hostname, port: u.port, path: u.pathname, method: 'POST', agent: pool, headers: { 'content-type': 'application/json', ...headers } },
      (res) => {
        res.resume();
        res.on('end', () => resolve({ status: res.statusCode ?? 0, ms: performance.now() - t0, seq: Number(res.headers['fennec-seq'] ?? NaN) }));
      },
    );
    req.on('error', reject);
    req.end(body);
  });
}

/** `fetch` over `node:http`'s keep-alive pool, its body streamed: the timed clients' (see above). */
const keep = new Agent({ keepAlive: true, maxSockets: 512 });
/** `fetch` through `node:http` and `agent`. */
const viaAgent = (agent: Agent) => ((input: string | URL, init: RequestInit = {}) =>
  new Promise<Response>((resolve, reject) => {
    const u = new URL(String(input));
    const headers: Record<string, string> = {};
    new Headers(init.headers).forEach((v, k) => (headers[k] = v));
    const req = request({ host: u.hostname, port: u.port, path: u.pathname + u.search, method: init.method ?? 'GET', headers, agent }, (res) => {
      const h = new Headers();
      for (const [k, v] of Object.entries(res.headers)) if (v !== undefined) h.set(k, Array.isArray(v) ? v.join(', ') : v);
      const status = res.statusCode ?? 502;
      const body = status === 204 || status === 304 ? null : (Readable.toWeb(res) as ReadableStream);
      resolve(new Response(body, { status, headers: h }));
    });
    req.on('error', reject);
    init.signal?.addEventListener('abort', () => req.destroy(init.signal!.reason as Error), { once: true });
    req.end(init.body === undefined || init.body === null ? undefined : String(init.body));
  })) as typeof fetch;
const httpFetch = viaAgent(keep);
// A stream holds a socket of its own, ended with it. Through the runtime's
// `fetch`, each stream closed had a new connection dialled to router W in
// its place, idle four seconds: closing M3's 1 008 streams took the router
// from 1 015 threads to 2 023, and macOS gives a process 2 048
// (`kern.num_taskthreads`), so the next measurement's requests were
// answered 503, no thread for the connection.
const streamFetch = viaAgent(new Agent({ keepAlive: false }));

/** Open connections of router W, then of each node in `names`, from their `/_metrics`. */
async function connections(h: Harness, names: string[]): Promise<number[]> {
  const gauge = async (url: string, token: string, metric: string) => {
    const text = await (await httpFetch(`${url}/_metrics`, { headers: { authorization: `Bearer ${token}` } })).text();
    const v = new RegExp(`^${metric} (\\d+)$`, 'm').exec(text)?.[1];
    if (v === undefined) throw new Error(`${url}/_metrics has no ${metric}`);
    return Number(v);
  };
  return [
    await gauge(h.router, ROUTER, 'fennec_router_connections'),
    ...(await Promise.all(names.map((n) => gauge(h.cluster.url(n), h.cluster.adminToken(n), 'fennec_connections')))),
  ];
}

/**
 * Closes `ss` and waits until router W and the nodes `names` have let them
 * go, to no more than `before` and the few the clients' pools keep alive.
 * Each held a thread in the router and in its node, and a closed stream's
 * may go only once a keep-alive (`--http-keepalive`, 20 s) finds its client
 * gone: of 1 008 closed through the runtime's `fetch`, router W let the last
 * go about 20 s later and w1 about 60 s. A measurement started before then
 * runs beside them -- M10's 786 with M11's 1 600 are more threads than
 * macOS gives router W.
 */
async function release(h: Harness, ss: { close(): void }[], names: string[], before: number[]) {
  for (const s of ss) s.close();
  const slack = 16;
  let now = await connections(h, names);
  for (const t0 = performance.now(); now.some((c, i) => c > before[i] + slack); now = await connections(h, names)) {
    if (performance.now() - t0 > 120_000) {
      const held = ['router W', ...names].map((n, i) => `${n} ${now[i]} connections (${before[i]} before)`).join(', ');
      throw new Error(`${ss.length} streams closed 120 s ago are held still: ${held}`);
    }
    await sleep(500);
  }
}

/** Closes `agent`'s idle keep-alive sockets: each holds a thread in its router until then. */
function closeIdle(agent: Agent) {
  for (const list of Object.values(agent.freeSockets)) for (const s of list ?? []) s.destroy();
}

/** A timed client on tenant `t`, through router W unless given. */
const as = (h: Harness, t: string, token: string, base = h.router) => connect(`${base}/t/${t}`, { token, retry: false, fetch: httpFetch });

/** Seconds of CPU and the RSS (KiB) and threads of node `name`'s process. */
function proc(h: Harness, name: string): { cpu: number; rssKiB: number; threads: number } {
  const pid = String(h.cluster.pid(name));
  const [time, rss] = execFileSync('ps', ['-o', 'time=,rss=', '-p', pid]).toString().trim().split(/\s+/);
  const parts = time.split(/[:.-]/).map(Number);
  const cpu = time.includes('-') ? NaN : parts.length === 3 ? parts[0] * 60 + parts[1] + parts[2] / 100 : parts[0] * 3600 + parts[1] * 60 + parts[2];
  let threads = NaN;
  try {
    threads = process.platform === 'linux'
      ? Number(/Threads:\s+(\d+)/.exec(execFileSync('cat', [`/proc/${pid}/status`]).toString())![1])
      : execFileSync('ps', ['-M', '-p', pid]).toString().trim().split('\n').length - 1;
  } catch {
    // unknown
  }
  return { cpu, rssKiB: Number(rss), threads };
}

/** A match in play from round 1, its round an hour long: rung by hand. */
async function live(h: Harness, o: { mode?: 'duel' | 'fen'; node?: string } = {}): Promise<MadeTest> {
  const m = await h.match({ mode: o.mode, len: 3_600_000, gatherMs: 0, node: o.node });
  await h.op(m.name).run("set match {phase: 'play', round: 1, ends_at: now() + 3600000} where phase = 'gather'");
  return m;
}

/** The next round by hand: the operator's `set` wakes `ring`, as a bell's does. */
const nextRound = (h: Harness, m: MadeTest) => h.op(m.name).run("set match {round: round + 1, ends_at: now() + 3600000} where phase = 'play'");

/** A page's four streams for each keeper of `m`. */
function pageStreams(h: Harness, m: MadeTest, base = h.router) {
  return m.keepers.flatMap((k) =>
    ['match', 'board', 'keepers', 'orders'].map((c) => stream(base, m.name, c, h.cluster.tokens.keeper(k, k, m.name, 3600))),
  );
}

/** A legal order of keeper `k` in `m`, read from the operator's board. */
async function legal(h: Harness, m: MadeTest, k: string): Promise<{ src: number; dst: number } | null> {
  const board = (await h.op(m.name).rows('get board select hex, q, r, state, owner')) as { hex: number; q: number; r: number; state: 'open'; owner: string }[];
  const at = new Map(board.map((c) => [`${c.q},${c.r}`, c]));
  const byHex = new Map(board.map((c) => [c.hex, c]));
  const linked = (a: number, b: number) => neighbours(byHex.get(a)!.q, byHex.get(a)!.r).some(([q, r]) => at.get(`${q},${r}`)?.hex === b);
  const all = moves(board, linked, k);
  return all.length ? all[Math.floor(Math.random() * all.length)] : null;
}

/** Orders by keeper k1 over HTTP, a round each: their answers' times. */
async function orderTimes(h: Harness, m: MadeTest, n: number): Promise<number[]> {
  const k = m.keepers[0];
  const db = as(h, m.name, h.cluster.tokens.keeper(k, k, m.name, 3600));
  const out: number[] = [];
  for (let i = 0; i < n; i++) {
    const [{ round }] = (await h.op(m.name).rows('get match select round')) as { round: number }[];
    const mv = await legal(h, m, k);
    if (!mv) break;
    const t0 = performance.now();
    await db.run('insert orders {key: $1, keeper: $2, round: $3, src: $4, dst: $5}', [crypto.randomUUID(), k, round, mv.src, mv.dst]);
    out.push(performance.now() - t0);
    await nextRound(h, m);
  }
  return out;
}

async function bench(syncMode: string) {
  const h = await harness({ nodes: 3, east: true, sync: syncMode });
  const wasm = await wasmModule();
  const tag = (s: string) => `${s} (--sync ${syncMode})`;
  try {
    // M13 first: Live now's query across tenants, with tenants made and
    // deleted at the gate's rate. Run after the rest, it found the 213 `m-*`
    // tenants they left, and its rows at 10 and 100 were rows at 213 (the run
    // of 16 December). Its own are deleted again, so none of them runs beside
    // the measurements after it.
    if (want('M13')) {
      const rows: Row[] = [];
      const mine: string[] = [];
      let have = (await (await h.cluster.shard('GET', '/_shard/tenants')).json() as { name: string }[]).filter((t) => t.name.startsWith('m-')).length;
      for (const N of size([10, 30], [10, 100, 500])) {
        while (have < N) {
          mine.push((await live(h)).name);
          have++;
        }
        for (const churn of [false, true]) {
          let stop = false;
          const churner = churn
            ? (async () => {
                while (!stop) {
                  const m = await h.match();
                  await h.cluster.shard('DELETE', `/_shard/tenants/${m.name}`).then((r) => r.body?.cancel());
                }
              })()
            : Promise.resolve();
          const t: number[] = [];
          let partial = 0;
          let other = 0;
          for (let i = 0; i < size(30, 300); i++) {
            const t0 = performance.now();
            const res = await h.cluster.shard('POST', '/_shard/query', LIVE_QUERY);
            const body = (await res.json()) as { failed?: Failed[] };
            t.push(performance.now() - t0);
            if (body.failed?.length) partial++;
            if (body.failed?.some((f) => !churned(f))) other++;
          }
          stop = true;
          await churner;
          rows.push({ tenants: have, churn: churn ? 'yes' : 'no', ...stats(t), 'partial share': ms(partial / t.length), 'other failures share': ms(other / t.length) });
        }
      }
      table('M13', tag('Live now: /_shard/query over m-* merged top 20, ms [docs: 1.35-1.39 over 100 tenants]'), rows,
        "Q16's criterion: fall back to the bellhouse writing the lobby only if 'other failures share' passes 0.01.");
      for (const t of mine) await h.cluster.shard('DELETE', `/_shard/tenants/${t}`).then((r) => r.body?.cancel());
    }

    // M14 next: its tenants wait for their schedule's slot while the rest runs.
    // Half of them have a bell a minute late, which `abandon`'s next run
    // ends: its write wakes `ring`, whose `rounds.at` is the run's moment on
    // the server's clock. The other half it finds nothing in, and writes
    // nothing: their change counter stays.
    const m14 = !want('M14') ? [] : await Promise.all(Array.from({ length: size(10, 50) }, () => live(h, { node: 'w3' })));
    const m14seq = new Map<string, number>();
    for (const [i, m] of m14.entries()) {
      if (i % 2 === 0) await h.op(m.name).run("set match {ends_at: now() - 120000} where phase = 'play'");
      else m14seq.set(m.name, (await h.op(m.name).batch([['get match select round', []]] as never)).seq!);
    }
    const m14at = Date.now();

    // M1: an order through a replica -- the local apply, then the server's answer -- beside L live matches.
    if (want('M1')) {
      const rows: Row[] = [];
      const bg: ReturnType<typeof stream>[] = [];
      let made = 0;
      for (const L of size([1, 5], [1, 10, 50, 100])) {
        while (made < L - 1) {
          bg.push(...pageStreams(h, await live(h)));
          made++;
        }
        await Promise.all(bg.map((s) => s.ready));
        const local: number[] = [];
        const answer: number[] = [];
        for (let rep = 0; local.length < size(30, 200) && rep < 20; rep++) {
          const m = await live(h);
          const k = m.keepers[0];
          const db: FennecSync = await sync({
            url: `${h.router}/t/${m.name}`,
            token: h.cluster.tokens.keeper(k, k, m.name, 3600),
            local: await Fennec.open(wasm),
            fetch: httpFetch,
            leader: false,
            shapes: [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }],
          });
          await db.ready();
          for (let i = 0; i < 40 && local.length < size(30, 200); i++) {
            const [{ round }] = (await h.op(m.name).rows('get match select round')) as { round: number }[];
            const mv = await legal(h, m, k);
            if (!mv) break;
            const t0 = performance.now();
            const p = db.from('orders').insertNew({ keeper: k, round, src: mv.src, dst: mv.dst });
            local.push(performance.now() - t0);
            await p;
            answer.push(performance.now() - t0);
            await nextRound(h, m);
            // The replica holds the next round before it orders in it.
            for (let w = 0; w < 200; w++) {
              const [r] = (await db.local.rows('get match select round')) as { round: number }[];
              if (r?.round === round + 1) break;
              await sleep(5);
            }
          }
          db.close();
        }
        rows.push({ live: L, 'local apply p50 ms': pct(local, 50), 'local p99': pct(local, 99), 'answer p50 ms': pct(answer, 50), 'answer p99': pct(answer, 99), n: answer.length });
      }
      for (const s of bg) s.close();
      table('M1', tag('What an order costs a keeper: the local apply and the server answer, beside L live matches (16 streams each)'), rows);
    }

    // M2: an order against its own match's streams.
    if (want('M2')) {
      const rows: Row[] = [];
      for (const S of size([8, 16], [8, 16, 32, 48])) {
        const m = await live(h, { mode: 'fen' });
        await h.cluster.shard('PUT', `/_shard/tenants/${m.name}/quota`, { ...MATCH_QUOTA, streams: 64 }).then((r) => r.body?.cancel());
        const ss = Array.from({ length: S }, (_, i) => stream(h.router, m.name, ['match', 'board', 'keepers', 'orders'][i % 4], h.cluster.tokens.keeper(m.keepers[i % 4], 'k', m.name, 3600)));
        await Promise.all(ss.map((s) => s.ready));
        const t = await orderTimes(h, m, size(30, 200));
        rows.push({ streams: S, ...stats(t) });
        for (const s of ss) s.close();
      }
      table('M2', tag('An order (insert + kindle) against its own match\'s streams, ms [docs: 0.26 with none, 0.94 with 60, 3.1 with 500]'), rows);
    }

    // M3: whether tenants stay apart: a quiet match's order while others on its node hold streams.
    // Each stream is a connection and a thread on w1 (`--max-connections
    // 4096`) and on router W (`--max-connections 8192`), and macOS holds a
    // process to 2 048 threads: at 1 000 others each holds about 1 024.
    // A duel's board runs out of legal orders (after 52 in the full run of
    // 16 December, which left its later rows empty), so a row takes its
    // count from as many fresh quiet matches on w1 as it needs.
    if (want('M3')) {
      const rows: Row[] = [];
      const quietTimes = async (n: number) => {
        const t: number[] = [];
        while (t.length < n) {
          const got = await orderTimes(h, await live(h, { node: 'w1' }), n - t.length);
          if (!got.length) throw new Error('M3: a fresh quiet match on w1 had no legal order');
          t.push(...got);
        }
        return t;
      };
      const before = await connections(h, ['w1']);
      const held: ReturnType<typeof stream>[] = [];
      for (const N of size([0, 64], [0, 500, 1000])) {
        while (held.length < N) {
          const m = await live(h, { node: 'w1', mode: 'fen' });
          held.push(...pageStreams(h, m));
        }
        await Promise.all(held.map((s) => s.ready));
        const t = await quietTimes(size(20, 100));
        rows.push({ 'other streams on the node': held.length, ...stats(t) });
      }
      await release(h, held, ['w1'], before);
      table('M3', tag("A quiet match's order while other tenants on its node hold streams, ms (expected flat)"), rows);
    }

    // M4 and M5: how punctual the bell is, and what a round costs. A ring's
    // lateness is read off the server's own clock: `ring` stamps each round
    // it resolves (`rounds.at`, now() in the bell's block), and the round
    // it ended was due `len` after the ring before it.
    if (want('M4', 'M5')) {
      const rows: Row[] = [];
      const rungIn: string[] = [];
      for (const holders of [1, 2]) {
        for (const N of size([5], [10, 50, 100])) {
          const made = await Promise.all(Array.from({ length: N }, () => h.match({ len: 1000, last: size(5, 20), gatherMs: 500, listed: true })));
          const names = new Set(made.map((m) => m.name));
          const events: BellEvent[] = [];
          let wake = () => {};
          const bells = Array.from({ length: holders }, (_, i) => new Bellhouse({ router: h.router, tokens: h.cluster.tokens, name: `b${i}`, wait: 3000, onEvent: (e) => (events.push(e), wake()) }));
          for (const b of bells) b.start();
          await new Promise<void>((r) => {
            wake = () => names.size && [...names].every((n) => events.some((e) => e.match === n && e.kind === 'done')) && r();
          });
          await Promise.all(bells.map((b) => b.stop()));
          const late: number[] = [];
          for (const m of made) {
            const at = ((await h.op(m.name).rows('get rounds select at order n')) as { at: string }[]).map((r) => Date.parse(r.at));
            for (let i = 1; i < at.length; i++) late.push(at[i] - at[i - 1] - m.len);
          }
          // And as the holder heard it: its answer's arrival past the moment the ring before it set.
          const heard = events.filter((e) => e.kind === 'rang' && names.has(e.match) && e.holder === 'b0' && holders === 1).map((e) => e.at - e.passed!);
          rows.push({ holders, matches: N, ...stats(late), ...(heard.length ? { 'answer arrival p50 ms': pct(heard, 50), 'arrival p99': pct(heard, 99) } : {}) });
          rungIn.push(made[0].name);
        }
      }
      table('M4', tag("How punctual the bell is: each ring's lateness past its round's end on the server's clock, ms (rounds of 1 s)"), rows);
      const ring: Row[] = [];
      for (const t of rungIn) {
        const res = await fetch(`${h.router}/t/${t}/_stats/statements`, { headers: { authorization: `Bearer ${h.cluster.opts.operatorToken}` } });
        const body = (await res.json()) as unknown;
        const list = (Array.isArray(body) ? body : ((body as { statements?: unknown[] }).statements ?? [])) as Record<string, unknown>[];
        for (const x of list.filter((y) => /ring|set match|call bell/.test(JSON.stringify(y))).slice(0, 4)) {
          ring.push(Object.fromEntries(Object.entries(x).filter(([, v]) => typeof v !== 'object').map(([k, v]) => [k, typeof v === 'string' ? v.slice(0, 60) : (v as number)])));
        }
      }
      table('M5', tag('What a round costs: the bell and its binding `ring` in a match tenant\'s /_stats/statements'), ring);
    }

    // M6: what a match costs to make, seed and delete; the directory after many.
    if (want('M6')) {
      const N = size(20, 10_000);
      const put: number[] = [];
      const seedT: number[] = [];
      const del: number[] = [];
      const fen = (await h.match()).fen;
      for (let i = 0; i < N; i++) {
        const name = `m-${(0xb0000000000 + i).toString(16).padStart(12, '0')}`;
        let t0 = performance.now();
        const r = await h.cluster.shard('PUT', `/_shard/tenants/${name}`, { schema: MATCH_SCHEMA, quota: MATCH_QUOTA, region: 'west' });
        await r.body?.cancel();
        put.push(performance.now() - t0);
        if (i < 200) {
          t0 = performance.now();
          const { seedStatements } = await import('../src/gate.ts');
          await connect(`${h.router}/t/${name}`, { token: h.cluster.tokens.seed(name) }).batch(
            seedStatements(fen, { mode: 'duel', len: 4000, last: 16, gatherMs: 8000 }, [{ sub: 'a', name: 'A' }, { sub: 'b', name: 'B' }]) as never,
          );
          seedT.push(performance.now() - t0);
        }
        t0 = performance.now();
        await h.cluster.shard('DELETE', `/_shard/tenants/${name}`).then((x) => x.body?.cancel());
        del.push(performance.now() - t0);
      }
      const dirBytes = statSync(join(h.cluster.opts.dir, 'shard.fennec')).size;
      table('M6', tag(`What a match costs: ${N} made with their schema, seeded and deleted, ms`), [
        { step: 'PUT /_shard/tenants/m-<id> with its schema', ...stats(put) },
        { step: 'the seed /batch (a duel, 61 hexes)', ...stats(seedT) },
        { step: 'DELETE', ...stats(del) },
        { step: `router directory after ${N}`, n: N, p50: dirBytes, p99: dirBytes, max: dirBytes },
      ]);
    }

    // M7: matchmaking: the fourth `queue` call to all four held joins answered.
    if (want('M7')) {
      const gate = new Gate({ router: h.router, routerToken: ROUTER, tokens: h.cluster.tokens, schema: MATCH_SCHEMA, liveEvery: 0, wait: 5000 });
      await gate.start();
      const t: number[] = [];
      for (let i = 0; i < size(5, 50); i++) {
        const players = Array.from({ length: 4 }, (_, j) => ({ sub: `p-${i}-${j}-${Date.now()}`, name: `P${j}` }));
        const lobby = players.map((p) => as(h, 'lobby', h.cluster.tokens.player(p.sub, p.name)));
        const joins: Promise<number>[] = [];
        for (const [j, db] of lobby.entries()) {
          await db.call('queue', { mode: 'fen' });
          if (j === 3) break;
        }
        const t0 = performance.now();
        for (const [j, db] of lobby.entries()) {
          joins.push((async () => {
            for (;;) {
              const r = await db.run("set tickets {state: 'joined'} where player = $1 and state = 'ready' returning match", [players[j].sub], { wait: 10_000 });
              if ((r.rows as unknown[]).length) return performance.now();
            }
          })());
        }
        const done = await Promise.all(joins);
        t.push(Math.max(...done) - t0);
      }
      await gate.stop();
      table('M7', tag('Matchmaking: from the fourth `queue` answered to all four held joins answered, ms'), [stats(t)]);
    }

    // M8: what spectators cost, at home and abroad. A spectator is a person
    // with a subject of their own, as `/spectate` mints one (src/server.ts),
    // so `--request-rate` (1 000 a second a subject, the default) holds each
    // to their own two reads a second. The run of 16 December gave all of
    // them one subject, and its keeper's client read home's position before
    // each of their reads, two a second a spectator: from 500 on, past 1 000
    // a second, answered 429. Each row takes
    // a fresh fen match, since one keeper's legal orders run out after 78
    // (M2) and the rows ask 50 each.
    if (want('M8')) {
      const rows: Row[] = [];
      const runs: ['none' | 'home' | 'abroad', number][] = [['none', 0]];
      for (const where of ['home', 'abroad'] as const) for (const S of size([20], [100, 500, 1000])) runs.push([where, S]);
      for (const [where, S] of runs) {
        const m = await live(h, { mode: 'fen' });
        if (where === 'abroad') await h.cluster.placeEast(m.name);
        const base = where === 'abroad' ? h.cluster.eastUrl : h.router;
        const toks = Array.from({ length: S }, (_, i) => h.cluster.tokens.spectator(`v-${i}`, m.name));
        // Abroad, each reads home's position first, under their own subject.
        const home = toks.map((t) => as(h, m.name, t));
        const lat: number[] = [];
        const lag: number[] = [];
        const refused = new Map<number, number>();
        let stop = false;
        const e1 = proc(h, 'e1');
        const t0 = performance.now();
        const polls = toks.map(async (tok, i) => {
          await sleep((500 * i) / S);
          while (!stop) {
            const next = performance.now() + 500;
            const homeSeq = where === 'abroad' ? (await home[i].batch([['get match select round', []]] as never)).seq : null;
            const r = await post(`${base}/t/${m.name}/query`, { authorization: `Bearer ${tok}`, ...(where === 'abroad' ? { 'fennec-read': 'replica' } : {}) }, JSON.stringify({ query: 'get board select hex, state, owner' }));
            if (r.status !== 200) refused.set(r.status, (refused.get(r.status) ?? 0) + 1);
            else {
              lat.push(r.ms);
              if (homeSeq != null && Number.isFinite(r.seq)) lag.push(homeSeq - r.seq);
            }
            await sleep(Math.max(0, next - performance.now()));
          }
        });
        // Orders go on while they poll.
        const orders = await orderTimes(h, m, size(10, 50));
        if (!orders.length) throw new Error(`M8: a fresh fen match had no legal order (${where}, ${S})`);
        if (S) await sleep(size(3000, 30_000));
        stop = true;
        await Promise.all(polls);
        const secs = (performance.now() - t0) / 1000;
        const e1b = proc(h, 'e1');
        if (refused.size) console.log(`    M8 ${where} ${S}: refused ${JSON.stringify(Object.fromEntries(refused))}`);
        rows.push({
          where,
          spectators: S,
          ...(S ? { n: lat.length, 'reads/s': Math.round(lat.length / secs), 'read p50 ms': pct(lat, 50), 'read p99': pct(lat, 99), refused: [...refused.values()].reduce((a, b) => a + b, 0) } : {}),
          orders: orders.length,
          'order p50 ms': pct(orders, 50),
          ...(where === 'abroad' ? { 'lag p50 (changes)': pct(lag, 50), 'lag p99': pct(lag, 99), 'lag n': lag.length, 'e1 cpu s/s': ms((e1b.cpu - e1.cpu) / secs) } : {}),
        });
      }
      // Their idle keep-alive sockets hold router W's threads, which M11's
      // 1 600 streams need.
      closeIdle(pool);
      closeIdle(keep);
      table('M8', tag('What spectators cost: each their own subject, polling the board every 500 ms, at home through router W and abroad through router E; n reads'), rows);
    }

    // M10: how far one block's events drift apart on two streams.
    if (want('M10')) {
      const rows: Row[] = [];
      const nodes = ['w1', 'w2', 'w3'];
      const before = await connections(h, nodes);
      for (const N of size([1, 5], [1, 50])) {
        const ms_ = await Promise.all(Array.from({ length: N }, () => live(h)));
        const tok = h.cluster.tokens.keeper(ms_[0].keepers[0], 'k', ms_[0].name, 3600);
        const sm = stream(h.router, ms_[0].name, 'match', tok);
        const sb = stream(h.router, ms_[0].name, 'board', tok);
        const others = ms_.slice(1).flatMap((m) => pageStreams(h, m));
        await Promise.all([sm.ready, sb.ready, ...others.map((s) => s.ready)]);
        const gaps: number[] = [];
        for (let i = 0; i < size(10, 50); i++) {
          await Promise.all(ms_.map((m) => h.op(m.name).run("set board {heat: 1, by: $1} where state = 'open' order hex limit 1", [m.keepers[0]])));
          await Promise.all(ms_.map((m) => nextRound(h, m)));
          await sleep(50);
        }
        await sleep(300);
        for (const e of sm.events.filter((x) => x.name === 'change')) {
          const b = sb.events.find((x) => x.name === 'change' && x.seq === e.seq);
          if (b) gaps.push(b.at - e.at);
        }
        // Waited for until let go: M11's 1 600 streams beside these 786 are
        // more threads than macOS gives router W.
        await release(h, [sm, sb, ...others], nodes, before);
        rows.push({ matches: N, 'gap (board − match) p50 ms': pct(gaps, 50), p99: pct(gaps, 99), n: gaps.length });
      }
      table('M10', tag("How far one bell's events drift apart: its `board` event's arrival minus its `match` event's, on two streams"), rows);
    }

    // M11: matches a node holds: threads, RSS, connections.
    if (want('M11')) {
      const rows: Row[] = [];
      closeIdle(keep);
      const before = await connections(h, ['w2']);
      const held: ReturnType<typeof stream>[] = [];
      let made = 0;
      for (const N of size([4], [25, 50, 100])) {
        while (made < N) {
          held.push(...pageStreams(h, await live(h, { node: 'w2', mode: 'fen' })));
          made++;
        }
        await Promise.all(held.map((s) => s.ready));
        const p = proc(h, 'w2');
        rows.push({ matches: N, streams: held.length, threads: p.threads, 'rss MiB': ms(p.rssKiB / 1024), 'connections held (of 4096)': held.length });
      }
      await release(h, held, ['w2'], before);
      table('M11', tag('Matches per node: four keepers, four streams each, on w2 [docs: a stream is a thread and 45-57 KB]'), rows);
    }

    // M12: the late-order window against the network's round trip.
    if (want('M12')) {
      const rows: Row[] = [];
      for (const rtt of size([0, 100], [0, 50, 100, 150, 200])) {
        const m = await h.match({ len: 1000, last: size(10, 60), gatherMs: 300, listed: true });
        const bell = new Bellhouse({ router: h.router, tokens: h.cluster.tokens, wait: 3000 });
        bell.start();
        const k = m.keepers[0];
        const db = as(h, m.name, h.cluster.tokens.keeper(k, k, m.name, 3600));
        let sent = 0;
        let late = 0;
        for (;;) {
          const [row] = (await h.op(m.name).rows('get match select phase, round, ends_at')) as { phase: string; round: number; ends_at: string }[];
          if (row.phase === 'over') break;
          if (row.phase !== 'play') {
            await sleep(50);
            continue;
          }
          const mv = await legal(h, m, k);
          // Sent in the round's last 100 ms, with half the round trip on the way there.
          await sleep(Math.max(0, Date.parse(row.ends_at) - Date.now() - 100 * Math.random()));
          await sleep(rtt / 2);
          if (mv) {
            sent++;
            try {
              await db.run('insert orders {key: $1, keeper: $2, round: $3, src: $4, dst: $5}', [crypto.randomUUID(), k, row.round, mv.src, mv.dst]);
            } catch (e) {
              if ((e as { reason?: string }).reason === 'the bell has rung') late++;
            }
          }
          for (let w = 0; w < 400; w++) {
            const [r2] = (await h.op(m.name).rows('get match select phase, round')) as { phase: string; round: number }[];
            if (r2.phase === 'over' || r2.round > row.round) break;
            await sleep(10);
          }
        }
        await bell.stop();
        rows.push({ 'rtt ms': rtt, 'sent in the last 100 ms': sent, "refused 'the bell has rung'": late, share: sent ? ms(late / sent) : 0 });
      }
      table('M12', tag("The late-order window: orders sent in a round's last 100 ms, refused at the bell, by round trip"), rows);
    }

    // M14: schedules in many tenants: `abandon`'s last run against its slot.
    if (want('M14')) {
      const wait = Math.max(0, m14at + 65_000 - Date.now());
      if (wait) await sleep(wait);
      const lag: number[] = [];
      let wrote = 0;
      for (const m of m14) {
        if (m14seq.has(m.name)) {
          if ((await h.op(m.name).batch([['get match select round', []]] as never)).seq !== m14seq.get(m.name)) wrote++;
          continue;
        }
        const [r] = (await h.op(m.name).rows('get rounds select at order n desc limit 1')) as { at: string }[];
        if (r) lag.push(Date.parse(r.at) % 60_000);
      }
      table('M14', tag(`Schedules in ${m14.length} match tenants on one node: \`abandon\`'s run past its minute, ms, where it ended a match; and the runs that found nothing`), [
        { tenants: m14.length, ...stats(lag), 'idle tenants written by their run': `${wrote} of ${m14seq.size}` },
      ]);
    }

    // M9: the page's connection budget, in Chrome. The browser's, not the
    // server's: under the first --sync alone.
    if (want('M9') && syncMode === SYNCS[0]) {
      table('M9', tag("The page's connection budget: an order's stall in Chrome (requestStart - startTime), ms, one match open or two in two tabs, over HTTP/1.1 and through an HTTP/2 front"), await m9(h, { smoke: SMOKE, chrome: CHROME }));
    }
  } finally {
    await h.stop();
  }
}

for (const s of SYNCS) await bench(s);
pool.destroy();
keep.destroy();
mkdirSync(OUT, { recursive: true });
const stamp = new Date().toISOString().replace(/[:.]/g, '-');
const file = join(OUT, `${stamp}${SMOKE ? '-smoke' : ''}`);
writeFileSync(`${file}.json`, JSON.stringify({ when: new Date().toISOString(), smoke: SMOKE, platform: process.platform, tables }, null, 2));
const md = tables
  .map((t) => {
    const cols = [...new Set(t.rows.flatMap((r) => Object.keys(r)))];
    return [
      `### ${t.id}: ${t.title}`,
      '',
      `Load average (1 min): ${t.load}${t.note ? `. ${t.note}` : ''}`,
      '',
      `| ${cols.join(' | ')} |`,
      `| ${cols.map(() => '---').join(' | ')} |`,
      ...t.rows.map((r) => `| ${cols.map((c) => String(r[c] ?? '')).join(' | ')} |`),
      '',
    ].join('\n');
  })
  .join('\n');
writeFileSync(`${file}.md`, md);
console.log(`written ${file}.json and ${file}.md`);
process.exit(0);
