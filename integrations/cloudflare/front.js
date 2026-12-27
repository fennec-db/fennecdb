// The Worker in front of databases kept in Durable Objects (`FennecObject`,
// object.js): `https://<host>/t/<name>/...` is the database of that name, the
// path a tenant node and fennec-shard serve one at, so a database moved to a
// server changes its clients' host and nothing else. It checks the token,
// finds the object, answers a page's preflight, and says what became of a
// request whose object was reset under it, which a stub leaves to its caller.
//
// No module here: a Worker in front of a class another script exports needs
// this file alone (`@fennecdb/cloudflare/front`).

import { BODY, Refused, answer, bodyOf, exactly, idOf, later, onlyReads, pathOf, refusal, said, unknown } from './answers.js';

/** A database's name, as a tenant node takes one (fennec-http's `check_name`), so it can move there under it. */
const NAME = /^[a-z0-9_-]{1,64}$/;

/**
 * What a refusal shows of a name that is none: all of it up to 40 characters,
 * of a longer one the first 40 and how long it is, as the server shows a
 * number it refuses (fennec-core's `num::shown`). The name is looked at before
 * the token, so whoever asked was sent back all of a path of 16 KB.
 */
const shown = (name) => (name.length > 40 ? `${name.slice(0, 40)}... (${name.length} characters)` : name);

/** The least bytes of a token a server takes past loopback, where a Worker always is: `openssl rand -hex 32`. */
const TOKEN_LEAST = 32;

/**
 * The most bytes of a body the Worker passes on, whatever the object's own
 * `limits.body` says, which is what refuses one in its words: the body is
 * held whole here, in 128 MB every request of the isolate shares.
 */
const BODY_MOST = 16 << 20;

/**
 * Whose that ceiling is, and what the object's is called: with 16 MiB alone
 * in the refusal, a body made to fit it was refused again at 1 MB. What the
 * class sets is not known here, where it may be another script's.
 */
const WHOSE = ` at the Worker in front of the database; the database's own is \`limits.body\`, ${BODY} unless its class sets it`;

/**
 * How often a request that may run twice is sent, and how long between: a
 * reset object answers its next request once it opened its database again,
 * 0.2 s at 5 MB and most of a second at 50 on Cloudflare.
 */
const TRIES = 3;
const PAUSES = [150, 600];

/**
 * The header the Worker names a signed-in user's claims in to the object, as
 * JSON: checked here, never taken from a client. Claims only take away: a
 * request with them may call a named statement and nothing else.
 */
export const CLAIMS = 'fennec-claims';

/**
 * What a page on an allowed origin is told, as a server tells it
 * (`fennec_http::cors`): every header a client may send a server, the ones an
 * object refuses among them, so the refusal reaches the page in words rather
 * than as a preflight that failed -- and `*`, for one a later release sends or
 * answers with, which takes in all but `authorization`.
 */
const CORS = {
  'access-control-allow-methods': 'GET, POST, PUT, PATCH, DELETE, OPTIONS',
  'access-control-allow-headers':
    'content-type, authorization, idempotency-key, fennec-after, fennec-history, fennec-wait, fennec-read, if-match, if-none-match, mcp-protocol-version, mcp-method, mcp-name, *',
  'access-control-expose-headers':
    'fennec-seq, fennec-history, fennec-next, idempotent-replayed, etag, x-request-id, fennec-quota, retry-after, fennec-unsent, deprecation, sunset, link, *',
  'access-control-max-age': '600',
};

/** The headers of a request the object reads or refuses; the token, cookies and the client's address stay here. */
const PASSED = /^(?:fennec-.*|if-.*|idempotency-key|content-type)$/;

/**
 * What the runtime throws for a request it never handed to an object: an
 * object's queue is full, or the account looks up more objects than it may
 * (Cloudflare's "Troubleshooting" page names each). By its words: the
 * property `.overloaded` is no proof, set as well on an object reset for its
 * CPU time ("Durable Object exceeded its CPU time limit and was reset.",
 * met on Cloudflare), whose request ran.
 */
const UNDELIVERED = /^(?:Error: )?(?:Durable Object is overloaded\. |Your account is generating too much load on Durable Objects)/;

/**
 * What it throws for an object that ran for all the CPU time a request may
 * take, 30 s: most likely this one's, which would take it again.
 */
const SPENT = /exceeded its CPU time limit/;

/**
 * The Worker: `export default front({ object: 'TENANT', token: (env) =>
 * env.FENNEC_HTTP_TOKEN })`.
 *
 * - `object`: the binding of the objects' namespace, a database's object the
 *   one of its name; or `(env, name)` giving the object's stub, for a
 *   jurisdiction or a list of the names there are, `null` where there is no
 *   such database (404).
 * - `token`: `(env, name)` giving the token that may do everything to the
 *   database. None, an empty one or one under 32 bytes lets nobody in.
 * - `claims`: `(token, name, env)` giving the claims of the user another
 *   token is, once it checked it, or `null`. What it returns may call the
 *   database's named statements, with these claims, and do nothing else.
 * - `origins`: the origins whose pages may call, `'*'` for any, or `(env)`
 *   giving them; none by default.
 */
