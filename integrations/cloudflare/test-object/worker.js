// The Worker object.worker.test.js runs under `wrangler dev`: the example's
// (example-object/), with a user's token and a page's origin beside, and an
// object a test resets as Cloudflare does, at a time it says.

import { FennecObject, front } from '../object.js';

/** The resets asked for by name that were made. */
const done = new Set();

export class Tenant extends FennecObject {
  /** This instance's own, to tell one that was reset from the next. */
  #instance = crypto.randomUUID();

  async fetch(request) {
    const url = new URL(request.url);
    // `?after=ms`: answered first, reset then, with whatever it holds.
    if (url.pathname === '/_reset') {
      setTimeout(() => this.ctx.abort('reset by the test'), Number(url.searchParams.get('after')));
      return Response.json({ instance: this.#instance });
    }
    // `?reset=answered` or `=run`, once an instance of the Worker for each
    // `&n=`: the object reset as its answer is to go, or as its write is
    // handed over, before anything can be said of it.
    const at = url.searchParams.get('reset');
    // The test's own word: an object refuses a query string it does not read.
    if (at) request = new Request(new URL(url.pathname, url), request);
    if (at && !done.has(url.search)) {
      done.add(url.search);
      const answering = super.fetch(request);
      if (at === 'answered') await answering;
      else await new Promise((go) => setTimeout(go, Number(url.searchParams.get('after') ?? 0)));
      this.ctx.abort('reset by the test');
    }
    return super.fetch(request);
  }
}

/** A database held by its module's memory alone, near the least one may be given. */
export class Small extends FennecObject {
  static limits = { memory: 24 << 20, data: undefined };
}

const bytes = (s) => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));

/** The claims of an HS256 token of this app's, whole, unexpired and for `name`, or null. */
async function verified(token, name, env) {
  const [head, body, mark, ...rest] = token.split('.');
  if (!mark || rest.length || JSON.parse(new TextDecoder().decode(bytes(head))).alg !== 'HS256') return null;
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(env.JWT_SECRET), { name: 'HMAC', hash: 'SHA-256' }, false, ['verify']);
  if (!(await crypto.subtle.verify('HMAC', key, bytes(mark), new TextEncoder().encode(`${head}.${body}`)))) return null;
  const claims = JSON.parse(new TextDecoder().decode(bytes(body)));
  return claims.aud === name && claims.exp * 1000 > Date.now() ? claims : null;
}

export default front({
  object: (env, name) => {
    const objects = name.startsWith('small') ? env.SMALL : env.TENANT;
    return objects.get(objects.idFromName(name));
  },
  token: (env) => env.FENNEC_HTTP_TOKEN,
  claims: verified,
  origins: (env) => [env.PAGE],
});
