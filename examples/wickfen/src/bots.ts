// Bots, so that a visitor alone is in a match within seconds. The bots'
// house watches the waiting tickets (its token reads those alone) and,
// while a person waits in a mode, queues as many bots there as fill a
// match; once nobody but bots waits, they leave. A bot plays as a page
// does: a `sync()` replica of the match, its order an optimistic insert,
// the server's rules the only judge -- with the browser module read from
// disk, one instance a bot (about 1 MB each).
//
// Given a `mode`, the bots queue there on their own, a person waiting or
// not, each for `matches` matches: the load and failover tests and the
// bench drive the game so. Each bot counts the orders it sent and those
// refused, and once its match is over and the server has answered every
// one (`pushed()`), says so -- with, where asked, whether its replica's
// board came to equal the server's.
import { Fennec, sync, type FennecSync } from '@fennecdb/web';
import { connect, type FennecHttp } from '@fennecdb/web/client';
import { MODES, neighbours, type Mode } from './maps.ts';
import { moves } from './model.ts';
import type { Tokens } from './tokens.ts';

export interface BotOptions {
  router: string;
  tokens: Tokens;
  wasm: WebAssembly.Module;
  count?: number;
  /** Fennec-Wait of a bot's held join. */
  wait?: number;
  /**
   * The longest a bot thinks before its order, in ms: half the round unless
   * given. A test that holds its rounds open until the order is in gives 0,
   * where a share of a round that long would be minutes.
   */
  think?: number;
  /** Queue in this mode on their own, a person waiting or not. */
  mode?: Mode;
  /** Matches each bot plays in `mode` before it stops queueing: no end unless given. */
  matches?: number;
  /** After each match, wait (15 s at most) for the replica's board to equal the server's, and say whether it did. */
  check?: boolean;
  onEvent?: (e: { bot: string; kind: string; match?: string; mode?: Mode; detail?: unknown }) => void;
}

const NAMES = ['Moth', 'Heron', 'Newt', 'Rail', 'Teal', 'Snipe', 'Vole', 'Bittern'];
export const isBot = (sub: string): boolean => sub.startsWith('bot-');

/**
 * What a bot says of a match once it is over: its orders sent; those the
 * server answered, and those whose promise failed -- each a refusal told to
 * `onRefused`, listed -- and its board against the server's.
 */
export interface Played {
  sent: number;
  answered: number;
  failed: number;
  refused: { status: number; reason?: string }[];
  /** Where `check` was asked: the replica's board equal to the server's. */
  agreed?: boolean;
}

interface MatchRow {
  phase: string;
  round: number;
  len: number;
  ends_at: string;
}

interface BoardRow {
  hex: number;
  q: number;
  r: number;
  kind: string;
  value: number;
  state: 'open' | 'lit' | 'smoke' | 'pool';
  owner: string;
}

class Bot {
  state: 'idle' | 'queued' | 'playing' = 'idle';
  mode: Mode | null = null;
  played = 0;
  #unseat: AbortController | null = null;

  constructor(
    readonly sub: string,
    readonly name: string,
    readonly house: BotHouse,
  ) {}

