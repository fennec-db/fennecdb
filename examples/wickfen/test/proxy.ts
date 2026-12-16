// A proxy in front of router W that loses a share of answers after the
// node wrote them: the request goes through whole and is answered, and the
// answer never reaches the client, whose connection is cut. Every client of
// the load test goes through it -- the gate, the bellhouses, the bots'
// replicas -- and each must come out the same as with none: a keyed write
// sent again is the first one's answer replayed, a lost claim's tickets are
// finished by the gate's recovery, a lost ring is read back. A stream is
// never cut: its loss is not this test's. Given `cut`, a test loses the
// answers it names, by the request's body and the answer's, and no other.
import { createServer, request, Agent, type Server } from 'node:http';

export class DroppingProxy {
  dropped = 0;
  passed = 0;
  url = '';
  #server: Server;
  #agent = new Agent({ keepAlive: true, maxSockets: 2048 });

  constructor(
    readonly target: string,
    readonly share = 0.05,
    readonly cut?: (sent: string, answer: string) => boolean,
  ) {
    const to = new URL(target);
    this.#server = createServer((req, res) => {
      let answered = false;
      const sent: Buffer[] = [];
      req.on('data', (d: Buffer) => sent.push(d));
      const up = request(
        { host: to.hostname, port: to.port, method: req.method, path: req.url, headers: { ...req.headers, host: to.host }, agent: this.#agent },
        (r) => {
          if (String(r.headers['content-type'] ?? '').startsWith('text/event-stream')) {
            res.writeHead(r.statusCode ?? 502, r.headers);
            res.flushHeaders();
            r.pipe(res);
            return;
          }
          const parts: Buffer[] = [];
          r.on('data', (d: Buffer) => parts.push(d));
          r.on('end', () => {
            answered = true;
            // Answered by the node, whole: lost here, or passed on.
            const lose = this.cut ? this.cut(Buffer.concat(sent).toString(), Buffer.concat(parts).toString()) : Math.random() < this.share;
            if (lose) {
              this.dropped++;
              req.socket.destroy();
              return;
            }
            this.passed++;
            res.writeHead(r.statusCode ?? 502, r.headers);
            res.end(Buffer.concat(parts));
          });
        },
      );
      up.on('error', () => (res.headersSent ? res.destroy() : res.writeHead(502).end()));
      // A client gone before the node answered lets the request go; one
      // answered has handed its socket back to the pool, which stays.
      res.on('close', () => answered || up.destroy());
      req.pipe(up);
    });
  }

  async start(): Promise<void> {
    await new Promise<void>((r) => this.#server.listen(0, '127.0.0.1', r));
    this.url = `http://127.0.0.1:${(this.#server.address() as { port: number }).port}`;
  }

  async stop(): Promise<void> {
    this.#server.closeAllConnections();
    await new Promise((r) => this.#server.close(r));
    this.#agent.destroy();
  }
}
