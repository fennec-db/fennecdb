// Where a process that runs beside a cluster finds it: the environment
// (WICKFEN_ROUTER, WICKFEN_EAST, WICKFEN_ROUTER_TOKEN, WICKFEN_KEYS), else the
// data/cluster.json `npm run cluster` wrote.
import { existsSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { loadOrMakeKey } from './jwt.ts';
import { Tokens } from './tokens.ts';

export const CLUSTER_FILE = fileURLToPath(new URL('../data/cluster.json', import.meta.url));

export function fromEnv(): { router: string; east?: string; routerToken: string; tokens: Tokens } {
  const saved = existsSync(CLUSTER_FILE)
    ? (JSON.parse(readFileSync(CLUSTER_FILE, 'utf8')) as { router: string; east?: string; routerToken: string; keys: string })
    : null;
  const router = process.env.WICKFEN_ROUTER ?? saved?.router;
  const east = process.env.WICKFEN_EAST ?? saved?.east;
  const routerToken = process.env.WICKFEN_ROUTER_TOKEN ?? saved?.routerToken;
  const keys = process.env.WICKFEN_KEYS ?? saved?.keys;
  if (!router || !routerToken || !keys) throw new Error('no cluster: run `npm run cluster` first, or set WICKFEN_ROUTER, WICKFEN_ROUTER_TOKEN and WICKFEN_KEYS');
  return { router, east, routerToken, tokens: new Tokens(loadOrMakeKey(keys)) };
}
