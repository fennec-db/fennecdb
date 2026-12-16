// A proxy in front of the router, as the page or a bot reaches it, that a
// test steers: it adds a round trip's delay (`delay`), lets a request run
// and then loses its answer (`drop`), keeps a request back until told
// (`hold`), and counts the streams open through it (`streams`). The router
// has no gauge of a tenant's open streams, so the count is taken here,
// where the page's connections are.
//
// It forwards bytes as they come, an event stream's included, over a
// keep-alive agent of its own; it listens on a port the system picks.
import { EventEmitter } from 'node:events';
import { Agent, createServer, request, type IncomingHttpHeaders, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { type AddressInfo } from 'node:net';

export interface Seen {
  method: string;
  path: string;
  headers: IncomingHttpHeaders;
  body: string;
}

export type Pick = (r: Seen) => boolean;

interface Hold {
  pick: Pick;
  arrived: (r: Seen) => void;
  gate: Promise<void>;
  open: () => void;
}

interface Drop {
  pick: Pick;
  done: (r: Seen & { status: number }) => void;
  /** Registered as the answer is lost, before the client can learn of it: the resend it will make. */
  then?: Hold;
}

const wait = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

export class Relay extends EventEmitter {
  url = '';
  /** Milliseconds added to each round trip: half before a request goes on, half before each piece of its answer comes back. */
  delay = 0;
  /** The network down: while set, every request's connection is cut as it comes, and the streams open are cut. */
  get down(): boolean {
    return this.#down;
  }
  set down(v: boolean) {
    this.#down = v;
    if (v) for (const s of this.#open) s.destroy();
  }
  #down = false;
  #open = new Set<ServerResponse>();
  /** Requests answered through it, by status: 0 for one whose answer was lost. */
  readonly statuses = new Map<number, number>();
  #server: Server;
  #agent = new Agent({ keepAlive: true, maxSockets: Infinity });
  #target: URL;
  #holds: Hold[] = [];
  #drops: Drop[] = [];
  #streams = new Set<Seen>();

  constructor(target: string) {
    super();
    this.#target = new URL(target);
    this.#server = createServer((req, res) => {
      this.#serve(req, res).catch(() => res.destroy());
    });
    this.#server.keepAliveTimeout = 60_000;
  }

  async start(): Promise<this> {
    await new Promise<void>((r) => this.#server.listen(0, '127.0.0.1', r));
    this.url = `http://127.0.0.1:${(this.#server.address() as AddressInfo).port}`;
    return this;
  }

  async stop(): Promise<void> {
    for (const h of this.#holds) h.open();
    this.#server.closeAllConnections();
    await new Promise((r) => this.#server.close(r));
    this.#agent.destroy();
  }

  /** Bytes of answers sent through it so far, as they went on the wire (compressed where they were). */
  bytes(): number {
    return this.#bytes;
  }
  #bytes = 0;

  /** Streams open through the proxy now whose request `pick` picks. */
  streams(pick: Pick = () => true): number {
    return [...this.#streams].filter(pick).length;
  }

  /**
   * The next request `pick` picks is kept back before it reaches the router:
   * `arrived` resolves as it comes, and `release` sends it on.
   */
  hold(pick: Pick): { arrived: Promise<Seen>; release: () => void } {
    const h = this.#holdOf(pick);
    this.#holds.push(h.hold);
    return { arrived: h.arrived, release: h.release };
  }

  /**
   * The next request `pick` picks runs on the router, and its answer is read
   * whole and then lost: the client's connection is cut. Resolves once the
   * router has answered it, with the status it answered.
   */
  drop(pick: Pick): Promise<Seen & { status: number }> {
    return new Promise((done) => this.#drops.push({ pick, done }));
  }

  /**
   * `drop`, and the resend the client makes after it kept back as `hold`
   * keeps one -- registered before the connection is cut, so no resend can
   * pass it.
   */
  lose(pick: Pick): { lost: Promise<Seen & { status: number }>; resent: Promise<Seen>; release: () => void } {
    const h = this.#holdOf(pick);
    const lost = new Promise<Seen & { status: number }>((done) => this.#drops.push({ pick, done, then: h.hold }));
    return { lost, resent: h.arrived, release: h.release };
  }

  #holdOf(pick: Pick): { hold: Hold; arrived: Promise<Seen>; release: () => void } {
    let arrived!: (r: Seen) => void;
    let open!: () => void;
    const at = new Promise<Seen>((r) => (arrived = r));
    const gate = new Promise<void>((r) => (open = r));
    return { hold: { pick, arrived, gate, open }, arrived: at, release: open };
  }

  async #serve(req: IncomingMessage, res: ServerResponse): Promise<void> {
    if (this.#down) return void req.socket.destroy();
    const parts: Buffer[] = [];
    for await (const c of req) parts.push(c as Buffer);
    const seen: Seen = { method: req.method ?? 'GET', path: req.url ?? '/', headers: req.headers, body: Buffer.concat(parts).toString() };
    this.emit('request', seen);
    const hold = this.#holds.findIndex((h) => h.pick(seen));
    if (hold >= 0) {
      const h = this.#holds.splice(hold, 1)[0];
      h.arrived(seen);
      await h.gate;
      // A client gone meanwhile (a tab closed, a page reloaded) sent nothing.
      if (res.destroyed || req.socket.destroyed) return;
    }
    const dropAt = this.#drops.findIndex((d) => d.pick(seen));
    const drop = dropAt >= 0 ? this.#drops.splice(dropAt, 1)[0] : null;
    const half = this.delay / 2;
    if (half) await wait(half);
    const stream = String(req.headers.accept ?? '').includes('text/event-stream');
    const headers = { ...req.headers, host: this.#target.host };
    const up = request(
      { host: this.#target.hostname, port: this.#target.port, method: seen.method, path: seen.path, headers, agent: this.#agent },
      (answer) => {
        const status = answer.statusCode ?? 0;
        if (drop) {
          // Read whole, so the router has done everything it would, then lost.
          answer.resume();
          answer.on('end', () => {
            this.statuses.set(0, (this.statuses.get(0) ?? 0) + 1);
            if (drop.then) this.#holds.push(drop.then);
            res.socket?.destroy();
            drop.done({ ...seen, status });
          });
          return;
        }
        this.statuses.set(status, (this.statuses.get(status) ?? 0) + 1);
        this.emit('answer', seen, status, answer.headers);
        if (stream && status === 200) {
          this.#streams.add(seen);
          this.#open.add(res);
          res.on('close', () => {
            this.#streams.delete(seen);
            this.#open.delete(res);
            this.emit('stream closed', seen);
          });
        }
        // Each piece held half a round trip, in the order it came.
        let chain = half ? wait(half) : Promise.resolve();
        chain = chain.then(() => {
          res.writeHead(status, answer.statusMessage, answer.headers);
          res.flushHeaders();
        });
        answer.on('data', (c: Buffer) => {
          const at = Date.now() + half;
          chain = chain.then(async () => {
            const left = at - Date.now();
            if (left > 0) await wait(left);
            this.#bytes += c.length;
            res.write(c);
          });
        });
        answer.on('end', () => {
          chain = chain.then(() => {
            res.end();
          });
        });
        answer.on('error', () => res.destroy());
      },
    );
    res.on('close', () => {
      if (!res.writableFinished) up.destroy();
    });
    up.on('error', () => {
      if (!res.headersSent) {
        res.writeHead(502, { 'content-type': 'text/plain' });
        res.end('the router is not reachable');
      } else res.destroy();
    });
    up.end(parts.length ? Buffer.concat(parts) : undefined);
  }
}
