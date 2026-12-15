// Rookery's HTTP server: the page and its modules, and a small API --
// join a room, refresh a token, make a room. A plain node:http server, as
// saas's: it holds the signing secret and nothing else of value, so a
// framework would add a runtime and a build for no gain.
//
// It never reads or writes a board. The page talks to the router itself,
// on the router's own origin (CORS), so the database gets the browser's six
// HTTP/1.1 connections to itself (G1); the CSP names the router as the one
// place a script may connect to beside this origin.
import { createHash, randomBytes } from 'node:crypto';
import { createReadStream, existsSync, readFileSync, statSync } from 'node:fs';
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { createRequire } from 'node:module';
import { dirname, extname, join, normalize } from 'node:path';
import { ROOT, type Config } from './config.ts';
import { colorOf, RoomError, Rooms, SLUG } from './rooms.ts';
import { openSeat, personToken, roomTenant, sealSeat, type Seat } from './tokens.ts';

const PUBLIC = join(ROOT, 'public');
const require_ = createRequire(import.meta.url);
const WEB = dirname(require_.resolve('@fennecdb/web/client'));
const DIFF3 = require_.resolve('node-diff3').replace(/\.[cm]?js$/, '.mjs');
const VENDOR: Record<string, string> = {
  'fennec.js': join(WEB, 'fennec.js'),
  'builder.js': join(WEB, 'builder.js'),
  'http.js': join(WEB, 'http.js'),
  'fennec.wasm': join(WEB, 'fennec.wasm'),
  'diff3.mjs': existsSync(DIFF3) ? DIFF3 : join(dirname(DIFF3), 'diff3.mjs'),
};

const TYPES: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.wasm': 'application/wasm',
  '.json': 'application/json',
};

/** Pages the one shell answers: the lobby and a board. */
const PAGES = /^\/(?:$|r\/[a-z0-9-]+(?:\/b\/[A-Za-z0-9._-]+)?\/?$)/;

const MAX_BODY = 16 * 1024;

/** Wrong join codes an address may send a minute; past it, 429. */
const JOIN_TRIES = 10;

/**
 * The page's import map is the one inline script, allowed by its hash: it
 * names `@fennecdb/web` and `node-diff3` for the browser as Node resolves
 * them, so the tests import the page's own modules.
 */
const IMPORT_MAP = (() => {
  const m = /<script type="importmap">([\s\S]*?)<\/script>/.exec(readFileSync(join(PUBLIC, 'index.html'), 'utf8'));
  return m ? `'sha256-${createHash('sha256').update(m[1]).digest('base64')}'` : '';
})();

export function csp(cfg: Config): string {
  return [
    "default-src 'self'",
    `script-src 'self' 'wasm-unsafe-eval' ${IMPORT_MAP}`,
    `connect-src 'self' ${new URL(cfg.publicRouterUrl).origin}`,
    "style-src 'self'",
    "img-src 'self' data: blob:",
    "worker-src 'self'",
    "object-src 'none'",
    "base-uri 'none'",
    "form-action 'self'",
    "frame-ancestors 'none'",
  ].join('; ');
}

function json(res: ServerResponse, status: number, body: unknown, headers: Record<string, string> = {}) {
  res.writeHead(status, { 'content-type': 'application/json', 'cache-control': 'no-store', ...headers });
  res.end(JSON.stringify(body));
}

async function readJson(req: IncomingMessage): Promise<Record<string, unknown>> {
  let size = 0;
  const parts: Buffer[] = [];
  for await (const c of req) {
    size += (c as Buffer).length;
    if (size > MAX_BODY) throw new RoomError(413, 'body too large');
    parts.push(c as Buffer);
  }
  try {
    const v = JSON.parse(Buffer.concat(parts).toString() || '{}');
    return v && typeof v === 'object' && !Array.isArray(v) ? v : {};
  } catch {
    throw new RoomError(400, 'the body is not JSON');
  }
}

const str = (v: unknown, max: number): string => (typeof v === 'string' ? v.trim().slice(0, max) : '');

function cookies(req: IncomingMessage): Map<string, string> {
  const m = new Map<string, string>();
  for (const part of String(req.headers.cookie ?? '').split(';')) {
    const i = part.indexOf('=');
    if (i > 0) m.set(part.slice(0, i).trim(), part.slice(i + 1).trim());
  }
  return m;
}

