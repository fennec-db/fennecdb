import { DurableObject } from 'cloudflare:workers';
import type { Fennec } from '@fennecdb/web';

export { front } from './front.js';
export type { Claims, FrontOptions, ObjectStub } from './front.js';

/** What a `FennecObject` holds its database to; one set to `undefined` is no limit. */
export interface Limits {
  /** The bytes the module's memory may grow to: 64 MiB, and 24 at least. The objects of an isolate share 128 MB, and are all reset past it. */
  memory?: number;
  /** The bytes of the live records, past which a write that adds is a 507 while a delete, a drop and a read go on: 10 000 000. */
  data?: number;
  /** The bytes of a read's answer, or of all a batch's reads together, past which it is a 413, what the batch wrote kept: 1 000 000. */
  answer?: number;
  /** The bytes of a request's body, past which it is a 413: 1 000 000. */
  body?: number;
  /** The rows the statements of one request may examine, past which it is a 400: 1 000 000. A `call` examines 100 000 at most, whatever this says. */
  rows?: number;
}

/**
 * A whole fennecdb database behind HTTP, in a SQLite-backed Durable Object:
 *
 * ```ts
 * export class Tenant extends FennecObject {}
 * ```
 *
 * It opens its database from its own storage at the first request and
 * answers `/query`, `/batch`, `/_schema`, `/_schema/plan`, `/_schema/apply`
 * and `/_health` as `fennec-server` does, the same statuses, bytes and
 * headers; what else a server does is refused in words. What a request wrote
 * is in the object's storage before its answer goes, and its alarm deletes
 * the rows past their `@ttl` and keeps what is stored small.
 *
 * It checks no token: whoever holds the binding may do everything, so the
 * Worker in front (`front`) decides who comes in.
 */
export class FennecObject<Env = any> extends DurableObject<Env> {
  /** The limits of every object of the class, over the defaults. */
  static limits?: Limits;
  /** This object's own, over the class's. */
  limits?: Limits;
  fetch(request: Request): Promise<Response>;
  alarm(): Promise<void>;
  /**
   * `fn(db)` for a method of the class's own, the database held as a request
   * holds it: resolves to what `fn` answered once what it wrote is stored,
   * and rejects where it could not be; an error whose `outcome` is
   * `'unknown'` where it may have been all the same. `fn` may await, but not on this
   * object's own `use` or `fetch`, which may wait for it. `memory` and `data`
   * hold its writes; `answer`, `body` and `rows` are a request's alone.
   */
  protected use<T>(fn: (db: Fennec<any>) => T | Promise<T>): Promise<T>;
}
