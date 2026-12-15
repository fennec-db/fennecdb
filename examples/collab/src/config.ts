// Rookery's settings, from the environment with development defaults.
// The secrets are made once into data/ and kept, so a restart keeps every
// cookie and token good; a deployment hands its own through the environment.
import { randomBytes } from 'node:crypto';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

export const ROOT = fileURLToPath(new URL('..', import.meta.url));
export const POLICY_FILE = join(ROOT, 'policy.txt');
export const ROOM_SCHEMA = join(ROOT, 'schema/room.fennecql');
export const HOME_SCHEMA = join(ROOT, 'schema/rookery.fennecql');

/** A plan's quota, as `PUT /_shard/tenants/<t>` takes it. */
export interface Quota {
  streams: number;
  writes: number;
  bytes: number;
  rows: number;
}

/**
 * "workshop", for 60 people at two streams each. `writes` counts rows a
 * second, a binding's feed line included, so a drop, an edit and a dot are
 * two rows each and a cursor beat one: 2 500 lets a reveal of 1 000 drafts
 * or a group move of 100 cards through without stalling the room (a reveal
 * of 2 000 under 600 left every write 429 for 2.3 s). `streams` sits under
 * the node's ceiling only because the nodes run `--http-max-streams 0`.
 */
export const WORKSHOP: Quota = { streams: 160, writes: 2500, bytes: 256 * 1024 * 1024, rows: 200_000 };

/** The largest group move or paste the page sends: a card is two rows and one binding run. */
export const GROUP_CAP = 100;

export interface Config {
  /** Where the page is served, as a browser names it: the CORS origin the router allows. */
  origin: string;
  /** The router as the app reaches it. */
  routerUrl: string;
  /** The router as the page reaches it: its own origin, so its six connections are the database's. */
  publicRouterUrl: string;
  /** HS256 key the app signs with and every node checks with (--jwt-secret-file). */
  jwtSecret: string;
  /** Signs the HttpOnly cookie that keeps a person's `sub` in a room. */
  cookieSecret: string;
  shardToken: string;
  operatorToken: string;
  insecureCookies: boolean;
  plan: Quota;
  /** Person tokens' life in seconds: short, refreshed by the page's tokenProvider. */
  tokenTtl: number;
}

/** A secret kept in `file`, made the first time. */
export function keptSecret(file: string): string {
  if (existsSync(file)) return readFileSync(file, 'utf8').trim();
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const s = randomBytes(32).toString('hex');
  writeFileSync(file, s, { mode: 0o600 });
  return s;
}

export function config(over: Partial<Config> & { dataDir?: string } = {}): Config {
  const env = process.env;
  const dataDir = over.dataDir ?? join(ROOT, 'data/dev');
  const routerUrl = env.ROOKERY_ROUTER ?? 'http://127.0.0.1:7700';
  const { dataDir: _d, ...rest } = over;
  return {
    origin: env.ROOKERY_ORIGIN ?? 'http://127.0.0.1:3000',
    routerUrl,
    publicRouterUrl: env.ROOKERY_PUBLIC_ROUTER ?? routerUrl,
    jwtSecret: env.ROOKERY_JWT_SECRET ?? keptSecret(join(dataDir, 'jwt.secret')),
    cookieSecret: env.ROOKERY_COOKIE_SECRET ?? keptSecret(join(dataDir, 'cookie.secret')),
    shardToken: env.ROOKERY_SHARD_TOKEN ?? 'rookery-dev-shard',
    operatorToken: env.ROOKERY_OPERATOR_TOKEN ?? 'rookery-dev-operator',
    insecureCookies: env.ROOKERY_INSECURE_COOKIES ? env.ROOKERY_INSECURE_COOKIES !== '0' : !(env.ROOKERY_ORIGIN ?? '').startsWith('https:'),
    plan: WORKSHOP,
    tokenTtl: 600,
    ...rest,
  };
}
