// The fens: hex boards in axial coordinates (q, r), radius R, each hex
// numbered (q+R)*(2R+1) + (r+R). A map file names its pools and wisps by
// seeds, each standing for its orbit under a half turn and a mirror, so
// every map is symmetric and every seat sees the same fen; the rest is
// reed. Seats start on the rim, on hexes the same symmetry maps onto each
// other.
import { readFileSync, readdirSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export type Mode = 'duel' | 'fen';
export type Kind = 'reed' | 'wisp' | 'pool';

/** Keepers, radius and rounds by mode; how many pools and wisps a map of it has. */
export const MODES: Record<Mode, { keepers: number; radius: number; rounds: number; pools: [number, number]; wisps: number }> = {
  duel: { keepers: 2, radius: 4, rounds: 16, pools: [6, 9], wisps: 4 },
  fen: { keepers: 4, radius: 5, rounds: 18, pools: [9, 12], wisps: 6 },
};

/** Where each seat's first lantern stands, by mode: one orbit of the map's symmetry. */
const STARTS: Record<Mode, [number, number][]> = {
  duel: [[2, 2], [-2, -2]],
  fen: [[5, -2], [-5, 2], [-2, 5], [2, -5]],
};

export const COLORS = ['amber', 'rose', 'teal', 'lime'];

export interface Hex {
  hex: number;
  q: number;
  r: number;
  kind: Kind;
  value: number;
}

export interface Fen {
  name: string;
  mode: Mode;
  radius: number;
  hexes: Hex[];
  /** Each pair of neighbours, both ways. */
  links: [number, number][];
  /** The hex each seat starts on. */
  starts: number[];
}

interface MapFile {
  name: string;
  mode: Mode;
  pools: [number, number][];
  wisps: [number, number][];
}

const DIRS: [number, number][] = [[1, 0], [1, -1], [0, -1], [-1, 0], [-1, 1], [0, 1]];

export const hexId = (q: number, r: number, R: number): number => (q + R) * (2 * R + 1) + (r + R);
export const onBoard = (q: number, r: number, R: number): boolean => Math.max(Math.abs(q), Math.abs(r), Math.abs(q + r)) <= R;
export const neighbours = (q: number, r: number): [number, number][] => DIRS.map(([dq, dr]) => [q + dq, r + dr]);

/** A seed's orbit: itself, its half turn, its mirror and both. */
function orbit([q, r]: [number, number]): [number, number][] {
  const all: [number, number][] = [[q, r], [-q, -r], [r, q], [-r, -q]];
  return all.filter(([a, b], i) => all.findIndex(([c, d]) => c === a && d === b) === i);
}

export function build(file: MapFile): Fen {
  const { radius: R, pools, wisps } = MODES[file.mode];
  const kinds = new Map<number, Kind>();
  const mark = (seeds: [number, number][], kind: Kind) => {
    for (const s of seeds) {
      for (const [q, r] of orbit(s)) {
        if (!onBoard(q, r, R)) throw new Error(`${file.name}: (${q}, ${r}) is off the board`);
        const id = hexId(q, r, R);
        if (kinds.has(id)) throw new Error(`${file.name}: (${q}, ${r}) is marked twice`);
        kinds.set(id, kind);
      }
    }
  };
  mark(file.pools, 'pool');
  mark(file.wisps, 'wisp');
  const hexes: Hex[] = [];
  const links: [number, number][] = [];
  for (let q = -R; q <= R; q++) {
    for (let r = -R; r <= R; r++) {
      if (!onBoard(q, r, R)) continue;
      const id = hexId(q, r, R);
      const kind = kinds.get(id) ?? 'reed';
      hexes.push({ hex: id, q, r, kind, value: kind === 'wisp' ? 3 : kind === 'reed' ? 1 : 0 });
      for (const [nq, nr] of neighbours(q, r)) if (onBoard(nq, nr, R)) links.push([id, hexId(nq, nr, R)]);
    }
  }
  const starts = STARTS[file.mode].map(([q, r]) => hexId(q, r, R));
  const count = (k: Kind) => hexes.filter((h) => h.kind === k).length;
  const [lo, hi] = pools;
  if (count('pool') < lo || count('pool') > hi) throw new Error(`${file.name}: ${count('pool')} pools, not ${lo} to ${hi}`);
  if (count('wisp') !== wisps) throw new Error(`${file.name}: ${count('wisp')} wisps, not ${wisps}`);
  for (const s of starts) if (kinds.has(s)) throw new Error(`${file.name}: a seat starts on a ${kinds.get(s)}`);
  return { name: file.name, mode: file.mode, radius: R, hexes, links, starts };
}

const MAPS_DIR = fileURLToPath(new URL('../maps/', import.meta.url));

let loaded: Record<Mode, Fen[]> | null = null;

/** Every map in maps/, by mode, in name order. */
export function maps(): Record<Mode, Fen[]> {
  if (loaded) return loaded;
  const out: Record<Mode, Fen[]> = { duel: [], fen: [] };
  for (const f of readdirSync(MAPS_DIR).filter((f) => f.endsWith('.json')).sort()) {
    const fen = build(JSON.parse(readFileSync(MAPS_DIR + f, 'utf8')) as MapFile);
    out[fen.mode].push(fen);
  }
  loaded = out;
  return out;
}

/** The map a match plays on: picked by its name, so a gate finishing a match after a crash picks the same one. */
export function mapFor(mode: Mode, match: string): Fen {
  const all = maps()[mode];
  let h = 0;
  for (const c of match) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return all[h % all.length];
}

export function mapNamed(name: string): Fen {
  const m = [...maps().duel, ...maps().fen].find((f) => f.name === name);
  if (!m) throw new Error(`no map ${name}`);
  return m;
}
