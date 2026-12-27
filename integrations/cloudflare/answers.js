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

/**
 * `v` as JSON, an int no JavaScript number holds as every digit of it, which
 * is what fennecdb reads: a BigInt, or a number from 2^53 on, whose shortest
 * digits are another int's. A replacer cannot write a number's text, so it
 * writes a mark the text then loses, a new one each time: one a user could
 * guess, in a claim of theirs, would make a text a number.
 */
export function exactly(v) {
  const mark = crypto.randomUUID();
  const wide = (x) => typeof x === 'bigint' || (typeof x === 'number' && Math.abs(x) >= 2 ** 53 && Math.abs(x) < 2 ** 63);
  return JSON.stringify(v, (_, x) => (wide(x) ? mark + BigInt(x) : x))?.replace(new RegExp(`"${mark}(-?\\d+)"`, 'g'), '$1');
}

/** A path in one form, `/query` for `//query` and `/query/`: the object answers each so, and the Worker decides by it. */
export const pathOf = (path) => `/${path.split('/').filter(Boolean).join('/')}`;

/** What an error says, whatever was thrown. */
export const said = (e) => e?.message || String(e);

/** The bytes of a request's body an object takes unless its class says otherwise (`limits.body`): held to here, and named by the Worker in front, which is not told what a class says. */
export const BODY = 1_000_000;

/**
 * A request's body whole, refused past `most` bytes in the server's words: by
 * the length it names, before a byte of it is read, and where it names none
 * at the piece that passes the ceiling, so no more than that is held. `whose`
 * ends the words where the ceiling is not the database's own.
 */
export async function bodyOf(request, most, whose = '') {
  const past = (n) => new Refused(refusal(413, `the body is ${n} bytes, the ceiling is ${most}${whose}`));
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
      throw new Refused(refusal(413, `the body passes the ceiling of ${most} bytes${whose}`));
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

/** What a statement's first word may come after, as the lexer skips it: blanks, and comments from `--` or `#` to the end of their line. */
export const BEFORE = '^\\s*(?:(?:--|#)[^\\n]*\\n\\s*)*';

/**
 * The words a statement that only reads begins with. The parser takes a
 * statement for what its first word says (fennec-ql's `Parser::statement`),
 * and `explain` takes a read alone, so nothing after one of these writes. A
 * `call` is not among them: what it names may.
 */
export const READS = new RegExp(`${BEFORE}(?:get|select|explain|collections|statements|describe)\\b`, 'i');

/**
 * The text of each statement a `/query` or `/batch` body holds, or null where
 * one cannot be read: `query`, or else `sql`, as the server takes them, the
 * other null or empty. Of a member given twice `JSON.parse` shows the last
 * alone, and the server refuses it, as it does both names given, running
 * nothing.
 */
export function textsOf(path, body) {
  const text = new TextDecoder().decode(body);
  const lines = path === '/query' ? [text] : text.split('\n').filter((line) => line.trim());
  try {
    const texts = lines.map((line) => {
      const { query, sql } = JSON.parse(line);
      return query || sql;
    });
    return texts.length && texts.every((t) => typeof t === 'string') ? texts : null;
  } catch {
    return null;
  }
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