  #lobby(): FennecHttp {
    return connect(`${this.house.opts.router}/t/lobby`, { token: this.house.opts.tokens.player(this.sub, this.name) });
  }

  /** Queues in `mode`, holds the join until a match seats it, plays it, and is idle again. */
  async queue(mode: Mode): Promise<void> {
    this.state = 'queued';
    this.mode = mode;
    const unseat = (this.#unseat = new AbortController());
    try {
      try {
        await this.#lobby().call('queue', { mode });
      } catch (e) {
        if ((e as { status?: number }).status !== 409) throw e;
        // A ticket left from before. One still waiting is dropped and queued
        // again in this mode. One a match claimed (`leave` is a 412) -- a
        // house restarted between the gate's `ready` and its bot's join --
        // is held for as a page holds it: the join seats the bot in that
        // match, and `queue` would only be the same 409 again.
        const left = await this.#lobby()
          .call('leave')
          .then(
            () => true,
            (err: { status?: number }) => {
              if (err.status === 412) return false;
              throw err;
            },
          );
        if (left) await this.#lobby().call('queue', { mode });
      }
      this.house.event(this, 'queued', { mode });
      let match: string | null = null;
      while (this.state === 'queued' && !match) {
        try {
          const r = await this.#lobby().run(
            "set tickets {state: 'joined'} where player = $1 and state = 'ready' returning match",
            [this.sub],
            { wait: this.house.opts.wait ?? 30_000, signal: unseat.signal },
          );
          match = (r.rows as { match: string }[])[0]?.match ?? null;
        } catch (e) {
          if (unseat.signal.aborted) break;
          // A refusal is the caller's; a join whose answer was lost may have
          // seated the bot, which its ticket says.
          if ((e as { status?: number }).status !== undefined) throw e;
        }
        if (!match) {
          // The wait ended unseated (a held write that wrote nothing answers
          // no rows): still waiting, unless the ticket went -- or it was
          // joined by a join whose answer never came.
          const t = await this.#ticket(unseat.signal);
          if (!t) break;
          if (t.state === 'joined') match = t.match;
        }
      }
      if (match) {
        this.state = 'playing';
        this.played++;
        await this.play(match);
      }
    } catch (e) {
      this.house.event(this, 'error', { detail: String((e as Error).message ?? e) });
      // Not again at once: what refused this try refuses the next as fast,
      // and `rebalance` would send it to the lobby's node in a tight loop.
      await new Promise((r) => setTimeout(r, 1000));
    } finally {
      this.state = 'idle';
      this.mode = null;
      this.house.rebalance();
    }
  }

  /**
   * The bot's ticket, read again for as long as its answer is lost. A read
   * runs twice harmlessly, and the client resends none it was handed as
   * text: given up, the error would reach `queue`'s catch, whose next
   * `queue` deletes a ticket the join had seated -- the match played a
   * keeper short, its bot never over.
   */
  async #ticket(unseat: AbortSignal): Promise<{ state: string; match: string } | null> {
    for (;;) {
      try {
        const t = (await this.#lobby().rows('get tickets select state, match where player = $1', [this.sub])) as {
          state: string;
          match: string;
        }[];
        return t[0] ?? null;
      } catch (e) {
        if ((e as { status?: number }).status !== undefined || unseat.aborted || this.house.stopped) throw e;
        await new Promise((r) => setTimeout(r, 200));
      }
    }
  }

  async leave(): Promise<void> {
    if (this.state !== 'queued') return;
    try {
      await this.#lobby().call('leave');
      // The ticket is gone: the held join is let go, and the bot is idle.
      this.#unseat?.abort();
      this.house.event(this, 'left');
    } catch {
      // 412: already matched; the join will seat it.
    }
  }

  /** One match, as a page plays it: a replica, a move a round, until the last bell. */
  async play(match: string): Promise<void> {
    const { opts } = this.house;
    this.house.event(this, 'playing', { match });
    const local = await Fennec.open(opts.wasm);
    const tally: Played = { sent: 0, answered: 0, failed: 0, refused: [] };
    const inFlight = new Set<Promise<void>>();
    let closing = false;
    const db: FennecSync = await sync({
      url: `${opts.router}/t/${match}`,
      token: opts.tokens.keeper(this.sub, this.name, match, 3600),
      tokenProvider: () => opts.tokens.keeper(this.sub, this.name, match, 3600),
      local,
      leader: false,
      shapes: [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }],
      onRefused: (e) => {
        tally.refused.push(e.reason === undefined ? { status: e.status } : { status: e.status, reason: e.reason });
        this.house.event(this, 'refused', { match, detail: e.reason ?? e.status });
      },
    });
    let beats: ReturnType<typeof setInterval> | undefined;
    try {
      // Seeded first: a live query names collections the replica makes as each shape seeds.
      await db.ready();
      // Presence, as a page beats it.
      const beat = () => db.remote.run('set keepers {seen: now()} where sub = $1', [this.sub]).catch(() => {});
      void beat();
      beats = setInterval(beat, 5000);
      await new Promise<void>((done) => {
        let tried = 0;
        const stop = db.live('get match select phase, round, len, ends_at', (rows: MatchRow[]) => {
          const m = rows[0];
          if (!m) return;
          if (m.phase === 'over') {
            stop();
            done();
            return;
          }
          if (m.phase !== 'play' || m.round <= tried) return;
          tried = m.round;
          // A think between a fifth of `most` and all of it -- a tenth and a
          // half of the round where `think` is unset -- so the ready marks
          // come in one by one, as people's do.
          const left = Date.parse(m.ends_at) - Date.now();
          const most = opts.think ?? m.len / 2;
          const think = Math.max(0, Math.min(left - 200, most * (0.2 + Math.random() * 0.8)));
          setTimeout(() => {
            if (closing) return;
            // An order's promise is the server's answer: kept, or refused and put back.
            const p = this.#order(db, m.round, tally).then(
              (sent) => void (tally.answered += sent ? 1 : 0),
              () => void tally.failed++,
            );
            inFlight.add(p);
            void p.finally(() => inFlight.delete(p));
          }, think);
        });
      });
      // Over: no order starts now, those started are made, and the server
      // has answered every one -- landed, or refused and put back.
      closing = true;
      await Promise.all(inFlight);
      await db.pushed();
      if (opts.check) tally.agreed = await this.#agrees(db);
    } finally {
      closing = true;
      clearInterval(beats);
      db.close();
      this.house.event(this, 'over', { match, detail: tally });
    }
  }

  /** Whether the replica's board comes to equal the server's public one, waited for as its board changes, 15 s at most. */
  async #agrees(db: FennecSync): Promise<boolean> {
    const q = 'get board select hex, state, owner, changed_in order hex';
    // The server's board, read again where the answer was lost on the way.
    let server = '';
    for (let n = 0; ; n++) {
      try {
        server = JSON.stringify(await db.remote.rows(q));
        break;
      } catch (e) {
        if (n >= 5 || (e as { status?: number }).status !== undefined) throw e;
        await new Promise((r) => setTimeout(r, 200));
      }
    }
    return new Promise<boolean>((resolve) => {
      let stop = () => {};
      const t = setTimeout(() => (stop(), resolve(false)), 15_000);
      stop = db.live(q, (rows: unknown[]) => {
        if (JSON.stringify(rows) !== server) return;
        clearTimeout(t);
        queueMicrotask(() => stop());
        resolve(true);
      });
    });
  }

  /** The move: a wisp where one is in reach, else open reed no other keeper borders, else any. True once it is sent. */
  async #order(db: FennecSync, round: number, tally: Played): Promise<boolean> {
    const board = (await db.from('board').rows()) as unknown as BoardRow[];
    const at = new Map(board.map((c) => [`${c.q},${c.r}`, c]));
    const byHex = new Map(board.map((c) => [c.hex, c]));
    const near = (hex: number) => {
      const c = byHex.get(hex)!;
      return neighbours(c.q, c.r).map(([q, r]) => at.get(`${q},${r}`)).filter((n) => n !== undefined);
    };
    const linked = (a: number, b: number) => near(a).some((n) => n.hex === b);
    const options = moves(board, linked, this.sub);
    if (!options.length) return false; // boxed in: a pass
    const worth = ({ dst }: { dst: number }) => {
      const contested = near(dst).some((n) => n.state === 'lit' && n.owner !== this.sub);
      return byHex.get(dst)!.value * 2 - (contested ? 1 : 0) + Math.random();
    };
    const best = options.reduce((a, b) => (worth(b) > worth(a) ? b : a));
    const sent = db.from('orders').insertNew({ keeper: this.sub, round, src: best.src, dst: best.dst });
    tally.sent++;
    await sent;
    return true;
  }
}

