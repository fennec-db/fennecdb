// What the tests share: a cluster of their own (two tenant nodes and the
// router over a new directory, every process on a port the system picks,
// found by its `listening on:` line), Rookery's server in this process,
// rooms, people with tokens, and browser replicas run in Node -- `sync()`
// on the package's fennec.wasm, `persist` over fake-indexeddb.
//
// Nothing here sleeps: `until` waits for a condition that must come true,
// bounded only so a failure ends; `Stream` hands over each event a scoped
// subscription is sent.
import 'fake-indexeddb/auto';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { type AddressInfo } from 'node:net';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { Fennec, sync, type FennecSync } from '@fennecdb/web';
import { Cluster } from '../src/cluster.ts';
import { config, type Config, type Quota } from '../src/config.ts';
import { Rooms } from '../src/rooms.ts';
import { startApp } from '../src/server.ts';
import { personToken, roomTenant, signJwt } from '../src/tokens.ts';

export { Fennec, sync, inc, expr, FennecError } from '@fennecdb/web';

const WEB = dirname(createRequire(import.meta.url).resolve('@fennecdb/web/client'));
export const WASM = readFileSync(join(WEB, 'fennec.wasm'));

export interface Env {
  cfg: Config;
  cluster: Cluster;
  rooms: Rooms;
  app: string;
  router: string;
  stop(): Promise<void>;
}

export interface StartOptions {
  nodeFlags?: string[];
  sync?: string;
  plan?: Partial<Quota>;
  lease?: number;
}

