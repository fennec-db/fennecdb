// The settle: a match over, its places and points into the lobby's season
// in one block, under one idempotency key a match. Either bellhouse may
// settle it, and both may at once: the batch is the same bytes from each
// -- the keepers by seat, the season the month of the last bell on the
// server's clock -- so the second is the first's answer replayed, or, once
// the key has lapsed, refused by its own guard ('settled already'). Then
// the change it landed at goes into the match row, where the result screen
// reads it and asks the leaderboard for nothing older.
import type { Mode } from './maps.ts';
import { places } from './model.ts';
import { keyedBatch, type Position } from './position.ts';

export interface Placed {
  keeper: string;
  name: string;
  score: number;
  place: number;
  points: number;
  win: number;
}

/**
 * Points by place: a fen pays 5, 3, 1 and 0, tied keepers each taking the
 * points of the place they share; a duel pays 3 to its winner, and 1 to
 * each keeper in a tie.
 */
export function pointsFor(mode: Mode, place: number, tied: boolean): number {
  if (mode === 'duel') return place === 1 ? (tied ? 1 : 3) : 0;
  return [5, 3, 1, 0][place - 1] ?? 0;
}

/** Each keeper's place and points, by seat, from the scores `standings` gave (a keeper with no lantern lit scores 0). */
export function placed(mode: Mode, keepers: { sub: string; name: string }[], standings: { owner: string; score: number }[]): Placed[] {
  const scores = new Map(keepers.map((k) => [k.sub, 0]));
  for (const s of standings) if (scores.has(s.owner)) scores.set(s.owner, s.score);
  const ranked = places(scores);
  return keepers.map((k) => {
    const r = ranked.find((x) => x.keeper === k.sub)!;
    const tied = ranked.filter((x) => x.place === r.place).length > 1;
    return { keeper: k.sub, name: k.name, score: r.score, place: r.place, points: pointsFor(mode, r.place, tied), win: r.place === 1 && !tied ? 1 : 0 };
  });
}

/** The settle's statements: the match moved to settled once, then each keeper's rating and result. */
export function settleLines(match: string, season: string, rows: Placed[]): [string, unknown[]][] {
  return [
    ["set matches {phase: 'settled', ended: now()} where name = $1 and phase = 'playing' require 1 else 'settled already'", [match]],
    ...rows.flatMap((p): [string, unknown[]][] => [
      ['put ratings {player: $1, name: $2, season: $3, points: 0, wins: 0, played: 0} if absent', [p.keeper, p.name, season]],
      ['set ratings {points: points + $1, wins: wins + $2, played: played + 1} where player = $3 and season = $4 require 1', [p.points, p.win, p.keeper, season]],
      ['insert results {match: $1, player: $2, place: $3, score: $4, points: $5, at: now()}', [match, p.keeper, p.place, p.score, p.points]],
    ]),
  ];
}

/**
 * Settles `match` into the lobby at `lobbyUrl` under the settle token: the
 * position the settle landed at, or -- settled already, its key lapsed --
 * the lobby's position now, which is after it.
 */
export async function settle(
  lobbyUrl: string,
  token: string,
  match: string,
  season: string,
  rows: Placed[],
  signal?: AbortSignal,
): Promise<{ position: Position; replayed: boolean; already: boolean }> {
  const a = await keyedBatch(lobbyUrl, token, settleLines(match, season, rows), `settle-${match}`, { signal });
  if (a.status === 200 && a.position) return { position: a.position, replayed: a.replayed, already: false };
  if (a.status === 412) {
    // Settled by a send whose answer is gone: any change of the lobby's
    // from now is after it. A read in a batch names the lobby's position.
    const now = await keyedBatch(lobbyUrl, token, [['get matches select phase where name = $1', [match]]], null, { signal });
    if (now.status === 200 && now.position) return { position: now.position, replayed: false, already: true };
    throw Object.assign(new Error(`the lobby's position: ${now.status} ${JSON.stringify(now.body)}`), { status: now.status });
  }
  throw Object.assign(new Error(`settle ${match}: ${a.status} ${JSON.stringify(a.body)}`), { status: a.status });
}
