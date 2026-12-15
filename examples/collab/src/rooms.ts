// Rooms: each a tenant of its own (`r-<slug>`), placed by the router on the
// node with the fewest bytes, with the plan's quota; and the app's own
// tenant (`rookery`) listing them with their join codes' hashes.
//
// The app never reads or writes a board. It provisions a room with the
// router's token, and at a join writes the person into `people` with the
// room's app token -- which policy.txt lets touch `people` alone -- so no
// request it serves can leak a draft.
import { createHash, timingSafeEqual } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { HOME_SCHEMA, ROOM_SCHEMA, type Config, type Quota } from './config.ts';
import { appToken, HOME_TENANT, roomTenant } from './tokens.ts';

export const SLUG = /^[a-z0-9][a-z0-9-]{1,30}$/;

/** The colours a person is given, by their `sub`. */
export const COLORS = ['#c2410c', '#0f766e', '#7c3aed', '#b91c1c', '#1d4ed8', '#a16207', '#be185d', '#15803d', '#0e7490', '#6d28d9', '#9a3412', '#4d7c0f'];
export const colorOf = (sub: string) => COLORS[createHash('sha256').update(sub).digest()[0] % COLORS.length];

const sha = (s: string) => createHash('sha256').update(s).digest('hex');

export class RoomError extends Error {
  constructor(
    readonly status: number,
    message: string,
  ) {
    super(message);
  }
}

export interface Answer {
  status: number;
  body: unknown;
}

export class Rooms {
  constructor(readonly cfg: Config) {}

  async #fetch(method: string, path: string, token: string, body?: unknown): Promise<Answer> {
    const res = await fetch(`${this.cfg.routerUrl}${path}`, {
      method,
      headers: { authorization: `Bearer ${token}`, ...(body === undefined ? {} : { 'content-type': 'application/json' }) },
      body: body === undefined ? undefined : JSON.stringify(body),
      signal: AbortSignal.timeout(15_000),
    });
    const text = await res.text();
    let parsed: unknown = text;
    try {
      parsed = JSON.parse(text);
    } catch {
      // an error's text
    }
    return { status: res.status, body: parsed };
  }

  /** One statement on a tenant, with the app's token for it. */
  async query(tenant: string, query: string, params: unknown[] = []): Promise<Answer> {
    return this.#fetch('POST', `/t/${tenant}/query`, appToken(this.cfg.jwtSecret, tenant), { query, params });
  }

  /** A tenant placed with its schema, unless the router already lists it. */
  async place(tenant: string, schemaFile: string, quota?: Quota): Promise<boolean> {
    const had = await this.#fetch('GET', `/_shard/tenants/${tenant}`, this.cfg.shardToken);
    if (had.status === 200) return false;
    const body: Record<string, unknown> = { schema: readFileSync(schemaFile, 'utf8') };
    if (quota) body.quota = quota;
    const r = await this.#fetch('PUT', `/_shard/tenants/${tenant}`, this.cfg.shardToken, body);
    if (r.status !== 201 && r.status !== 200) throw new RoomError(502, `placing ${tenant}: ${r.status} ${JSON.stringify(r.body)}`);
    return true;
  }

  /** The app's own tenant, once. */
  async home(): Promise<void> {
    await this.place(HOME_TENANT, HOME_SCHEMA);
  }

  /** A new room: its tenant placed on the plan's quota, and its code's hash kept. */
  async create(slug: string, name: string, code: string): Promise<void> {
    if (!SLUG.test(slug)) throw new RoomError(400, 'a room name is 2 to 31 of a-z, 0-9 and -');
    if (code.length < 6) throw new RoomError(400, 'a join code is 6 characters at least');
    const taken = await this.query(HOME_TENANT, 'get rooms select id where slug = $1 limit 1', [slug]);
    if (Array.isArray(taken.body) && taken.body.length) throw new RoomError(409, 'that room exists');
    await this.place(roomTenant(slug), ROOM_SCHEMA, this.cfg.plan);
    const r = await this.query(HOME_TENANT, 'insert rooms {slug: $1, name: $2, code_hash: $3, plan: $4, created: now()}', [slug, name, sha(code), 'workshop']);
    if (r.status === 409) throw new RoomError(409, 'that room exists');
    if (r.status !== 200) throw new RoomError(502, `rooms: ${r.status} ${JSON.stringify(r.body)}`);
  }

  /** Whether `code` opens `slug`: its SHA-256 against the kept one, in constant time. */
  async check(slug: string, code: string): Promise<{ name: string } | null> {
    if (!SLUG.test(slug)) return null;
    const r = await this.query(HOME_TENANT, 'get rooms select name, code_hash where slug = $1 limit 1', [slug]);
    const row = Array.isArray(r.body) ? (r.body[0] as { name: string; code_hash: string } | undefined) : undefined;
    if (!row) return null;
    const want = Buffer.from(row.code_hash, 'hex');
    const got = Buffer.from(sha(code), 'hex');
    return want.length === got.length && timingSafeEqual(want, got) ? { name: row.name } : null;
  }

  /** The person in the room's `people`, their name changed if they had one. */
  async seat(slug: string, sub: string, name: string, color: string): Promise<void> {
    const r = await this.query(roomTenant(slug), 'put people {sub: $1, name: $2, color: $3, joined: now()} if absent else set {name: $2}', [sub, name, color]);
    if (r.status !== 200) throw new RoomError(502, `people: ${r.status} ${JSON.stringify(r.body)}`);
  }
}