export function front({ object, token, claims, origins = [], ...rest } = {}) {
  const other = Object.keys(rest)[0];
  if (other) throw new TypeError(`front: no option \`${other}\`: there are object, token, claims and origins`);
  if (typeof object !== 'string' && typeof object !== 'function') throw new TypeError("front: `object` is a binding's name, or a function giving a database's stub");
  for (const [k, f] of [['token', token], ['claims', claims]]) {
    if (f !== undefined && typeof f !== 'function') throw new TypeError(`front: \`${k}\` is a function`);
  }
  if (!token && !claims) throw new TypeError('front: `token` or `claims` says who may come in: with neither, nobody could');
  const pages = (list) => {
    if (list !== '*' && !(Array.isArray(list) && list.every((o) => typeof o === 'string'))) throw new TypeError("front: `origins` is a list of origins, or '*'");
    return list;
  };
  if (typeof origins !== 'function') pages(origins);
  const site = { object, token, claims };
  return {
    async fetch(request, env) {
      const id = idOf(request);
      let list = [];
      let allowed = null;
      let res;
      try {
        list = typeof origins === 'function' ? pages(await origins(env)) : origins;
        const origin = request.headers.get('origin');
        allowed = list === '*' ? '*' : list.includes(origin) ? origin : null;
        res = await routed(site, request, env, id, allowed);
      } catch (e) {
        if (e instanceof Refused) res = e.response;
        else {
          // Before the request was sent on: past that, `sent` answers. What
          // failed is the owner's to read, never told to whoever asked.
          console.error(`fennecdb: ${id}: ${e?.stack ?? e}`);
          res = refusal(500, "the Worker in front of the database failed before it sent the request on: its log says why, under this answer's X-Request-Id");
        }
      }
      res.headers.set('x-request-id', id);
      if (allowed) {
        for (const [k, v] of Object.entries(CORS)) res.headers.set(k, v);
        res.headers.set('access-control-allow-origin', allowed);
      }
      // An answer a cache keeps for one origin is not another's.
      if (list !== '*' && list.length) res.headers.append('vary', 'Origin');
      return res;
    },
  };
}

/** One request's answer, its own headers aside. */
async function routed(site, request, env, id, allowed) {
  const { method } = request;
  const url = new URL(request.url);
  // The Worker's health, no database's: with no token, as a server's.
  if (url.pathname === '/_health' && (method === 'GET' || method === 'HEAD')) return answer(200, method === 'HEAD' ? null : '{"ok":true}');
  // A preflight carries no token, and says only what every answer does.
  if (method === 'OPTIONS' && allowed) return new Response(null, { status: 204 });
  const at = /^\/t\/([^/]*)(\/.*)?$/.exec(url.pathname);
  if (!at) throw new Refused(refusal(404, 'a database is at /t/<name>: POST /t/<name>/query'));
  const name = at[1];
  const path = pathOf(at[2] ?? '');
  if (!NAME.test(name)) throw new Refused(refusal(400, `invalid database name \`${shown(name)}\`: [a-z0-9_-], 1 to 64 characters`));
  const who = await caller(site, request, env, name);
  if (request.headers.has(CLAIMS)) throw new Refused(refusal(400, 'Fennec-Claims is the word of the Worker, which checked them, and of no client'));
  const headers = { 'x-request-id': id };
  for (const [k, v] of request.headers) if (PASSED.test(k)) headers[k] = v;
  // A header's value is Latin-1, and a name may not be.
  if (who.claims) headers[CLAIMS] = exactly(who.claims).replace(/[^\x20-\x7e]/g, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, '0')}`);
  // Whole, not as a stream: the runtime sends a call it never delivered
  // again on its own only where it holds the body, and so does this file.
  const body = method === 'GET' || method === 'HEAD' ? undefined : await bodyOf(request, BODY_MOST, WHOSE);
  return sent(site, env, name, { method, path, search: url.search, headers, body });
}

/**
 * Who sent the request: the holder of the database's own token, who may do
 * everything (`{}`), or a user whose claims the app checked (`{ claims }`);
 * anyone else is refused in the server's words.
 */
async function caller({ token, claims }, request, env, name) {
  const given = /^Bearer (.+)$/.exec(request.headers.get('authorization') ?? '')?.[1];
  if (given) {
    const own = token && usable(await token(env, name));
    if (own && (await same(given, own))) return {};
    let theirs = null;
    try {
      theirs = (await claims?.(given, name, env)) ?? null;
    } catch (e) {
      // How a library that checks tokens says no (jose's `jwtVerify`).
      console.warn(`fennecdb: a token was refused: ${said(e)}`);
    }
    if (theirs !== null && (typeof theirs !== 'object' || Array.isArray(theirs))) throw new TypeError('front: `claims` returns an object of claims, or null');
    if (theirs) return { claims: theirs };
  }
  throw new Refused(refusal(401, 'invalid or missing token', {}, { 'www-authenticate': 'Bearer' }));
}

/** Whether the owner was told of a token that lets nobody in: once an isolate, not at every request. */
let told = false;

/** The database's token where it is one: an empty secret and one a guess could reach are none, said to the owner and not to the caller. */
function usable(token) {
  if (typeof token === 'string' && new TextEncoder().encode(token).length >= TOKEN_LEAST) return token;
  if (!told) {
    told = true;
    const why = token ? `under the ${TOKEN_LEAST} bytes a token is at least` : 'missing or empty';
    console.error(`fennecdb: the database's token is ${why}, and lets nobody in: set one (openssl rand -hex 32)`);
  }
  return null;
}

