// The gate: matchmaking. For each mode it holds one claim at the server --
//
//   set tickets {state: 'matched', match: $1}
//     where state = 'waiting' and mode = $2 order at limit 4 require 4
//     returning player, name
//
// -- with Fennec-Wait. While fewer than four wait, the `require` is unmet,
// which writes nothing, so the server holds the claim; the fourth `queue`
// wakes it, and it takes the four longest waiting in the order the server
// stamped them. Then the match is made: its tenant with its schema, its
// rows seeded, its row in the lobby, and the tickets marked ready, which
// wakes each player's held join. Every step can run twice, so after a
// crash -- or a claim whose answer was lost -- the gate finishes each
// ticket it left matched (`recover`).
//
// Every two seconds it also refreshes *Live now*: one query across every
// match tenant (`/_shard/query`, `partial`), merged by the router in the
// order of the rounds left, written into the lobby's `live` in one block.
// And it deletes each match's tenant an hour after its settle: the lobby's
// results stay for good.
import { randomBytes } from 'node:crypto';
import { connect, type FennecHttp } from '@fennecdb/web/client';
import { COLORS, MODES, mapFor, type Fen, type Mode } from './maps.ts';
import type { Tokens } from './tokens.ts';

export interface GateOptions {
  router: string;
  routerToken: string;
  tokens: Tokens;
  schema: string;
  /** A round's length in ms. */
  len?: number;
  /** The gather: from the match made to round 1, in ms. */
  gatherMs?: number;
  /** Rounds by mode, for tests: the mode's own number unless given. */
  rounds?: Partial<Record<Mode, number>>;
  /** Fennec-Wait of the held claim. */
  wait?: number;
  /** Ms between *Live now* refreshes and retention sweeps: 2000 unless given; 0 for none. */
  liveEvery?: number;
  /** How long a settled match's tenant is kept, in ms: an hour unless given. */
  retainMs?: number;
  onMatch?: (m: MadeMatch) => void;
  onLive?: (r: LiveRefresh) => void;
  onDeleted?: (match: string) => void;
  onError?: (e: unknown) => void;
}

export interface LiveRow {
  name: string;
  mode: Mode;
  round: number;
  last: number;
  left: number;
}

/** A failure `/_shard/query` lists beside the rows of a `partial` answer. */
export interface Failed {
  tenant: string;
  node?: string;
  status: number;
  error: string;
}

export interface LiveRefresh {
  rows: LiveRow[];
  failed: Failed[];
  /** Tenants asked, and those that answered. */
  tenants: number;
  answered: number;
}

/** What the refreshes met: answers with a failure listed, and those failures by kind. */
export interface LiveStats {
  refreshes: number;
  /** Answers listing a failure of any kind. */
  partial: number;
  /** Answers listing a failure other than a tenant made or deleted while the query ran. */
  partialOther: number;
  churn: number;
  other: number;
}

/** The query across matches: each live match's row, the fewest rounds left first. */
export const LIVE_QUERY = {
  prefix: 'm-',
  partial: true,
  query: "get match select mode, round, last, last - round as left where phase = 'play'",
  merge: { order: ['left'], limit: 20 },
};

/**
 * A failure that is a tenant coming or going, not a fault: deleted from the
 * directory while the query ran, or listed before its schema landed (`404
 * collection \`match\``). Under a matchmaker's churn these are expected
 * -- the spike met them in 6% of answers -- and *Live now* falls back to
 * the bellhouse writing the lobby only if the others pass 1% (Q16).
 */
