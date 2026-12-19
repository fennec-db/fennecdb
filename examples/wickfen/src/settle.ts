// The settle: a match over, its places and points into the lobby's season
// in one block, under one idempotency key a match. Either bellhouse may
// settle it, and both may at once: the batch is the same bytes from each
// -- the keepers by seat, the season the month of the last bell on the
// server's clock -- so the second is the first's answer replayed, or, once
// the key has lapsed, refused by its own guard ('settled already'). Then
// the change it landed at -- the batch's answer names it, `seq` and the
// `history` it is a change of -- goes into the match row, where the result
// screen reads it and asks the leaderboard for nothing older (`{ after }`).
import type { FennecHttp, Position } from '@fennecdb/web/client';
import type { Mode } from './maps.ts';
import { places } from './model.ts';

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
 * Settles `match` into the lobby, `lobby` a client under the settle token:
 * the position the settle landed at, or -- settled already, its key lapsed
 * -- the lobby's position now, which is after it. The client sends the
 * batch again under its key after a reset or a lost answer, and after a
 * 503 or 429 its wait: the second send is the first one's answer
 * (`replayed`), never a second write.
 */
export async function settle(
  lobby: FennecHttp,
  match: string,
  season: string,
  rows: Placed[],
  signal?: AbortSignal,
): Promise<{ position: Position; replayed: boolean; already: boolean }> {
  try {
    const a = await lobby.batch(settleLines(match, season, rows), { idempotencyKey: `settle-${match}`, signal });
    return { position: named(a, `settle ${match}`), replayed: a.replayed, already: false };
  } catch (e) {
    if ((e as { status?: number }).status !== 412) throw e;
    // Settled by a send whose answer is gone: any change of the lobby's
    // from now is after it. A batch sent home names the lobby's position.
    const now = await lobby.batch([['get matches select phase where name = $1', [match]]], { signal });
    return { position: named(now, "the lobby's position"), replayed: false, already: true };
  }
}

/** The position an answer names; one that names none is no settle's. */
function named(a: { seq: number | null; history: string | null }, what: string): Position {
  if (a.seq === null) throw new Error(`${what}: the answer names no position`);
  return { seq: a.seq, history: a.history };
}
