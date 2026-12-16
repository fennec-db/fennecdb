// The bellhouse: the game's clock. For every live match it holds one
// `call bell` at the server with Fennec-Wait. The call writes nothing until
// the server's clock reaches the match's `ends_at`, so the server holds it,
// and its clock wakes it: the bell rings in a block of its own, `ring`
// resolves the round in that block, and the call is answered. Two
// bellhouses hold the same call; held requests binding the same values are
// one group with one run, so each bell rings once and the other bellhouse,
// still held, rings the next.
//
// A held request answered at its wait's end gets what its last run
// answered, which may be seconds old: the bellhouse that lost the last bell
// of a match is told `play` after the match is over. So an answer that does
// not move the match past what this bellhouse knew is no ring: the
// bellhouse reads the match unheld before it holds again, and stops once it
// is over.
import { connect, type FennecHttp } from '@fennecdb/web/client';
import type { Tokens } from './tokens.ts';

export interface MatchRow {
  phase: 'gather' | 'play' | 'over';
  round: number;
  ends_at: string;
  last: number;
}

export interface BellEvent {
  holder: string;
  match: string;
  /** `rang`: a held answer moved the match on. `stale`: it did not. `read`: an unheld read. `done`: over, or gone. */
  kind: 'rang' | 'stale' | 'read' | 'done' | 'error';
  phase?: string;
  round?: number;
  /** When the answer arrived (this machine's clock, ms). */
  at: number;
  /** The bell's moment the answer passed: the `ends_at` known before it. */
  passed?: number;
  error?: string;
}

export interface BellOptions {
  router: string;
  tokens: Tokens;
  /** This bellhouse's name in its events. */
  name?: string;
  /** Fennec-Wait of each held bell: a few rounds, so the loser of the last bell hears of the end soon. */
  wait?: number;
  onEvent?: (e: BellEvent) => void;
}

const RANK = { gather: 0, play: 1, over: 2 };

/** Whether `b` is past `a`: a later phase, or a later round of it. */
export const advanced = (a: MatchRow, b: MatchRow): boolean =>
  RANK[b.phase] > RANK[a.phase] || (RANK[b.phase] === RANK[a.phase] && b.round > a.round);

export class Bellhouse {
  readonly name: string;
  #matches = new Map<string, Promise<void>>();
  #stop = new AbortController();
  #unwatch: (() => void) | null = null;

  constructor(readonly opts: BellOptions) {
    this.name = opts.name ?? 'bell';
  }

  /**
   * Rings every match the lobby lists as playing, and each one listed
   * after: those of the last hour, since a match no bell rang for a minute
   * ended itself (`abandon`).
   */
  start(): void {
    const lobby = connect(`${this.opts.router}/t/lobby`, { token: this.opts.tokens.settle() });
    this.#unwatch = lobby.live(
      "get matches select name where phase = 'playing' and started >= now() - 3600000",
      (rows: { name: string }[]) => {
        for (const r of rows) this.ring(r.name);
      },
      { collections: ['matches'], onError: (e: unknown) => this.#emit({ match: '', kind: 'error', error: String(e) }) },
    );
  }

  async stop(): Promise<void> {
    this.#stop.abort();
    this.#unwatch?.();
    await Promise.allSettled(this.#matches.values());
  }

  /** Holds the bell of `match` until it is over; once per match, however often asked. */
  ring(match: string): Promise<void> {
    let p = this.#matches.get(match);
    if (!p) {
      p = this.#loop(match);
      this.#matches.set(match, p);
    }
    return p;
  }

  #emit(e: Omit<BellEvent, 'holder' | 'at'>) {
    this.opts.onEvent?.({ holder: this.name, at: Date.now(), ...e });
  }

  #db(match: string): FennecHttp {
    return connect(`${this.opts.router}/t/${match}`, { token: this.opts.tokens.bell(match) });
  }

  async #read(match: string): Promise<MatchRow | null> {
    const rows = await this.#db(match).rows('get match select phase, round, ends_at, last');
    return (rows[0] as MatchRow | undefined) ?? null;
  }

  async #loop(match: string): Promise<void> {
    const signal = this.#stop.signal;
    let known: MatchRow | null = null;
    let backoff = 100;
    while (!signal.aborted) {
      try {
        if (!known) {
          known = await this.#read(match);
          if (!known) break;
          this.#emit({ match, kind: 'read', phase: known.phase, round: known.round });
        }
        if (known.phase === 'over') break;
        const answer = await this.#db(match).call('bell', null, { wait: this.opts.wait ?? 10_000, signal });
        const row = (answer.rows as MatchRow[])[0];
        backoff = 100;
        if (row && advanced(known, row)) {
          this.#emit({ match, kind: 'rang', phase: row.phase, round: row.round, passed: Date.parse(known.ends_at) });
          known = row;
        } else {
          // Nothing rung by this answer: its row is not taken for the match's.
          this.#emit({ match, kind: 'stale', phase: row?.phase, round: row?.round });
          known = null;
        }
      } catch (e) {
        if (signal.aborted) break;
        // The tenant is gone: nothing left to ring.
        if ((e as { status?: number }).status === 404) break;
        this.#emit({ match, kind: 'error', error: String((e as Error).message ?? e) });
        known = null;
        await new Promise((r) => setTimeout(r, backoff));
        backoff = Math.min(backoff * 2, 5000);
      }
    }
    if (!signal.aborted) this.#emit({ match, kind: 'done', phase: known?.phase, round: known?.round });
  }
}
