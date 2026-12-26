/** What `front` calls of a Durable Object's stub: `env.TENANT.get(id)`, or a facet's. */
export interface ObjectStub {
  fetch(url: string, init: { method: string; headers: Record<string, string>; body?: Uint8Array }): Promise<Response>;
}

/** A user's claims, once the app checked the token they came in: `sub`, and whatever the statements it may call declare. */
export interface Claims {
  readonly [name: string]: unknown;
}

export interface FrontOptions<Env = any> {
  /**
   * The binding of the objects' namespace, a database's object the one of
   * its name (`idFromName`); or a function giving the object's stub -- one
   * in a jurisdiction, one of a list of the names there are -- and `null`
   * where there is no such database, which is a 404. With the binding alone
   * a name nobody used is an empty database, which stores nothing until it
   * is written to.
   */
  object: string | ((env: Env, name: string) => ObjectStub | null | Promise<ObjectStub | null>);
  /**
   * The token that may do everything to the database `name`: a secret of 32
   * bytes at least, `openssl rand -hex 32`. None, an empty one or a shorter
   * one lets nobody in, and says so in the Worker's log.
   */
  token?: (env: Env, name: string) => string | null | undefined | Promise<string | null | undefined>;
  /**
   * The claims of the user any other token is, once it was checked -- its
   * signature, its time, and that it is for this database -- or `null`,
   * which is a 401, as a throw is. What a user may do is call the
   * database's named statements with these claims, and nothing else.
   */
  claims?: (token: string, name: string, env: Env) => Claims | null | undefined | Promise<Claims | null | undefined>;
  /** The origins whose pages may call, `'*'` for any, or a function giving them; none by default. */
  origins?: '*' | readonly string[] | ((env: Env) => '*' | readonly string[] | Promise<'*' | readonly string[]>);
}

/**
 * The Worker in front of the databases: `https://<host>/t/<name>/...` is the
 * database `name`, as at a fennec-server that serves many. It checks who
 * asks, answers a page's preflight, hands the request to the database's
 * object, and says what became of one whose object was reset under it: a
 * read and a write under an `Idempotency-Key` are sent again here, three
 * times in all, and any other write is a 500 with `"outcome": "unknown"`,
 * which no client sends again by itself.
 *
 * Either `token` or `claims` has to be given.
 */
export function front<Env = any>(options: FrontOptions<Env>): { fetch(request: Request, env: Env): Promise<Response> };

/** The header `front` hands an object a user's claims in, as JSON; refused where a client sends it. */
export const CLAIMS: 'fennec-claims';
