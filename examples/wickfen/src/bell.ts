// The bellhouse: the game's clock. For every live match it holds one
// `call bell` at the server with Fennec-Wait. The call writes nothing until
// the server's clock reaches the match's `ends_at`, so the server holds it,
// and its clock wakes it: the bell rings in a block of its own, `ring`
// resolves the round in that block, and the call is answered. Two
// bellhouses hold the same call; held requests binding the same values are
// one group with one run, so each bell rings once and the other bellhouse,
// still held, rings the next.
//
// A ring is told by what the call wrote, never by the match moving on:
// `bell` answers the row its own `set` wrote, or none. The bellhouse that
// lost the last bell of a match is held to its wait's end, when the server
// runs its call once more (fennecdb #903): a read there answers `over`,
// past what this bellhouse knew by the other's ring, and the `set` writes
// nothing. An answer with no row is no ring: the bellhouse reads the match
// unheld before it holds again, and stops once it is over.
//
// A match over is settled by the bellhouse that finds it so (src/settle.ts):
// its places and points into the lobby's season in one keyed block, then
// the change that block landed at into the match row, for the result
// screen. Both bellhouses settle each match; the key makes it once.
import { connect, type FennecHttp } from '@fennecdb/web/client';
import type { Mode } from './maps.ts';
import { placed, settle } from './settle.ts';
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
  /**
   * `rang`: this call rang the bell, answered the row it wrote. `waited`:
   * its wait ran out with this call ringing nothing. `read`: an unheld
   * read. `settled`: the match's points are in the lobby, and the match row
   * names the change they landed at (`seq`; `replayed` where the other
   * bellhouse's send was answered again). `done`: over and settled, or gone.
   */
  kind: 'rang' | 'waited' | 'read' | 'settled' | 'done' | 'error';
  seq?: number;
  replayed?: boolean;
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
    if (this.#stop.signal.aborted) return;
    const lobby = connect(`${this.opts.router}/t/lobby`, { token: this.opts.tokens.settle() });
    let failed = false;
    this.#unwatch = lobby.live(
      "get matches select name where phase = 'playing' and started >= now() - 3600000",
      (rows: { name: string }[]) => {
        for (const r of rows) this.ring(r.name);
      },
      {
        collections: ['matches'],
        // A run that failed -- its answer lost on the way -- would wait for
        // the lobby's next change to run again, and a match listed in it be
        // rung by nobody: the watch is begun again, which runs it at once.
        onError: (e: unknown) => {
          this.#emit({ match: '', kind: 'error', error: String(e) });
          if (failed) return;
          failed = true;
          this.#unwatch?.();
          setTimeout(() => this.start(), 500);
        },
      },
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

  /**
   * The match's points into the lobby, once, and the change they landed at
   * into the match row: done already where the row names one.
   */
  async #settle(match: string): Promise<void> {
    const db = this.#db(match);
    const [m] = (await db.rows('get match select phase, mode, ends_at, settled_seq')) as {
      phase: string;
      mode: Mode;
      ends_at: string;
      settled_seq: number | null;
    }[];
    if (!m || m.phase !== 'over') return;
    if (m.settled_seq !== null && m.settled_seq !== undefined) {
      // Settled already, by the other bellhouse or by a write of this one's whose answer was lost.
      this.#emit({ match, kind: 'settled', seq: m.settled_seq, replayed: true });
      return;
    }
    const keepers = (await db.rows('get keepers select sub, name order seat')) as { sub: string; name: string }[];
    const standings = (await db.call('standings')).rows as { owner: string; score: number }[];
    // The season is the month of the last bell on the server's clock, so
    // that both bellhouses send the same batch under the one key.
    const rows = placed(m.mode, keepers, standings);
    const lobby = connect(`${this.opts.router}/t/lobby`, { token: this.opts.tokens.settle() });
    const s = await settle(lobby, match, m.ends_at.slice(0, 7), rows, this.#stop.signal);
    await db.run("set match {settled_seq: $1, settled_history: $2} where phase = 'over'", [s.position.seq, s.position.history]);
    this.#emit({ match, kind: 'settled', seq: s.position.seq, replayed: s.replayed });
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
        if (known.phase === 'over') {
          await this.#settle(match);
          break;
        }
        const answer = await this.#db(match).call('bell', null, { wait: this.opts.wait ?? 10_000, signal });
        // The row this call's `set` wrote, or none.
        const row = (answer.rows as MatchRow[])[0];
        backoff = 100;
        if (row) {
          this.#emit({ match, kind: 'rang', phase: row.phase, round: row.round, passed: Date.parse(known.ends_at) });
          known = row;
        } else {
          // Rung by the other bellhouse, or not due yet: read the match before holding again.
          this.#emit({ match, kind: 'waited' });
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
    // Asked again, a match settled is read, found settled, and let be.
    this.#matches.delete(match);
  }
}
