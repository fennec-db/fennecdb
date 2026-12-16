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
// crash the gate finishes each ticket it left matched (`recover`).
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
  onMatch?: (m: MadeMatch) => void;
  onError?: (e: unknown) => void;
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

  constructor(readonly opts: GateOptions) {
    this.#lobby = connect(`${opts.router}/t/lobby`, { token: opts.tokens.gate() });
  }

  /** The lobby under the gate's token, minted again as it nears its end. */
  #db(): FennecHttp {
    this.#lobby = connect(`${this.opts.router}/t/lobby`, { token: this.opts.tokens.gate() });
    return this.#lobby;
  }

  /** Finishes what a crash left, then holds a claim for each mode. */
  async start(): Promise<void> {
    await this.recover();
    for (const mode of Object.keys(MODES) as Mode[]) this.#loops.push(this.#claims(mode));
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
