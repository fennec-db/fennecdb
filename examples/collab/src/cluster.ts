// The database side of Rookery on one machine: two fennec-server tenant
// nodes (`--dir`) and fennec-shard in front of them, each room with a
// standby on the other node (`--replicas`). Copied from saas's, with the
// flags a live wall needs. `npm run cluster` runs it for development; each
// test file starts one of its own.
//
// Every node takes the same flags:
//   --jwt-secret-file, --policy   the app's HS256 secret and policy.txt
//   --sync 250                    a whiteboard may lose a quarter second at a power cut (README)
//   --max-connections 2000        streams and requests share it on a tenant node
//   --http-max-streams 0          a room's `streams` quota is the bound; the node's default
//                                 64 refused the 65th stream 503 below a quota of 160
//   --changes 16384               cursors eat the change ring (G4)
//   --call-rate 400               binding runs are charged a row each (G6)
//   --idempotency-ttl 604800      once-only covers a week of offline Gather pre-work (G18)
//   --audit, --http-cors          refusals logged; the page reaches the router from its origin
import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { POLICY_FILE } from './config.ts';

const root = fileURLToPath(new URL('../../..', import.meta.url));

export function binary(name: 'fennec-server' | 'fennec-shard'): string {
  const envName = name === 'fennec-server' ? 'FENNEC_SERVER' : 'FENNEC_SHARD';
  const found = [process.env[envName], join(root, 'target/release', name), join(root, 'target/debug', name)].find(
    (b) => b && existsSync(b),
  );
  if (!found) throw new Error(`no ${name}: cargo build --release -p ${name}, or set ${envName}`);
  return found;
}

export const NODE_FLAGS = [
  '--max-connections', '2000',
  '--http-max-streams', '0',
  '--changes', '16384',
  '--call-rate', '400',
  '--idempotency-ttl', '604800',
];

export interface ClusterOptions {
  dir: string;
  /** The router here and the nodes on the ports after it; none, and every process takes one the system picks. */
  basePort?: number;
  nodes?: number;
  /** Seconds of lease for --auto-failover; 0 leaves failover to a person. */
  lease?: number;
  cors?: string;
  jwtSecret: string;
  operatorToken: string;
  shardToken: string;
  /** `250` (development, the default) or `always`. */
  sync?: string;
  /** Flags after the defaults, for every node: a later one wins. */
  nodeFlags?: string[];
  /** A policy file other than policy.txt (the bench's variant of a rule). */
  policy?: string;
}

interface Proc {
  child: ChildProcess;
  out: string[];
  exited: Promise<void>;
}

export const REPLICATION_TOKEN = 'rookery-dev-replication';

export class Cluster {
  readonly nodeNames: string[];
  #procs = new Map<string, Proc>();
  #urls = new Map<string, string>();
  readonly secretFile: string;

  constructor(readonly opts: ClusterOptions) {
    this.nodeNames = Array.from({ length: opts.nodes ?? 2 }, (_, i) => `n${i + 1}`);
    this.secretFile = join(opts.dir, 'jwt.secret');
  }

  get routerUrl(): string {
    return this.#url('router');
  }

  nodeUrl(name: string): string {
    return this.#url(name);
  }

