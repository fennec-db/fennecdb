// The database side of Wickfen on one machine: fennec-server tenant nodes
// (`--dir`) in region west and fennec-shard in front of them. The lobby is
// one tenant; every match is a tenant of its own, made by the gate and
// placed by the router. `npm run cluster` runs it for development, and
// every test file starts one of its own.
//
// Every node takes the same flags: the app's public key (--jwt-keys), the
// policy, a sync of the disk every 250 ms, `--max-connections 4096` (on a
// --dir node every stream holds a connection, and a match holds 16 of them:
// the default 100 is five matches), and `--request-rate`, which holds each
// scoped subject -- a keeper, a match's bell -- to so many requests a
// second at every node. Each process listens on a port the system picks
// and is found by its `listening on:` line.
import { spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { jwksPath, loadOrMakeKey } from './jwt.ts';
import { Tokens } from './tokens.ts';

const here = fileURLToPath(new URL('..', import.meta.url));
const root = join(here, '../..');
export const POLICY_FILE = join(here, 'policy.txt');
export const MATCH_SCHEMA = readFileSync(join(here, 'schema/match.fennecql'), 'utf8');
export const LOBBY_SCHEMA = readFileSync(join(here, 'schema/lobby.fennecql'), 'utf8');

function binary(name: 'fennec-server' | 'fennec-shard'): string {
  const envName = name === 'fennec-server' ? 'FENNEC_SERVER' : 'FENNEC_SHARD';
  const found = [process.env[envName], join(root, 'target/release', name), join(root, 'target/debug', name)].find(
    (b) => b && existsSync(b),
  );
  if (!found) throw new Error(`no ${name}: cargo build --release -p ${name}, or set ${envName}`);
  return found;
}

export interface ClusterOptions {
  dir: string;
  nodes?: number;
  /** A failover copy of every tenant on another node (the router's --replicas). */
  replicas?: boolean;
  /** Seconds of lease for --auto-failover, the nodes writing only under it; 0 for none. */
  lease?: number;
  /** --request-rate: requests a second from one scoped subject, at each node. */
  requestRate?: number;
  /** --sync: `always`, or the ms between syncs. */
  sync?: string;
  /** The policy file: policy.txt unless given. */
  policy?: string;
  operatorToken: string;
  routerToken: string;
  nodeFlags?: string[];
}

// A process that exits however it exits takes its nodes and router with it.
const children = new Set<ChildProcess>();
process.on('exit', () => {
  for (const c of children) c.kill('SIGKILL');
});

interface Proc {
  child: ChildProcess;
  out: string[];
  exited: Promise<void>;
}

export class Cluster {
  readonly nodeNames: string[];
  readonly tokens: Tokens;
  #procs = new Map<string, Proc>();
  #urls = new Map<string, string>();

  constructor(readonly opts: ClusterOptions) {
    this.nodeNames = Array.from({ length: opts.nodes ?? 3 }, (_, i) => `w${i + 1}`);
    this.tokens = new Tokens(loadOrMakeKey(join(opts.dir, 'keys')));
  }

  get routerUrl(): string {
    return this.url('router');
  }

  url(name: string): string {
    const url = this.#urls.get(name);
    if (!url) throw new Error(`${name} has not started`);
    return url;
  }

  adminToken(name: string): string {
    return `wickfen-dev-admin-${name}-0123456789abcdef`;
  }

  log(name: string): string {
    return this.#procs.get(name)?.out.join('') ?? '';
  }

  async start(): Promise<void> {
    await Promise.all(this.nodeNames.map((n) => this.startNode(n)));
    await this.#run('router', binary('fennec-shard'), [
      '--listen', '127.0.0.1:0',
      '--directory', join(this.opts.dir, 'shard.fennec'),
      '--max-connections', '8192',
      ...(this.opts.replicas ? ['--replicas'] : []),
      ...(this.opts.lease ? ['--auto-failover', String(this.opts.lease)] : []),
    ], { FENNEC_SHARD_TOKEN: this.opts.routerToken });
    for (const [i, n] of this.nodeNames.entries()) {
      const res = await this.shard('PUT', `/_shard/nodes/${n}`, {
        addr: new URL(this.url(n)).host,
        token: this.adminToken(n),
        region: 'west',
        zone: String.fromCharCode(97 + i),
      });
      if (!res.ok) throw new Error(`register ${n}: ${res.status} ${await res.text()}`);
    }
    // The lobby: made with its schema, statements and all, or there already.
    const lobby = await this.shard('PUT', '/_shard/tenants/lobby', { schema: LOBBY_SCHEMA, region: 'west' });
    if (lobby.status !== 201 && lobby.status !== 409) throw new Error(`lobby: ${lobby.status} ${await lobby.text()}`);
  }

  /** A request to the router's own API, under its token. */
  shard(method: string, path: string, body?: unknown): Promise<Response> {
    return fetch(`${this.routerUrl}${path}`, {
      method,
      headers: { authorization: `Bearer ${this.opts.routerToken}`, 'content-type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
  }

  async startNode(name: string): Promise<void> {
    const dir = join(this.opts.dir, name);
    mkdirSync(dir, { recursive: true });
    await this.#run(name, binary('fennec-server'), [
      '--dir', dir,
      '--http', '127.0.0.1:0',
      '--admin-token', this.adminToken(name),
      '--replication-token', 'wickfen-dev-replication-0123456789',
      '--jwt-keys', jwksPath(join(this.opts.dir, 'keys')),
      '--policy', this.opts.policy ?? POLICY_FILE,
      '--sync', this.opts.sync ?? '250',
      '--max-connections', '4096',
      ...(this.opts.requestRate ? ['--request-rate', String(this.opts.requestRate)] : []),
      ...(this.opts.lease ? ['--lease'] : []),
      ...(this.opts.nodeFlags ?? []),
    ], { FENNEC_HTTP_TOKEN: this.opts.operatorToken });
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
    children.add(child);
    const exited = new Promise<void>((r) => child.on('exit', () => (children.delete(child), r())));
    this.#procs.set(name, { child, out, exited });
    // Up once it says where it listens: the `listening on: http://<address>`
    // line names the port the system picked, read to the space after it so
    // that a line come in two pieces is not read short.
    const found = await new Promise<string>((resolve, reject) => {
      const look = () => {
        const at = /listening on: (http:\/\/\S+)\s/.exec(out.join(''));
        if (at) {
          child.stdout!.off('data', look);
          child.stderr!.off('data', look);
          resolve(at[1]);
        }
      };
      child.stdout!.on('data', look);
      child.stderr!.on('data', look);
      child.on('exit', () => reject(new Error(`${name} exited: ${out.join('')}`)));
    });
    this.#urls.set(name, found);
  }
}
