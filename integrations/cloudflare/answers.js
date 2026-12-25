// What the object (object.js) and the Worker in front of it (front.js) both
// say and read of a request, in fennec-server's shapes: an answer, a refusal,
// the 503 a client comes back after, a body held to a ceiling, a request's
// id, and which requests only read. Neither a module nor a storage here.

/** An answer: JSON, its type written as the server writes it. */
export function answer(status, body, headers = {}) {
  return new Response(body, { status, headers: { 'content-type': 'application/json; charset=utf-8', ...headers } });
}

/** A refusal in words, with what a program reads of it beside them (`outcome`, `quota`). */
export function refusal(status, error, more = {}, headers = {}) {
  return answer(status, JSON.stringify({ error, ...more }), headers);
}

/**
 * 503, and when to come back, in the header and in the body as every 503 of
 * the server's says it. Each official client sends such a request again
 * whatever it is, a write with no key among them (docs/design/js-client.md,
 * *Retries*), so it is said only where nothing of the request was kept.
 */
export function later(error, seconds = 1) {
  return refusal(503, error, { retry_after: seconds }, { 'retry-after': String(seconds) });
}

/**
 * 500, the outcome unknown, as the server answers a write whose fsync failed
 * or whose lease lapsed: no client sends it again on its own, and
 * `outcome` tells a program it from an error that made nothing. The position
 * goes in the body alone, since a client takes a `Fennec-Seq` for its own.
 */
export function unknown(error, more = {}) {
  return refusal(500, error, { outcome: 'unknown', ...more });
}

/** A request refused, thrown from where that is found out and answered at the top. */
export class Refused extends Error {
  constructor(response) {
    super('refused');
    this.response = response;
  }
}

/** What an error says, whatever was thrown. */
export const said = (e) => e?.message || String(e);

/**
 * A request's body whole, refused past `most` bytes in the server's words: by
 * the length it names, before a byte of it is read, and where it names none
 * at the piece that passes the ceiling, so no more than that is held.
 */
export async function bodyOf(request, most) {
  const past = (n) => new Refused(refusal(413, `the body is ${n} bytes, the ceiling is ${most}`));
  const length = request.headers.get('content-length');
  if (Number(length) > most) throw past(length);
  if (!request.body) return new Uint8Array(0);
  if (length !== null) {
    const body = new Uint8Array(await request.arrayBuffer());
    // The length is the caller's word where a Worker made the request.
    if (body.length > most) throw past(body.length);
    return body;
  }
  const reader = request.body.getReader();
  const parts = [];
  let n = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if ((n += value.byteLength) > most) {
      reader.cancel().catch(() => {});
      throw new Refused(refusal(413, `the body passes the ceiling of ${most} bytes`));
    }
    parts.push(value);
  }
  if (parts.length === 1) return parts[0];
  const body = new Uint8Array(n);
  let at = 0;
  for (const p of parts) {
    body.set(p, at);
    at += p.byteLength;
  }
  return body;
}

/**
 * The request's id, as the server takes it (`fennec_http::request_id`): the
 * client's own where it is 1 to 128 printable ASCII characters, else sixteen
 * hex digits made here.
 */
export function idOf(request) {
  const given = request.headers.get('x-request-id');
  if (given && /^[\x20-\x7e]{1,128}$/.test(given)) return given;
  return Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => b.toString(16).padStart(2, '0')).join('');
}

/**
 * The words a statement that only reads begins with. The parser takes a
 * statement for what its first word says (fennec-ql's `Parser::statement`),
 * and `explain` takes a read alone, so nothing after one of these writes. A
 * `call` is not among them: what it names may.
 */
export const READS = /^\s*(?:get|select|explain|collections|statements|describe)\b/i;

/**
 * The text of each statement a `/query` or `/batch` body holds, or null
 * where one is not plainly there. `query` has to be the body's first member:
 * the server runs the first of two, where `JSON.parse` keeps the last, so a
 * body read whole here could have shown a read and run a write.
 */
export function textsOf(path, body) {
  const text = new TextDecoder().decode(body);
  const texts = path === '/query' ? [text] : text.split('\n').filter((line) => line.trim());
  const read = texts.map((line) => {
    const from = /^\s*\{\s*"query"\s*:\s*"/.exec(line)?.[0].length;
    if (!from) return null;
    // To its closing quote by hand: a pattern over a text of a megabyte kept
    // a place to go back to for every character of it.
    let to = from;
    while (to < line.length && line[to] !== '"') to += line[to] === '\\' ? 2 : 1;
    try {
      return JSON.parse(line.slice(from - 1, to + 1));
    } catch {
      return null;
    }
  });
  return read.length && !read.includes(null) ? read : null;
}

/**
 * Whether a request is known to read and do nothing else, so that running it
 * twice changes nothing: by its path, and at `/query` and `/batch` by how its
 * texts begin. One told wrong would be a write made twice, so what is not
 * plain is not known.
 */
export function onlyReads(method, path, body) {
  if (method === 'GET' || method === 'HEAD' || path === '/_schema/plan') return true;
  if (path !== '/query' && path !== '/batch') return false;
  return textsOf(path, body)?.every((t) => READS.test(t)) ?? false;
}
