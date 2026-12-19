// Wickfen's HTTP server: the page and its scripts, guest sessions, the
// tokens, and /db/, a pipe to the router for the browser. Its job is small
// on purpose: it holds the signing key, and everything the game does goes
// to fennecdb under the player's own token, held there to policy.txt. There
// is no game server: the rules are the match's statements.
//
// /db/ keeps the page on one origin, held to it by the CSP's
// `connect-src 'self'`, and the router off the public network, as
// examples/saas does. Accounts are not this example's subject: a name
// makes a guest session (saas shows sign-up and sessions).
//
// /east/ is the same pipe to router E, the router standing in region east:
// a page watching from abroad reads through it, its marked reads answered
// by the match's read replica in east, which this server places on the
// first spectator there (`PUT /_shard/tenants/<m>/read-replicas/east`,
// under the router's token, for that one call). The match it places is
// the one the lobby lists under that name, never a name a request made up.
import { randomBytes } from 'node:crypto';
import { createReadStream, existsSync, readFileSync, statSync } from 'node:fs';
import { createServer, request as httpRequest, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { createRequire } from 'node:module';
import { dirname, join, normalize } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { connect } from '@fennecdb/web/client';
import { MODES, type Mode } from './maps.ts';
import type { Tokens } from './tokens.ts';

const PUBLIC = fileURLToPath(new URL('../public/', import.meta.url));
const FENNEC_WEB = dirname(createRequire(import.meta.url).resolve('@fennecdb/web'));
const VENDOR = new Set(['fennec.js', 'builder.js', 'http.js', 'client.js', 'fennec.wasm']);
const COOKIE = 'wickfen_sid';

/**
 * What the page imports from the client it is served (`/vendor/fennec/`)
 * that this client does not export, each as `name (file)`. The page is this
 * checkout's, and wants this checkout's client: a plain `npm install` puts
 * the published `@fennecdb/web` in its place, 0.2.0 has no `unpersist`, and
 * the page's module never loaded -- M9 waited 30 s for a board, saying
 * nothing (19 December). CI serves a pack of this checkout's `web/`.
 */
export async function clientLacks(page = readFileSync(join(PUBLIC, 'app.js'), 'utf8'), web = FENNEC_WEB): Promise<string[]> {
  const lacks: string[] = [];
  for (const [, names, file] of page.matchAll(/^import\s*\{([^}]*)\}\s*from\s*'\/vendor\/fennec\/([\w.]+\.js)'/gm)) {
    const served: Record<string, unknown> = await import(pathToFileURL(join(web, file)).href).catch(() => ({}));
    for (const name of names.split(',').map((n) => n.trim().split(/\s+as\s+/)[0])) if (name && !(name in served)) lacks.push(`${name} (${file})`);
  }
  return lacks;
}

const LACKS = await clientLacks();

/** Throws, naming what the page would miss, unless the client served is one the page loads with. */
export function pageServable(): void {
  if (!LACKS.length) return;
  const { version } = JSON.parse(readFileSync(join(FENNEC_WEB, 'package.json'), 'utf8')) as { version: string };
  throw new Error(
    `the page imports ${LACKS.join(', ')}, which the client it would be served lacks (@fennecdb/web ${version} at ${FENNEC_WEB}): ` +
      'this checkout\'s page wants this checkout\'s client, `npm install --no-save ../../web` (README, "Run it")',
  );
}

/** What a request to the database may carry through /db/, and an answer back. */
const PASS_UP = ['authorization', 'content-type', 'accept', 'idempotency-key', 'fennec-wait', 'fennec-after', 'fennec-history', 'fennec-read'];
const PASS_DOWN = ['content-type', 'fennec-read', 'fennec-seq', 'fennec-history', 'fennec-quota', 'retry-after', 'idempotent-replayed', 'cache-control', 'etag'];

export interface ServerOptions {
  router: string;
  /** Router E, standing in east: spectators abroad read through it at /east/. */
  east?: string;
  /** The router's token: placing a match's read replica in east. */
  routerToken?: string;
  tokens: Tokens;
  /** A round's length and the gather's, in ms: a keeper's token lasts the match and five minutes. */
  len: number;
  gatherMs: number;
}

interface Guest {
  sub: string;
  name: string;
}

