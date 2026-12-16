// What every test file shares: a cluster of its own over a new directory
// (every process on a port the system picks, found by its `listening on:`
// line), the operator's and the router's clients, and a match made as the
// gate makes one.
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { connect, type FennecHttp } from '@fennecdb/web/client';
import { Cluster, MATCH_SCHEMA } from '../src/cluster.ts';
import { MATCH_QUOTA, newMatchName, seedStatements } from '../src/gate.ts';
import { MODES, mapNamed, type Fen, type Mode } from '../src/maps.ts';

export const OPERATOR = 'wickfen-test-operator-0123456789abcdef';
export const ROUTER = 'wickfen-test-router-0123456789abcdef01';

export interface Harness {
  cluster: Cluster;
  router: string;
  /** The operator's client on tenant `t`: every rule passed by. */
  op(t: string): FennecHttp;
  /** A client on tenant `t` under `token`, which never retries: a test counts what it sent. */
  as(t: string, token: string): FennecHttp;
  /** A match made and seeded as the gate does, its keepers `k1`.. unless named. */
  match(o?: MatchSpec): Promise<MadeTest>;
  stop(): Promise<void>;
}

export interface MatchSpec {
  mode?: Mode;
  map?: string;
  keepers?: string[];
  len?: number;
  last?: number;
  gatherMs?: number;
  /** Also list it in the lobby's `matches`, as the gate does: the bellhouses ring what is listed. */
  listed?: boolean;
  /** The node it is made on: the router's pick in west unless given. */
  node?: string;
}

export interface MadeTest {
  name: string;
  fen: Fen;
  keepers: string[];
  len: number;
  last: number;
}

export interface HarnessOptions {
  nodes?: number;
  requestRate?: number;
  policy?: string;
  /** Region east: node e1 and router E. */
  east?: boolean;
  /** A failover copy of every tenant, and the lease the router fails a node over on. */
  replicas?: boolean;
  lease?: number;
  sync?: string;
}

export async function harness(o: HarnessOptions = {}): Promise<Harness> {
  const dir = mkdtempSync(join(tmpdir(), 'wickfen-'));
  const cluster = new Cluster({
    dir,
    nodes: o.nodes ?? 1,
    requestRate: o.requestRate,
    policy: o.policy,
    east: o.east,
    replicas: o.replicas,
    lease: o.lease,
    sync: o.sync,
    operatorToken: OPERATOR,
    routerToken: ROUTER,
  });
  try {
    await cluster.start();
  } catch (e) {
    await cluster.stop();
    throw e;
  }
  const router = cluster.routerUrl;
  const op = (t: string) => connect(`${router}/t/${t}`, { token: OPERATOR, retry: false });
  const as = (t: string, token: string) => connect(`${router}/t/${t}`, { token, retry: false });
  return {
    cluster,
    router,
    op,
    as,
    async match(s: MatchSpec = {}) {
      const mode = s.mode ?? 'duel';
      const fen = mapNamed(s.map ?? (mode === 'duel' ? 'duel-eye' : 'fen-cross'));
      const keepers = s.keepers ?? Array.from({ length: MODES[mode].keepers }, (_, i) => `k${i + 1}`);
      const name = newMatchName();
      const put = await cluster.shard('PUT', `/_shard/tenants/${name}`, { schema: MATCH_SCHEMA, quota: MATCH_QUOTA, ...(s.node ? { node: s.node } : { region: 'west' }) });
      if (put.status !== 201) throw new Error(`PUT ${name}: ${put.status} ${await put.text()}`);
      const len = s.len ?? 600_000;
      const last = s.last ?? MODES[mode].rounds;
      const seed = connect(`${router}/t/${name}`, { token: cluster.tokens.seed(name) });
      await seed.batch(
        seedStatements(fen, { mode, len, last, gatherMs: s.gatherMs ?? 0 }, keepers.map((k) => ({ sub: k, name: k.toUpperCase() }))) as never,
      );
      if (s.listed) {
        await op('lobby').run("insert matches {name: $1, mode: $2, map: $3, phase: 'playing', keepers: $4, started: now()}", [
          name, mode, fen.name, keepers,
        ]);
      }
      return { name, fen, keepers, len, last };
    },
    async stop() {
      await cluster.stop();
      rmSync(dir, { recursive: true, force: true });
    },
  };
}

/** The status a request was refused with, or 200. */
export async function status(p: Promise<unknown>): Promise<number> {
  try {
    await p;
    return 200;
  } catch (e) {
    const s = (e as { status?: number }).status;
    if (s === undefined) throw e;
    return s;
  }
}

/** The refusal `p` ends in: its status and the statement's reason. */
export async function refusal(p: Promise<unknown>): Promise<{ status: number; reason?: string }> {
  try {
    await p;
    return { status: 200 };
  } catch (e) {
    const { status: s, reason } = e as { status?: number; reason?: string };
    if (s === undefined) throw e;
    return reason === undefined ? { status: s } : { status: s, reason };
  }
}

/** A small seeded random: the same games every run. */
export function seeded(seed: number): () => number {
  let s = seed >>> 0 || 1;
  return () => {
    s ^= s << 13;
    s ^= s >>> 17;
    s ^= s << 5;
    return (s >>> 0) / 2 ** 32;
  };
}