export function churned(f: Failed): boolean {
  return f.status === 404 && /deleted from the directory|no tenant `|collection `match`/.test(f.error);
}

export interface MadeMatch {
  name: string;
  mode: Mode;
  map: string;
  keepers: { sub: string; name: string }[];
}

/**
 * A tenant's quota: 16 keeper streams and room beside them, two held bells,
 * and a ceiling on rows written a second: a fen's seed is 576 rows in one
 * block, a round a few dozen.
 */
export const MATCH_QUOTA = { streams: 32, held: 4, writes: 1000 };

const CLAIM = (size: number) =>
  `set tickets {state: 'matched', match: $1} where state = 'waiting' and mode = $2 order at limit ${size} require ${size} returning player, name`;

export const newMatchName = (): string => `m-${randomBytes(6).toString('hex')}`;

/** A match's first rows, as one block: the match, the fen, its links and its keepers, seat by seat. */
export function seedStatements(
  fen: Fen,
  m: { mode: Mode; len: number; last: number; gatherMs: number },
  keepers: { sub: string; name: string }[],
): [string, unknown[]][] {
  const owner = new Map(fen.starts.slice(0, keepers.length).map((hex, seat) => [hex, keepers[seat].sub]));
  const board = fen.hexes.map((h) => ({
    hex: h.hex, q: h.q, r: h.r, kind: h.kind, value: h.value,
    state: owner.has(h.hex) ? 'lit' : h.kind === 'pool' ? 'pool' : 'open',
    owner: owner.get(h.hex) ?? '', heat: 0, by: '', changed_in: 0,
  }));
  const links = fen.links.map(([a, b]) => ({ a, b }));
  return [
    [
      'insert match {phase: \'gather\', round: 0, last: $1, len: $2, ends_at: now() + $3, mode: $4, map: $5}',
      [m.last, m.len, m.gatherMs, m.mode, fen.name],
    ],
    ['insert board $1', [board]],
    ['insert links $1', [links]],
    ...keepers.map(
      (k, seat): [string, unknown[]] => [
        'insert keepers {sub: $1, name: $2, color: $3, seat: $4, ordered: 0}',
        [k.sub, k.name, COLORS[seat], seat],
      ],
    ),
  ];
}

export class Gate {
  #lobby: FennecHttp;
  #stop = new AbortController();
  #loops: Promise<void>[] = [];
  readonly liveStats: LiveStats = { refreshes: 0, partial: 0, partialOther: 0, churn: 0, other: 0 };

  constructor(readonly opts: GateOptions) {
    this.#lobby = connect(`${opts.router}/t/lobby`, { token: opts.tokens.gate() });
  }

  /** The lobby under the gate's token, minted again as it nears its end. */
  #db(): FennecHttp {
    this.#lobby = connect(`${this.opts.router}/t/lobby`, { token: this.opts.tokens.gate() });
    return this.#lobby;
  }

  /**
   * Finishes what a crash left, then holds a claim for each mode. A read
   * whose answer the network lost is asked again; a refusal is the caller's.
   */
  async start(): Promise<void> {
    for (let wait = 100; ; wait = Math.min(wait * 2, 5000)) {
      try {
        await this.recover();
        break;
      } catch (e) {
        if ((e as { status?: number }).status !== undefined) throw e;
        this.opts.onError?.(e);
        await new Promise((r) => setTimeout(r, wait));
      }
    }
    for (const mode of Object.keys(MODES) as Mode[]) this.#loops.push(this.#claims(mode));
    if ((this.opts.liveEvery ?? 2000) > 0) this.#loops.push(this.#every());
  }

  /** *Live now* and the retention sweep, every `liveEvery` ms, each step's failure the next step's to try again. */
  async #every(): Promise<void> {
    const every = this.opts.liveEvery ?? 2000;
    while (!this.#stop.signal.aborted) {
      try {
        await this.refreshLive();
        await this.sweep();
      } catch (e) {
        if (this.#stop.signal.aborted) return;
        this.opts.onError?.(e);
      }
      await new Promise((r) => {
        const t = setTimeout(r, every);
        this.#stop.signal.addEventListener('abort', () => (clearTimeout(t), r(null)), { once: true });
      });
    }
  }

  /** A request to the router's own API, under its token. */
  #shard(method: string, path: string, body?: unknown): Promise<Response> {
    return fetch(`${this.opts.router}${path}`, {
      method,
      headers: { authorization: `Bearer ${this.opts.routerToken}`, 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(30_000),
    });
  }

  /**
   * *Live now*, refreshed: one query across every match tenant, then the
   * lobby's `live` replaced in one block -- each listed row put, every
   * other deleted. A tenant made or deleted while the query ran is listed
   * among the failures, and the refresh goes on with the others' rows.
   */
  async refreshLive(): Promise<LiveRefresh> {
    const res = await this.#shard('POST', '/_shard/query', LIVE_QUERY);
    const text = await res.text();
    if (!res.ok) throw Object.assign(new Error(`/_shard/query: ${res.status} ${text}`), { status: res.status });
    const out = JSON.parse(text) as { rows: (LiveRow & { tenant: string })[]; failed?: Failed[]; tenants: number; answered: number };
    const rows = out.rows.map((r) => ({ name: r.tenant, mode: r.mode, round: r.round, last: r.last, left: r.left }));
    const failed = out.failed ?? [];
    const s = this.liveStats;
    s.refreshes++;
    if (failed.length) s.partial++;
    if (failed.some((f) => !churned(f))) s.partialOther++;
    for (const f of failed) {
      if (churned(f)) s.churn++;
      else s.other++;
    }
    const statements: [string, unknown[]][] = [];
    if (rows.length) statements.push(['put live $1 if absent else set {mode: new.mode, round: new.round, last: new.last, left: new.left, at: now()}', [rows]]);
    statements.push(['del live where name not in $1', [rows.map((r) => r.name)]]);
    await this.#db().batch(statements as never);
    const refresh = { rows, failed, tenants: out.tenants, answered: out.answered };
    this.opts.onLive?.(refresh);
    return refresh;
  }

  /**
   * Each match settled longer ago than `retainMs` (an hour): its tenant
   * deleted at the router, then its row in the lobby marked `deleted`. A
   * tenant gone already (404) is passed over, so a sweep stopped half-way
   * is finished by the next. The lobby's results stay.
   */
  async sweep(): Promise<string[]> {
    const db = this.#db();
    const due = (await db.rows("get matches select name where phase = 'settled' and ended < now() - $1", [
      this.opts.retainMs ?? 3_600_000,
    ])) as { name: string }[];
    for (const { name } of due) {
      const res = await this.#shard('DELETE', `/_shard/tenants/${name}`);
      if (!res.ok && res.status !== 404) throw new Error(`DELETE ${name}: ${res.status} ${await res.text()}`);
      await res.body?.cancel();
      await db.run("set matches {phase: 'deleted'} where name = $1 and phase = 'settled'", [name]);
      this.opts.onDeleted?.(name);
    }
    return due.map((d) => d.name);
  }

  async stop(): Promise<void> {
    this.#stop.abort();
    await Promise.allSettled(this.#loops);
  }

  async #claims(mode: Mode): Promise<void> {
    const size = MODES[mode].keepers;
    while (!this.#stop.signal.aborted) {
      const name = newMatchName();
      try {
        const r = await this.#db().run(CLAIM(size), [name, mode], { wait: this.opts.wait ?? 30_000, signal: this.#stop.signal });
        if ((r.rows as unknown[]).length === size) await this.finish(name, mode);
      } catch (e) {
        if (this.#stop.signal.aborted) return;
        // 412: the wait ended with fewer than `size` waiting; hold again.
        if ((e as { status?: number }).status === 412) continue;
        this.opts.onError?.(e);
        await new Promise((r) => setTimeout(r, 500));
        // A claim whose answer was lost may have matched its tickets, and a
        // match made half-way left them matched: finish them before the next.
        await this.recover().catch((err) => this.opts.onError?.(err));
      }
    }
  }

  /** Every ticket left matched -- by a gate that stopped between the claim and `ready` -- made into its match. */
  async recover(): Promise<number> {
    const left = await this.#db().rows("get tickets select match, mode where state = 'matched'");
    const byMatch = new Map<string, Mode>(left.map((t: { match: string; mode: Mode }) => [t.match, t.mode]));
    for (const [name, mode] of byMatch) await this.finish(name, mode);
    return byMatch.size;
  }

  /**
   * Makes the match `name` of the tickets claimed for it. Each step can be
   * taken again: the tenant's PUT answers 409 once made, the seed is
   * replayed under its key, the lobby's row is a 409 on its unique name.
   */
  async finish(name: string, mode: Mode): Promise<MadeMatch> {
    const db = this.#db();
    const keepers = (await db.rows("get tickets select player, name where match = $1 order at", [name])).map(
      (t: { player: string; name: string }) => ({ sub: t.player, name: t.name }),
    );
    const fen = mapFor(mode, name);
    const put = await fetch(`${this.opts.router}/_shard/tenants/${name}`, {
      method: 'PUT',
      headers: { authorization: `Bearer ${this.opts.routerToken}`, 'content-type': 'application/json' },
      body: JSON.stringify({ schema: this.opts.schema, quota: MATCH_QUOTA, region: 'west' }),
    });
    if (put.status !== 201 && put.status !== 409) throw new Error(`PUT ${name}: ${put.status} ${await put.text()}`);
    const seeded = connect(`${this.opts.router}/t/${name}`, { token: this.opts.tokens.seed(name) });
    const spec = {
      mode,
      len: this.opts.len ?? 4000,
      last: this.opts.rounds?.[mode] ?? MODES[mode].rounds,
      gatherMs: this.opts.gatherMs ?? 8000,
    };
    await seeded.batch(seedStatements(fen, spec, keepers) as never, { idempotencyKey: `seed-${name}` });
    try {
      await db.run(
        "insert matches {name: $1, mode: $2, map: $3, phase: 'playing', keepers: $4, started: now()}",
        [name, mode, fen.name, keepers.map((k) => k.sub)],
      );
    } catch (e) {
      if ((e as { status?: number }).status !== 409) throw e;
    }
    await db.run("set tickets {state: 'ready'} where match = $1 and state = 'matched'", [name]);
    const made = { name, mode, map: fen.name, keepers };
    this.opts.onMatch?.(made);
    return made;
  }
}