export function wickfenServer(opts: ServerOptions, server: Server = createServer()): Server {
  pageServable();
  const sessions = new Map<string, Guest>();
  const routers: Record<string, URL> = { db: new URL(opts.router), ...(opts.east ? { east: new URL(opts.east) } : {}) };
  // A match's read replica in east, placed once: the first spectator there
  // waits for it, every one after is let through at once.
  const placed = new Map<string, Promise<void>>();
  const placeEast = (match: string): Promise<void> => {
    let p = placed.get(match);
    if (!p) {
      p = (async () => {
        const res = await fetch(`${opts.router}/_shard/tenants/${match}/read-replicas/east`, {
          method: 'PUT',
          headers: { authorization: `Bearer ${opts.routerToken}` },
          signal: AbortSignal.timeout(30_000),
        });
        await res.body?.cancel();
        if (res.status !== 201 && res.status !== 200) throw new Error(`read replica of ${match}: ${res.status}`);
      })();
      placed.set(match, p);
      p.catch(() => placed.delete(match));
    }
    return p;
  };

  const guest = (req: IncomingMessage): Guest | null => {
    const sid = /(?:^|;\s*)wickfen_sid=([A-Za-z0-9_-]{20,64})/.exec(String(req.headers.cookie ?? ''))?.[1];
    return (sid && sessions.get(sid)) || null;
  };

  async function handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    const url = new URL(req.url ?? '/', 'http://x');
    const path = url.pathname;
    const method = req.method ?? 'GET';
    securityHeaders(res);

    if (path.startsWith('/db/') || path.startsWith('/east/')) return proxy(req, res, url);
    if (method === 'GET' && (path === '/' || path === '/index.html')) return file(res, join(PUBLIC, 'index.html'));
    if (method === 'GET' && path.startsWith('/static/')) {
      const f = normalize(join(PUBLIC, path.slice('/static/'.length)));
      return f.startsWith(PUBLIC) ? file(res, f) : json(res, 404, { error: 'Not found.' });
    }
    if (method === 'GET' && path.startsWith('/vendor/fennec/')) {
      const name = path.slice('/vendor/fennec/'.length);
      return VENDOR.has(name) ? file(res, join(FENNEC_WEB, name)) : json(res, 404, { error: 'Not found.' });
    }
    if (method === 'GET' && path === '/api/session') {
      const g = guest(req);
      return g ? json(res, 200, g) : json(res, 401, { error: 'No session.' });
    }
    if (method !== 'POST' || !path.startsWith('/api/')) return json(res, 404, { error: 'Not found.' });

    // A write from another origin is refused, and the API takes JSON
    // alone, which a cross-site form cannot send.
    const origin = req.headers.origin;
    if (origin && origin !== `http://${req.headers.host}` && origin !== `https://${req.headers.host}`) {
      return json(res, 403, { error: 'Cross-origin request refused.' });
    }
    if (!String(req.headers['content-type'] ?? '').startsWith('application/json')) {
      return json(res, 415, { error: 'Send JSON.' });
    }
    const body = (await readJson(req)) as Record<string, unknown> | null;

    if (path === '/api/session') {
      const name = String(body?.name ?? '').trim();
      if (!/^[\p{L}\p{N}][\p{L}\p{N} '.-]{0,23}$/u.test(name)) {
        return json(res, 400, { error: 'A name of 1 to 24 letters, digits, spaces or . \' -' });
      }
      const sid = randomBytes(24).toString('base64url');
      const g = { sub: `p-${randomBytes(8).toString('hex')}`, name };
      sessions.set(sid, g);
      res.appendHeader('set-cookie', `${COOKIE}=${sid}; Path=/; HttpOnly; SameSite=Strict; Max-Age=86400`);
      return json(res, 200, g);
    }

    if (path === '/api/token') {
      const g = guest(req);
      if (!g) return json(res, 401, { error: 'No session.' });
      const match = body?.match;
      if (match === undefined) return json(res, 200, { token: opts.tokens.player(g.sub, g.name), ...g });
      if (typeof match !== 'string' || !/^m-[0-9a-f]{12}$/.test(match)) return json(res, 400, { error: 'Not a match.' });
      // A keeper's token only for a seat the lobby gave this guest.
      const lobby = connect(`${opts.router}/t/lobby`, { token: opts.tokens.gate() });
      const t = await lobby.rows("get tickets select mode where player = $1 and match = $2 and state = 'joined'", [g.sub, match]);
      if (!t.length) return json(res, 403, { error: 'Not a keeper of this match.' });
      const mode = t[0].mode as Mode;
      const ttl = Math.ceil((opts.gatherMs + MODES[mode].rounds * opts.len) / 1000) + 300;
      return json(res, 200, { token: opts.tokens.keeper(g.sub, g.name, match, ttl), ...g });
    }

    if (path === '/api/watch') {
      // Any visitor may watch a match the lobby lists: a spectator's token,
      // and from east the match's read replica there, placed on the first
      // visit. No session: watching needs no name.
      const asked = body?.match;
      if (typeof asked !== 'string' || !/^m-[0-9a-f]{12}$/.test(asked)) return json(res, 400, { error: 'Not a match.' });
      const lobby = connect(`${opts.router}/t/lobby`, { token: opts.tokens.gate() });
      const [m] = (await lobby.rows("get matches select name where name = $1 and phase != 'deleted'", [asked])) as { name: string }[];
      if (!m) return json(res, 404, { error: 'No such match: it may have ended an hour ago.' });
      const near = body?.near === 'east' && opts.east && opts.routerToken ? 'east' : null;
      if (near) await placeEast(m.name);
      const sub = `v-${randomBytes(8).toString('hex')}`;
      return json(res, 200, { token: opts.tokens.spectator(sub, m.name), sub, match: m.name, near, db: `/${near ? 'east' : 'db'}/t/${m.name}` });
    }

    return json(res, 404, { error: 'Not found.' });
  }

  /**
   * /db/t/<tenant>/... to router W and /east/t/<tenant>/... to router E,
   * as it came: the lobby or a match, the request's own Authorization, the
   * answer streamed back -- a subscription included.
   */
  function proxy(req: IncomingMessage, res: ServerResponse, url: URL) {
    const m = /^\/(db|east)\/t\/(lobby|m-[0-9a-f]{12})(\/[A-Za-z0-9_/]*)$/.exec(url.pathname);
    const router = m && routers[m[1]];
    if (!m || !router || !['GET', 'POST', 'PATCH', 'DELETE', 'HEAD'].includes(req.method ?? '')) {
      return json(res, 404, { error: 'Not found.' });
    }
    const headers: Record<string, string> = {};
    for (const h of PASS_UP) {
      const v = req.headers[h];
      if (typeof v === 'string') headers[h] = v;
    }
    if (req.headers['content-length']) headers['content-length'] = String(req.headers['content-length']);
    const up = httpRequest(
      { host: router.hostname, port: router.port, method: req.method, path: `/t/${m[2]}${m[3]}${url.search}`, headers },
      (r) => {
        const out: Record<string, string> = {};
        for (const h of PASS_DOWN) {
          const v = r.headers[h];
          if (typeof v === 'string') out[h] = v;
        }
        res.writeHead(r.statusCode ?? 502, out);
        if (out['content-type']?.startsWith('text/event-stream')) res.flushHeaders();
        r.pipe(res);
      },
    );
    up.on('error', () => {
      if (!res.headersSent) json(res, 502, { error: 'The fen could not be reached. Try again.' });
      else res.destroy();
    });
    res.on('close', () => up.destroy());
    req.pipe(up);
  }

  return server.on('request', (req: IncomingMessage, res: ServerResponse) => {
    handle(req, res).catch((e) => {
      console.error(e);
      if (!res.headersSent) json(res, 500, { error: 'Something went wrong on our side. Try again.' });
      else res.destroy();
    });
  });
}