export async function start(o: StartOptions = {}): Promise<Env> {
  const dir = mkdtempSync(join(tmpdir(), 'rookery-test-'));
  const appServer = createServer();
  await new Promise<void>((r) => appServer.listen(0, '127.0.0.1', r));
  const origin = `http://127.0.0.1:${(appServer.address() as AddressInfo).port}`;
  const base = config({ dataDir: join(dir, 'app'), origin, shardToken: 'test-shard', operatorToken: 'test-operator' });
  const cluster = new Cluster({
    dir,
    lease: o.lease ?? 0,
    cors: origin,
    jwtSecret: base.jwtSecret,
    operatorToken: base.operatorToken,
    shardToken: base.shardToken,
    sync: o.sync,
    nodeFlags: o.nodeFlags,
  });
  await cluster.start();
  const cfg: Config = { ...base, routerUrl: cluster.routerUrl, publicRouterUrl: cluster.routerUrl, plan: { ...base.plan, ...o.plan } };
  const { rooms, server } = await startApp(cfg, appServer);
  return {
    cfg,
    cluster,
    rooms,
    app: origin,
    router: cluster.routerUrl,
    async stop() {
      server.closeAllConnections();
      await new Promise((r) => server.close(r));
      await cluster.stop();
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

export interface Answer {
  status: number;
  body: any;
  text: string;
  headers: Headers;
  seq: number;
}

export async function http(url: string, o: { method?: string; token?: string; body?: unknown; headers?: Record<string, string> } = {}): Promise<Answer> {
  const h: Record<string, string> = { ...o.headers };
  if (o.token) h.authorization = `Bearer ${o.token}`;
  let body: string | undefined;
  if (o.body !== undefined) {
    body = typeof o.body === 'string' ? o.body : JSON.stringify(o.body);
    h['content-type'] ??= 'application/json';
  }
  const res = await fetch(url, { method: o.method ?? (body === undefined ? 'GET' : 'POST'), headers: h, body, signal: AbortSignal.timeout(30_000) });
  const text = await res.text();
  let parsed: unknown = text;
  try {
    parsed = JSON.parse(text);
  } catch {
    // an error text
  }
  return { status: res.status, body: parsed, text, headers: res.headers, seq: Number(res.headers.get('fennec-seq')) || 0 };
}

/** A room on the test's cluster, and what a test sends it. */
export class Room {
  readonly tenant: string;
  readonly base: string;

  constructor(
    readonly env: Env,
    readonly slug: string,
  ) {
    this.tenant = roomTenant(slug);
    this.base = `${env.router}/t/${this.tenant}`;
  }

  tok(sub: string, extra: Record<string, unknown> = {}): string {
    if (!Object.keys(extra).length) return personToken(this.env.cfg.jwtSecret, this.slug, sub, sub);
    const now = Math.floor(Date.now() / 1000);
    return signJwt({ sub, tenant: this.tenant, role: 'person', name: sub, iat: now, exp: now + 600, ...extra }, this.env.cfg.jwtSecret);
  }

  q(token: string | undefined, query: string, params: unknown[] = [], headers: Record<string, string> = {}): Promise<Answer> {
    return http(`${this.base}/query`, { token, body: { query, params }, headers });
  }

  /** The operator: the nodes' own token, through the router. */
  op(query: string, params: unknown[] = []): Promise<Answer> {
    return this.q(this.env.cfg.operatorToken, query, params);
  }

  async rows(query: string, params: unknown[] = []): Promise<any[]> {
    const r = await this.op(query, params);
    if (r.status !== 200) throw new Error(`${query}: ${r.status} ${r.text}`);
    return r.body;
  }

  call(token: string, name: string, args: Record<string, unknown>, headers: Record<string, string> = {}): Promise<Answer> {
    return http(`${this.base}/_call/${name}`, { token, body: { params: args }, headers });
  }

  async seat(sub: string): Promise<void> {
    await this.env.rooms.seat(this.slug, sub, sub, '#888');
  }
}

export async function room(env: Env, slug = `room${Math.random().toString(36).slice(2, 8)}`): Promise<Room> {
  await env.rooms.create(slug, slug, 'test-code-123');
  return new Room(env, slug);
}

/** People and a board: `lead`, editors, a viewer and `out` (in the room, not on the board). */
export async function board(r: Room, key = 'b1', o: { editors?: string[]; viewer?: string | null; lead?: string } = {}): Promise<void> {
  const lead = o.lead ?? 'lead';
  const editors = o.editors ?? ['ed1', 'ed2'];
  const viewer = o.viewer === undefined ? 'view' : o.viewer;
  for (const sub of [lead, ...editors, viewer, 'out']) if (sub) await r.seat(sub);
  const nb = await r.call(r.tok(lead), 'new_board', { key, title: 'Q3 retro' });
  if (nb.status !== 200) throw new Error(`new_board: ${nb.status} ${nb.text}`);
  for (const [m, role] of [...editors.map((e) => [e, 'editor']), ...(viewer ? [[viewer, 'viewer']] : [])]) {
    const a = await r.call(r.tok(lead), 'add_member', { board: key, member: m, role });
    if (a.status !== 200) throw new Error(`add_member ${m}: ${a.status} ${a.text}`);
  }
}

let n = 0;
/** An item as the page writes it: every stamp set, so no binding compares a null. */
export function item(me: string, b: string, kind: string, extra: Record<string, unknown> = {}): Record<string, any> {
  n++;
  const key = `${me}.${n}.${Math.random().toString(36).slice(2, 8)}`;
  return {
    key, board: b, kind, parent: null, target: null, x: 10 * n, y: 20, w: 160, h: 100, z: n,
    body: kind === 'card' ? `card ${n} by ${me}` : null, color: '#f5d76e', author: me, hidden: false, plus: 0,
    pos_op: `${me}.${n}.p`, pos_by: me, text_op: `${me}.${n}.t`, text_by: me, gone_op: `${me}.${n}.g`, gone_by: me, gone_at: null,
    made: new Date().toISOString(), ...extra,
  };
}

export interface Replica {
  db: FennecSync<any>;
  refused: any[];
  errors: unknown[];
  sub: string;
}

type Lock = { name: string; mode: 'exclusive' } | null;

/**
 * Exclusive locks as the Web Locks API grants them -- `ifAvailable` answers
 * `fn(null)` where the lock is held, a `signal` ends a wait, the lock is
 * held until `fn`'s promise settles -- for a Node without `navigator.locks`
 * (22, which CI runs). A page has one: a replica stores its `persist` key
 * holding the key's lock, and `close()` lets go of it once its last persist
 * settled, so the replica reopened under the key reads what it stored. With
 * no lock manager the reopened replica claims the store at once and the
 * closed one's persist still out stores nothing: under load test 17's ten
 * offline drafts were not in the store, `pushed()` had nothing to send, and
 * no 401 asked for a token.
 */
class Locks {
  #held = new Set<string>();
  #waiting = new Map<string, (() => void)[]>();

  async request<T>(name: string, opts: { ifAvailable?: boolean; signal?: AbortSignal }, fn: (lock: Lock) => T | Promise<T>): Promise<T> {
    opts.signal?.throwIfAborted();
    if (!this.#held.has(name)) this.#held.add(name);
    else if (opts.ifAvailable) return fn(null);
    else await this.#wait(name, opts.signal);
    try {
      return await fn({ name, mode: 'exclusive' });
    } finally {
      // Handed to the next in line, held all along, or let go.
      const next = this.#waiting.get(name)?.shift();
      if (next) next();
      else this.#held.delete(name);
    }
  }

  #wait(name: string, signal?: AbortSignal): Promise<void> {
    return new Promise((granted, aborted) => {
      const line = this.#waiting.get(name) ?? [];
      this.#waiting.set(name, line);
      const abort = () => {
        line.splice(line.indexOf(grant), 1);
        aborted(signal?.reason);
      };
      const grant = () => {
        signal?.removeEventListener('abort', abort);
        granted();
      };
      line.push(grant);
      signal?.addEventListener('abort', abort, { once: true });
    });
  }
}

/** The lock manager every replica of this process shares, as a page's tabs share `navigator.locks`. */
const LOCKS = (globalThis.navigator as { locks?: unknown } | undefined)?.locks ?? new Locks();

/** A browser's replica of the room's items, as the page opens it. */
export async function replica(r: Room, sub: string, opts: Record<string, unknown> = {}): Promise<Replica> {
  const refused: any[] = [];
  const errors: unknown[] = [];
  const db = await sync({
    url: r.base,
    local: await Fennec.open(WASM),
    leader: false,
    locks: LOCKS,
    token: r.tok(sub),
    shapes: [{ collection: 'items', key: 'key' }],
    onRefused: (e: unknown) => refused.push(e),
    onError: (e: unknown) => errors.push(e),
    ...opts,
  } as any);
  await db.ready();
  return { db, refused, errors, sub };
}

/** Waits until `pred` holds: an event that must come, bounded so a failure ends. */
export async function until<T>(pred: () => T | Promise<T>, what: string, ms = 15_000): Promise<T> {
  const t0 = Date.now();
  for (;;) {
    const v = await pred();
    if (v) return v;
    if (Date.now() - t0 > ms) throw new Error(`timed out waiting for ${what}`);
    await new Promise((res) => setTimeout(res, 5));
  }
}

export interface SseEvent {
  event: string;
  data: any;
}

/** A raw subscription, as a page or anyone holding a token could open one. */
export class Stream {
  events: SseEvent[] = [];
  #ctl = new AbortController();
  status = 0;
  opened: Promise<void>;

  constructor(url: string, token?: string) {
    const h: Record<string, string> = { accept: 'text/event-stream' };
    if (token) h.authorization = `Bearer ${token}`;
    let ok!: () => void;
    this.opened = new Promise((r) => (ok = r));
    (async () => {
      const res = await fetch(url, { headers: h, signal: this.#ctl.signal });
      this.status = res.status;
      ok();
      if (res.status !== 200) {
        this.events.push({ event: 'http', data: await res.text() });
        return;
      }
      const dec = new TextDecoder();
      let buf = '';
      for await (const chunk of res.body as unknown as AsyncIterable<Uint8Array>) {
        buf += dec.decode(chunk, { stream: true });
        let i;
        while ((i = buf.indexOf('\n\n')) >= 0) {
          const block = buf.slice(0, i);
          buf = buf.slice(i + 2);
          let event = 'message';
          const data: string[] = [];
          for (const line of block.split('\n')) {
            if (line.startsWith('event:')) event = line.slice(6).trim();
            else if (line.startsWith('data:')) data.push(line.slice(5).replace(/^ /, ''));
          }
          if (!data.length) continue;
          let d: unknown = data.join('\n');
          try {
            d = JSON.parse(d as string);
          } catch {
            // plain text
          }
          this.events.push({ event, data: d });
        }
      }
    })().catch((e) => {
      ok();
      if ((e as Error).name !== 'AbortError') this.events.push({ event: 'fail', data: String(e) });
    });
  }

  of(kind: string): any[] {
    return this.events.filter((e) => e.event === kind).map((e) => e.data);
  }

  close() {
    this.#ctl.abort();
  }
}

/** The rows of a stream's changes, as puts by key and deletions by id. */
export function rowsIn(events: any[]): any[] {
  return events.flatMap((c) => c.puts ?? c.rows ?? []);
}

export interface Sent {
  seq: number;
  status: number;
  key: string | null;
  replayed: boolean;
}

/** A replica's fetch that notes each write's answer: its `Fennec-Seq`, status and key. */
export function recorder(): { fetch: typeof fetch; writes: Sent[] } {
  const writes: Sent[] = [];
  const f: typeof fetch = async (u, init) => {
    const res = await fetch(u, init);
    if ((init?.method ?? 'GET') === 'POST') {
      writes.push({
        seq: Number(res.headers.get('fennec-seq')) || 0,
        status: res.status,
        key: new Headers(init?.headers).get('idempotency-key'),
        replayed: res.headers.get('idempotent-replayed') === 'true',
      });
    }
    return res;
  };
  return { fetch: f, writes };
}

/** localStorage for a replica in Node: the pending store's place. */
export class MemoryStorage {
  #m = new Map<string, string>();
  getItem(k: string): string | null {
    return this.#m.get(k) ?? null;
  }
  setItem(k: string, v: string): void {
    this.#m.set(k, String(v));
  }
  removeItem(k: string): void {
    this.#m.delete(k);
  }
}

/** Settled promises counted: how many landed, and each refusal's reason. */
export async function settle(ps: Promise<unknown>[]): Promise<{ ok: number; reasons: string[] }> {
  const all = await Promise.allSettled(ps);
  return {
    ok: all.filter((s) => s.status === 'fulfilled').length,
    reasons: all.filter((s): s is PromiseRejectedResult => s.status === 'rejected').map((s) => s.reason?.reason ?? String(s.reason)),
  };
}

/**
 * A replica's fetch whose item stream can be held: while `held`, each
 * event the server sends is kept back, in order, until `release` lets it
 * through -- what a test races, it holds. `onAsk(body)` sees each POST's
 * body before it is sent.
 */
export class Gate {
  held = false;
  onAsk: (body: string) => void = () => {};
  #kept: { text: string; ctl: ReadableStreamDefaultController<Uint8Array> }[] = [];
  #enc = new TextEncoder();

  fetch: typeof fetch = async (u, init) => {
    if ((init?.method ?? 'GET') === 'POST') this.onAsk(String(init?.body ?? ''));
    const res = await fetch(u, init);
    if (new Headers(init?.headers).get('accept') !== 'text/event-stream' || !res.body) return res;
    const reader = res.body.getReader();
    const dec = new TextDecoder();
    const body = new ReadableStream<Uint8Array>({
      start: (ctl) => {
        void (async () => {
          let buf = '';
          for (;;) {
            const { done, value } = await reader.read();
            if (done) break;
            buf += dec.decode(value, { stream: true });
            let i;
            while ((i = buf.indexOf('\n\n')) >= 0) {
              const text = buf.slice(0, i + 2);
              buf = buf.slice(i + 2);
              if (this.held || this.#kept.length) this.#kept.push({ text, ctl });
              else ctl.enqueue(this.#enc.encode(text));
            }
          }
          ctl.close();
        })().catch((e) => {
          try {
            ctl.error(e);
          } catch {
            // already closed
          }
        });
      },
      cancel: (why) => reader.cancel(why),
    });
    return new Response(body, { status: res.status, statusText: res.statusText, headers: res.headers });
  };

  /** Whether an event kept back is one `pick` picks: the server sent it, and the replica has not had it. */
  holds(pick: (event: string) => boolean): boolean {
    return this.#kept.some((k) => pick(k.text));
  }

  /** Lets kept events through: up to and including the first `upTo` picks, or all of them, ending the hold. */
  release(upTo?: (event: string) => boolean): void {
    if (!upTo) this.held = false;
    while (this.#kept.length) {
      const { text, ctl } = this.#kept.shift()!;
      try {
        ctl.enqueue(this.#enc.encode(text));
      } catch {
        // that stream is gone
      }
      if (upTo?.(text)) break;
    }
  }
}