/** Whether two secrets are one, in a time that tells nothing of where they differ: their digests, compared to the end. */
async function same(a, b) {
  const [x, y] = await Promise.all([a, b].map(async (s) => new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(s)))));
  let differ = 0;
  for (let i = 0; i < x.length; i++) differ |= x[i] ^ y[i];
  return differ === 0;
}

/** The stub of `name`'s object, a new one each try: one that threw is broken for good. */
async function stubOf({ object }, env, name) {
  if (typeof object === 'function') return object(env, name);
  const objects = env[object];
  if (!objects) throw new TypeError(`no Durable Object binding \`${object}\` in the Worker's configuration`);
  return objects.get(objects.idFromName(name));
}

/**
 * The request handed to its object, and the object's answer whole: one cut
 * after its head would reach the client as a success cut short.
 *
 * What the stub throws says only that no answer came. The runtime sends a
 * request it never delivered again by itself, up to 10 s, so what reaches
 * here may have run -- 32 of 52 writes refused as their object was killed
 * were stored all the same (Cloudflare, 24 December 2026) -- but for the few
 * errors that say it was never handed over (`UNDELIVERED`). So:
 *
 * - a request that only reads, or carries a key and is made once however
 *   often it comes, goes again to a new stub, `TRIES` in all -- but not to
 *   spend 30 s of CPU time once more (`SPENT`), here or from the client;
 * - one nothing of which can have been kept is a 503 the client comes back
 *   after, whatever it is;
 * - any other is a 500 whose outcome is unknown, which no client sends again
 *   by itself. A 503 there, as the first of these Workers answered, had every
 *   client send the write a second time.
 */
async function sent(site, env, name, { method, path, search, headers, body }) {
  const keyed = !!headers['idempotency-key'] && (path === '/query' || path === '/batch');
  let stub = await stubOf(site, env, name);
  if (!stub) throw new Refused(refusal(404, `no database named \`${name}\``));
  let reads = null;
  let ran = null;
  for (let n = 1; ; n++) {
    try {
      const res = await stub.fetch(`https://fennec${path}${search}`, { method, headers, body });
      const whole = await res.arrayBuffer();
      return new Response(whole.byteLength ? whole : null, { status: res.status, headers: res.headers });
    } catch (e) {
      const why = said(e);
      if (UNDELIVERED.test(why)) return ran && !reads ? lost(ran, keyed) : later(`the database takes no request now: ${why}`);
      // A poll reads whatever it names: the object refuses one that writes.
      reads ??= 'if-none-match' in headers || onlyReads(method, path, body);
      ran = why;
      const spent = SPENT.test(why);
      if (n === TRIES || spent || !(reads || keyed)) {
        console.error(`fennecdb: ${headers['x-request-id']}: ${name}: ${why}`);
        if (!reads) return lost(why, keyed);
        return spent ? refusal(500, `the database was reset as it answered (${why}): this read, or one beside it, asks for too much at once`) : later(`the database was reset as it answered (${why})`);
      }
    }
    // Apart from the others the reset caught, which all come back too.
    await new Promise((go) => setTimeout(go, PAUSES[n - 1] * (0.7 + 0.6 * Math.random())));
    // The one that threw, broken, where there is none to have now: it throws
    // again, and the tries end.
    stub = (await stubOf(site, env, name).catch(() => null)) ?? stub;
  }
}

/** What a write is told whose object was reset under it. */
function lost(why, keyed) {
  const next = keyed
    ? 'Send it again with the same Idempotency-Key: it is made once, and answered as it was if it was made'
    : 'Read it back before sending it again; sent with an Idempotency-Key, a write is made once however often it is sent';
  return unknown(`the database was reset before it answered (${why}): the request may have run. ${next}`);
}
