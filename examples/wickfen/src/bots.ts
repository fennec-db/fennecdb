// Bots, so that a visitor alone is in a match within seconds. The bots'
// house watches the waiting tickets (its token reads those alone) and,
// while a person waits in a mode, queues as many bots there as fill a
// match; once nobody but bots waits, they leave. A bot plays as a page
// does: a `sync()` replica of the match, its order an optimistic insert,
// the server's rules the only judge -- with the browser module read from
// disk, one instance a bot (about 1 MB each).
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
  onEvent?: (e: { bot: string; kind: string; match?: string; mode?: Mode; detail?: unknown }) => void;
}

const NAMES = ['Moth', 'Heron', 'Newt', 'Rail', 'Teal', 'Snipe', 'Vole', 'Bittern'];
export const isBot = (sub: string): boolean => sub.startsWith('bot-');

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
          throw e;
        }
        if (!match) {
          // The wait ended unseated (a held write that wrote nothing answers
          // no rows): still waiting, unless the ticket went.
          const t = await this.#lobby().rows('get tickets select state where player = $1', [this.sub]);
          if (!t.length) break;
        }
      }
      if (match) {
        this.state = 'playing';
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
    const db: FennecSync = await sync({
      url: `${opts.router}/t/${match}`,
      token: opts.tokens.keeper(this.sub, this.name, match, 3600),
      tokenProvider: () => opts.tokens.keeper(this.sub, this.name, match, 3600),
      local,
      leader: false,
      shapes: [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }],
      onRefused: (e) => this.house.event(this, 'refused', { match, detail: e.reason ?? e.status }),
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
          setTimeout(() => this.#order(db, m.round).catch(() => {}), think);
        });
      });
    } finally {
      clearInterval(beats);
      db.close();
      this.house.event(this, 'over', { match });
    }
  }

  /** The move: a wisp where one is in reach, else open reed no other keeper borders, else any. */
  async #order(db: FennecSync, round: number): Promise<void> {
    const board = (await db.from('board').rows()) as unknown as BoardRow[];
    const at = new Map(board.map((c) => [`${c.q},${c.r}`, c]));
    const byHex = new Map(board.map((c) => [c.hex, c]));
    const near = (hex: number) => {
      const c = byHex.get(hex)!;
      return neighbours(c.q, c.r).map(([q, r]) => at.get(`${q},${r}`)).filter((n) => n !== undefined);
    };
    const linked = (a: number, b: number) => near(a).some((n) => n.hex === b);
    const options = moves(board, linked, this.sub);
    if (!options.length) return; // boxed in: a pass
    const worth = ({ dst }: { dst: number }) => {
      const contested = near(dst).some((n) => n.state === 'lit' && n.owner !== this.sub);
      return byHex.get(dst)!.value * 2 - (contested ? 1 : 0) + Math.random();
    };
    const best = options.reduce((a, b) => (worth(b) > worth(a) ? b : a));
    await db.from('orders').insertNew({ keeper: this.sub, round, src: best.src, dst: best.dst });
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

  event(bot: Bot, kind: string, extra: { match?: string; mode?: Mode; detail?: unknown } = {}): void {
    this.opts.onEvent?.({ bot: bot.sub, kind, ...extra });
  }

  start(): void {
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