  #url(name: string): string {
    const url = this.#urls.get(name);
    if (!url) throw new Error(`${name} has not started`);
    return url;
  }

  #listen(name: string): string {
    const base = this.opts.basePort;
    return `127.0.0.1:${base === undefined ? 0 : name === 'router' ? base : base + 1 + this.nodeNames.indexOf(name)}`;
  }

  adminToken(name: string): string {
    return `rookery-dev-admin-${name}`;
  }

  /** A process's pid, for the bench's CPU and memory readings. */
  pid(name: string): number {
    const pid = this.#procs.get(name)?.child.pid;
    if (!pid) throw new Error(`${name} is not running`);
    return pid;
  }

  log(name: string): string {
    return this.#procs.get(name)?.out.join('') ?? '';
  }

  async start(): Promise<void> {
    mkdirSync(this.opts.dir, { recursive: true });
    writeFileSync(this.secretFile, this.opts.jwtSecret, { mode: 0o600 });
    for (const n of this.nodeNames) await this.startNode(n);
    await this.#run('router', binary('fennec-shard'), [
      '--listen', this.#listen('router'),
      '--directory', join(this.opts.dir, 'shard.fennec'),
      '--replicas',
      '--audit', join(this.opts.dir, 'router-audit.log'),
      ...(this.opts.cors ? ['--http-cors', this.opts.cors] : []),
      ...(this.opts.lease ? ['--auto-failover', String(this.opts.lease)] : []),
    ], { FENNEC_SHARD_TOKEN: this.opts.shardToken });
    for (const n of this.nodeNames) {
      const res = await fetch(`${this.routerUrl}/_shard/nodes/${n}`, {
        method: 'PUT',
        headers: { authorization: `Bearer ${this.opts.shardToken}` },
        body: JSON.stringify({ addr: new URL(this.nodeUrl(n)).host, token: this.adminToken(n) }),
      });
      // 200 for a node the directory already held, from a run before.
      if (!res.ok) throw new Error(`register ${n}: ${res.status} ${await res.text()}`);
    }
  }

  async startNode(name: string): Promise<void> {
    const dir = join(this.opts.dir, name);
    mkdirSync(dir, { recursive: true });
    await this.#run(name, binary('fennec-server'), [
      '--dir', dir,
      '--http', this.#listen(name),
      '--admin-token', this.adminToken(name),
      '--replication-token', REPLICATION_TOKEN,
      '--jwt-secret-file', this.secretFile,
      '--policy', this.opts.policy ?? POLICY_FILE,
      '--sync', this.opts.sync ?? '250',
      '--audit', join(this.opts.dir, `${name}-audit.log`),
      ...NODE_FLAGS,
      ...(this.opts.cors ? ['--http-cors', this.opts.cors] : []),
      ...(this.opts.lease ? ['--lease'] : []),
      ...(this.opts.nodeFlags ?? []),
    ], { FENNEC_HTTP_TOKEN: this.opts.operatorToken });
  }

  /** SIGKILL: the node is gone mid-write, as a machine lost would be. */
  async killNode(name: string): Promise<void> {
    const p = this.#procs.get(name);
    if (!p) return;
    p.child.kill('SIGKILL');
    await p.exited;
    this.#procs.delete(name);
  }

  async stop(): Promise<void> {
    for (const [, p] of this.#procs) p.child.kill('SIGTERM');
    await Promise.all([...this.#procs.values()].map((p) => p.exited));
    this.#procs.clear();
  }

  async #run(name: string, bin: string, args: string[], env: Record<string, string>): Promise<void> {
    const child = spawn(bin, args, { env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'] });
    const out: string[] = [];
    const keep = (d: Buffer) => {
      out.push(d.toString());
      if (out.length > 2000) out.splice(0, 1000);
    };
    child.stdout!.on('data', keep);
    child.stderr!.on('data', keep);
    const exited = new Promise<void>((r) => child.on('exit', () => r()));
    this.#procs.set(name, { child, out, exited });
    // Up once it says where it listens: the `listening on: http://<address> `
    // line names the port the system picked for `:0`, read to the space
    // after it so a line that came in two pieces is not read short.
    const t0 = Date.now();
    for (;;) {
      const at = /listening on: (http:\/\/\S+)\s/.exec(out.join(''));
      if (at) {
        this.#urls.set(name, at[1]);
        return;
      }
      if (child.exitCode !== null) throw new Error(`${name} exited: ${out.join('')}`);
      if (Date.now() - t0 > 30_000) throw new Error(`${name} did not start: ${out.join('')}`);
      await new Promise((r) => setTimeout(r, 20));
    }
  }
}