export function rookeryServer(cfg: Config, rooms: Rooms, server: Server = createServer()): Server {
  const secure = cfg.insecureCookies ? '' : '; Secure';
  const shell = csp(cfg);
  const tries = new Map<string, { n: number; since: number }>();

  const seatCookie = (slug: string) => `rookery_${slug.replace(/-/g, '_')}`;

  function file(res: ServerResponse, path: string, cache: string) {
    if (!existsSync(path) || !statSync(path).isFile()) return json(res, 404, { error: 'not found' });
    res.writeHead(200, {
      'content-type': TYPES[extname(path)] ?? 'application/octet-stream',
      'cache-control': cache,
      'x-content-type-options': 'nosniff',
      'content-security-policy': shell,
      'referrer-policy': 'no-referrer',
    });
    createReadStream(path).pipe(res);
  }

  /** A wrong code counts against the address; true while it may try again. */
  function mayTry(ip: string): boolean {
    const t = tries.get(ip);
    if (!t || Date.now() - t.since > 60_000) return true;
    return t.n < JOIN_TRIES;
  }
  function missed(ip: string) {
    const t = tries.get(ip);
    if (!t || Date.now() - t.since > 60_000) tries.set(ip, { n: 1, since: Date.now() });
    else t.n++;
  }

  function issue(res: ServerResponse, slug: string, seat: Seat, setCookie: boolean) {
    const headers: Record<string, string> = {};
    if (setCookie) {
      headers['set-cookie'] = `${seatCookie(slug)}=${sealSeat(seat, cfg.cookieSecret)}; Path=/api; HttpOnly; SameSite=Strict; Max-Age=${30 * 86400}${secure}`;
    }
    json(res, 200, {
      room: slug,
      tenant: roomTenant(slug),
      router: cfg.publicRouterUrl,
      sub: seat.sub,
      name: seat.name,
      color: seat.color,
      token: personToken(cfg.jwtSecret, slug, seat.sub, seat.name, cfg.tokenTtl),
      ttl: cfg.tokenTtl,
    }, headers);
  }

  async function handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = new URL(req.url ?? '/', 'http://x');
    const path = url.pathname;
    const ip = req.socket.remoteAddress ?? 'unknown';

    if (req.method === 'GET' || req.method === 'HEAD') {
      if (PAGES.test(path)) return file(res, join(PUBLIC, 'index.html'), 'no-cache');
      if (path === '/sw.js') return file(res, join(PUBLIC, 'sw.js'), 'no-cache');
      if (path.startsWith('/vendor/')) {
        const v = VENDOR[path.slice('/vendor/'.length)];
        return v ? file(res, v, 'no-cache') : json(res, 404, { error: 'not found' });
      }
      if (path === '/api/config') return json(res, 200, { router: cfg.publicRouterUrl });
      const p = normalize(join(PUBLIC, path));
      if (p.startsWith(PUBLIC) && !path.includes('..')) return file(res, p, 'no-cache');
      return json(res, 404, { error: 'not found' });
    }
    if (req.method !== 'POST') return json(res, 405, { error: 'method not allowed' });
    const body = await readJson(req);

    // Join: the code against its hash, the person into the room's `people`,
    // a cookie keeping who they are there, and a 10-minute token.
    if (path === '/api/join') {
      const slug = str(body.room, 40);
      const code = str(body.code, 100);
      const name = str(body.name, 40);
      if (!name) throw new RoomError(400, 'a name, please');
      if (!mayTry(ip)) throw new RoomError(429, 'too many wrong codes from here: wait a minute');
      const room = await rooms.check(slug, code);
      if (!room) {
        missed(ip);
        throw new RoomError(403, 'no room by that name and code');
      }
      const had = openSeat(cookies(req).get(seatCookie(slug)), cfg.cookieSecret);
      const sub = had?.sub ?? `p-${randomBytes(9).toString('base64url')}`;
      const seat = { sub, name, color: had?.color ?? colorOf(sub) };
      await rooms.seat(slug, seat.sub, seat.name, seat.color);
      return issue(res, slug, seat, true);
    }

    // A fresh token for the seat the cookie holds: the page's tokenProvider.
    if (path === '/api/token') {
      const slug = str(body.room, 40);
      if (!SLUG.test(slug)) throw new RoomError(400, 'no such room');
      const seat = openSeat(cookies(req).get(seatCookie(slug)), cfg.cookieSecret);
      if (!seat) throw new RoomError(401, 'join the room first');
      return issue(res, slug, seat, false);
    }

    // A new room: a tenant of its own, on the plan's quota.
    if (path === '/api/rooms') {
      const slug = str(body.room, 40);
      const name = str(body.name, 60) || slug;
      const code = randomBytes(6).toString('base64url');
      await rooms.create(slug, name, code);
      return json(res, 201, { room: slug, code });
    }
    return json(res, 404, { error: 'not found' });
  }

  server.on('request', (req: IncomingMessage, res: ServerResponse) => {
    handle(req, res).catch((e: unknown) => {
      const status = e instanceof RoomError ? e.status : 500;
      if (status === 500) console.error(e);
      if (!res.headersSent) json(res, status, { error: status === 500 ? 'internal error' : (e as Error).message });
      else res.end();
    });
  });
  return server;
}

export async function startApp(cfg: Config, listen: number | Server = 3000): Promise<{ rooms: Rooms; server: Server; url: string }> {
  const rooms = new Rooms(cfg);
  await rooms.home();
  const server = rookeryServer(cfg, rooms, typeof listen === 'number' ? undefined : listen);
  if (typeof listen === 'number') await new Promise<void>((r) => server.listen(listen, '127.0.0.1', r));
  const at = server.address();
  const url = typeof at === 'object' && at ? `http://127.0.0.1:${at.port}` : cfg.origin;
  return { rooms, server, url };
}