export class BotHouse {
  readonly bots: Bot[];
  #waiting: { player: string; mode: Mode }[] = [];
  #unwatch: (() => void) | null = null;
  #stopped = false;

  constructor(readonly opts: BotOptions) {
    this.bots = Array.from({ length: opts.count ?? 3 }, (_, i) => new Bot(`bot-${i + 1}`, NAMES[i % NAMES.length], this));
  }

  get stopped(): boolean {
    return this.#stopped;
  }

  event(bot: Bot, kind: string, extra: { match?: string; mode?: Mode; detail?: unknown } = {}): void {
    this.opts.onEvent?.({ bot: bot.sub, kind, ...extra });
  }

  start(): void {
    if (this.opts.mode) return this.rebalance();
    const lobby = connect(`${this.opts.router}/t/lobby`, { token: this.opts.tokens.bots() });
    this.#unwatch = lobby.live(
      "get tickets select player, mode where state = 'waiting'",
      (rows: { player: string; mode: Mode }[]) => {
        this.#waiting = rows;
        this.rebalance();
      },
      { collections: ['tickets'] },
    );
  }

  stop(): void {
    // A bot let go after this queues no more: the waiting tickets it would
    // read are the last the watch saw.
    this.#stopped = true;
    this.#unwatch?.();
    for (const b of this.bots) void b.leave();
  }

  /** As many bots in each mode as make the people waiting there a match; none where nobody waits. */
  rebalance(): void {
    if (this.#stopped) return;
    if (this.opts.mode) {
      // On their own: every idle bot with matches left queues again.
      const mode = this.opts.mode;
      for (const b of this.bots) if (b.state === 'idle' && b.played < (this.opts.matches ?? Infinity)) void b.queue(mode);
      return;
    }
    for (const mode of Object.keys(MODES) as Mode[]) {
      const people = this.#waiting.filter((t) => t.mode === mode && !isBot(t.player)).length;
      const queued = this.bots.filter((b) => b.state === 'queued' && b.mode === mode);
      if (!people) {
        for (const b of queued) void b.leave();
        continue;
      }
      const size = MODES[mode].keepers;
      const need = (size - ((people + queued.length) % size)) % size;
      for (const b of this.bots.filter((b) => b.state === 'idle').slice(0, need)) void b.queue(mode);
    }
  }
}
