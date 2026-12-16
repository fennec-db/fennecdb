// The tokens Rookery mints: HS256 JWTs with node:crypto alone, checked by
// every node against the same secret (--jwt-secret-file). saas shows RS256
// and a JWKS; a shared secret is the shorter path for one app and its own
// nodes.
//
//   a person   {sub, tenant: "r-<slug>", role: "person", name, exp: 10 min}
//              policy.txt over the boards their `members` rows name
//   the app    {sub: "rookery", tenant, role: "app", exp: 5 min}
//              `people` in a room at join, `rooms` in its own tenant
//
// A role on a board is a `members` row, never a claim: a change counts at
// the next statement, and taking someone off a board rotates nothing.
import { createHmac, timingSafeEqual } from 'node:crypto';

const b64 = (b: Buffer | string) => Buffer.from(b).toString('base64url');

export function signJwt(claims: Record<string, unknown>, secret: string): string {
  const head = b64(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const body = b64(JSON.stringify(claims));
  const sig = createHmac('sha256', secret).update(`${head}.${body}`).digest('base64url');
  return `${head}.${body}.${sig}`;
}

/** The claims of a token, unchecked: for tests and logs, never for a decision. */
export function peek(token: string): Record<string, unknown> {
  return JSON.parse(Buffer.from(token.split('.')[1] ?? '', 'base64url').toString());
}

const now = () => Math.floor(Date.now() / 1000);

export const roomTenant = (slug: string) => `r-${slug}`;
export const HOME_TENANT = 'rookery';

export function personToken(secret: string, slug: string, sub: string, name: string, ttl = 600): string {
  return signJwt({ sub, tenant: roomTenant(slug), role: 'person', name, iat: now(), exp: now() + ttl }, secret);
}

export function appToken(secret: string, tenant: string): string {
  return signJwt({ sub: 'rookery', tenant, role: 'app', iat: now(), exp: now() + 300 }, secret);
}

/**
 * The cookie that keeps who a browser is in a room: `<payload>.<mac>`,
 * HttpOnly, so a page's script never holds more than a 10-minute token.
 */
export interface Seat {
  sub: string;
  name: string;
  color: string;
}

export function sealSeat(seat: Seat, secret: string): string {
  const body = b64(JSON.stringify(seat));
  return `${body}.${createHmac('sha256', secret).update(body).digest('base64url')}`;
}

export function openSeat(value: string | undefined, secret: string): Seat | null {
  if (!value) return null;
  const [body, mac] = value.split('.');
  if (!body || !mac) return null;
  const want = createHmac('sha256', secret).update(body).digest();
  const got = Buffer.from(mac, 'base64url');
  if (got.length !== want.length || !timingSafeEqual(got, want)) return null;
  try {
    const s = JSON.parse(Buffer.from(body, 'base64url').toString());
    return typeof s.sub === 'string' && typeof s.name === 'string' ? s : null;
  } catch {
    return null;
  }
}
