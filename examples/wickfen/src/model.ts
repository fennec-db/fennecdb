// Wickfen's rules in plain TypeScript: what the server's statements do,
// written a second time so the tests can hold one to the other. The page
// and the bots read it for the moves a keeper may make; the server never
// does -- `kindle` and `ring` (schema/match.fennecql) are the rules.
import type { Fen, Kind } from './maps.ts';

export type State = 'open' | 'lit' | 'smoke' | 'pool';

export interface Cell {
  hex: number;
  q: number;
  r: number;
  kind: Kind;
  value: number;
  state: State;
  owner: string;
  heat: number;
  by: string;
  changed_in: number;
}

export interface Order {
  keeper: string;
  round: number;
  src: number;
  dst: number;
}

/** What the server answers an order: 200, a 409 for a second one in the round, a 412 with `kindle`'s reason. */
export type Verdict = { status: 200 } | { status: 409 } | { status: 412; reason: string };

export const REASONS = {
  bell: 'the bell has rung',
  lantern: 'that lantern is not yours',
  beside: 'not beside your lantern',
  closed: 'smoke, water or a lantern is there',
} as const;

export class FenModel {
  readonly cells = new Map<number, Cell>();
  readonly links = new Set<string>();
  phase: 'gather' | 'play' | 'over' = 'gather';
  round = 0;
  /** Every order that landed, as `keeper:round`. */
  readonly landed = new Set<string>();
  /** The last round each keeper ordered in. */
  readonly ordered = new Map<string, number>();

  constructor(
    fen: Fen,
    readonly keepers: string[],
    readonly last: number,
  ) {
    for (const h of fen.hexes) {
      this.cells.set(h.hex, { ...h, state: h.kind === 'pool' ? 'pool' : 'open', owner: '', heat: 0, by: '', changed_in: 0 });
    }
    keepers.forEach((k, seat) => {
      const c = this.cells.get(fen.starts[seat])!;
      c.state = 'lit';
      c.owner = k;
      this.ordered.set(k, 0);
    });
    for (const [a, b] of fen.links) this.links.add(`${a}:${b}`);
  }

  /** The gather's end: round 1 begins. */
  begin(): void {
    this.phase = 'play';
    this.round = 1;
  }

  /** An order arriving while the round is open (or not: `open` false is after the bell's moment). */
  order(o: Order, open = true): Verdict {
    if (this.landed.has(`${o.keeper}:${o.round}`)) return { status: 409 };
    if (!(open && this.phase === 'play' && o.round === this.round)) return { status: 412, reason: REASONS.bell };
    if (this.cells.get(o.src)?.owner !== o.keeper) return { status: 412, reason: REASONS.lantern };
    if (!this.links.has(`${o.src}:${o.dst}`)) return { status: 412, reason: REASONS.beside };
    const dst = this.cells.get(o.dst);
    if (dst?.state !== 'open') return { status: 412, reason: REASONS.closed };
    dst.heat += 1;
    dst.by = o.keeper;
    this.landed.add(`${o.keeper}:${o.round}`);
    this.ordered.set(o.keeper, o.round);
    return { status: 200 };
  }

  /** The bell: the round resolves, and the next begins or the match ends. */
  bell(): void {
    if (this.phase !== 'play') return;
    const n = this.round;
    for (const c of this.cells.values()) {
      if (c.state === 'smoke') Object.assign(c, { state: 'open', changed_in: n });
    }
    for (const c of this.cells.values()) {
      if (c.heat >= 2) Object.assign(c, { state: 'smoke', heat: 0, by: '', changed_in: n });
      else if (c.heat === 1) Object.assign(c, { state: 'lit', owner: c.by, heat: 0, by: '', changed_in: n });
    }
    if (n >= this.last) this.phase = 'over';
    else this.round = n + 1;
  }

  /** Each keeper's lanterns' worth. */
  scores(): Map<string, number> {
    const s = new Map(this.keepers.map((k) => [k, 0]));
    for (const c of this.cells.values()) if (c.state === 'lit') s.set(c.owner, (s.get(c.owner) ?? 0) + c.value);
    return s;
  }

  /** Every order `keeper` may give now: an open hex beside one of their lanterns. */
  moves(keeper: string): { src: number; dst: number }[] {
    return moves(this.cells.values(), (a, b) => this.links.has(`${a}:${b}`), keeper);
  }
}

/** The orders `keeper` may give on `cells`, `linked` saying which hexes touch. */
export function moves(
  cells: Iterable<Pick<Cell, 'hex' | 'state' | 'owner'>>,
  linked: (a: number, b: number) => boolean,
  keeper: string,
): { src: number; dst: number }[] {
  const all = [...cells];
  const mine = all.filter((c) => c.state === 'lit' && c.owner === keeper);
  const out: { src: number; dst: number }[] = [];
  for (const c of all) {
    if (c.state !== 'open') continue;
    const src = mine.find((m) => linked(m.hex, c.hex));
    if (src) out.push({ src: src.hex, dst: c.hex });
  }
  return out;
}

/**
 * Places by score, ties sharing one: `[{keeper, score, place}]`, best
 * first. Two keepers on 9 and one on 4 are first, first and third.
 */
export function places(scores: Map<string, number>): { keeper: string; score: number; place: number }[] {
  const sorted = [...scores].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]));
  return sorted.map(([keeper, score]) => ({ keeper, score, place: 1 + sorted.filter(([, s]) => s > score).length }));
}