function securityHeaders(res: ServerResponse) {
  // 'wasm-unsafe-eval': the page compiles fennec.wasm, its replica.
  res.setHeader(
    'content-security-policy',
    "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self' data:; " +
      "connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'",
  );
  res.setHeader('x-content-type-options', 'nosniff');
  res.setHeader('referrer-policy', 'no-referrer');
  res.setHeader('cross-origin-opener-policy', 'same-origin');
}

function json(res: ServerResponse, status: number, body: unknown) {
  res.writeHead(status, { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store' });
  res.end(JSON.stringify(body));
}

const TYPES: Record<string, string> = {
  html: 'text/html; charset=utf-8',
  js: 'text/javascript; charset=utf-8',
  css: 'text/css; charset=utf-8',
  svg: 'image/svg+xml',
  wasm: 'application/wasm',
};

function file(res: ServerResponse, f: string) {
  if (!existsSync(f) || !statSync(f).isFile()) return json(res, 404, { error: 'Not found.' });
  res.writeHead(200, { 'content-type': TYPES[f.split('.').pop() ?? ''] ?? 'application/octet-stream', 'cache-control': 'no-cache' });
  createReadStream(f).pipe(res);
}

async function readJson(req: IncomingMessage): Promise<unknown> {
  let size = 0;
  const parts: Buffer[] = [];
  for await (const c of req) {
    size += (c as Buffer).length;
    if (size > 4096) return null;
    parts.push(c as Buffer);
  }
  try {
    return JSON.parse(Buffer.concat(parts).toString() || 'null');
  } catch {
    return null;
  }
}
