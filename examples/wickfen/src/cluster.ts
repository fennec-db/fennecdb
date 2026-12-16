// The database side of Wickfen on one machine: fennec-server tenant nodes
// (`--dir`) in region west and fennec-shard in front of them. The lobby is
// one tenant; every match is a tenant of its own, made by the gate and
// placed by the router. `npm run cluster` runs it for development, and
// every test file starts one of its own.
//
// With `east`, a second region stands beside it: node `e1` in region east,
// holding read replicas alone -- of the lobby from the start, and of a
// match once a spectator there asks for it -- and router E, a standby of
// router W (`--replica-of`) standing in east (`--near east`): a read its
// client marks (`Fennec-Read: replica`) of a tenant with a replica in east
// goes to `e1`, every other request home to west. Region east holds no
// tenant of its own: the gate names west for each match it makes.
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
/** Router W's directory, served to router E. */
const DIRECTORY_TOKEN = 'wickfen-dev-directory-0123456789abcdef';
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
  /** Region east: node e1 and router E (`--replica-of` router W, `--near east`), the lobby's read replica placed there. */
  east?: boolean;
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
    this.nodeNames = [...Array.from({ length: opts.nodes ?? 3 }, (_, i) => `w${i + 1}`), ...(opts.east ? ['e1'] : [])];
    this.tokens = new Tokens(loadOrMakeKey(join(opts.dir, 'keys')));
  }

  get routerUrl(): string {
    return this.url('router');
  }

  /** Router E, standing in east: only where the cluster was started `east`. */
  get eastUrl(): string {
    return this.url('router-east');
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
      // The directory, served to router E at /_replication.
      '--replication-token', DIRECTORY_TOKEN,
      ...(this.opts.replicas ? ['--replicas'] : []),
      ...(this.opts.lease ? ['--auto-failover', String(this.opts.lease)] : []),
    ], { FENNEC_SHARD_TOKEN: this.opts.routerToken });
    for (const [i, n] of this.nodeNames.entries()) {
      const east = n.startsWith('e');
      const res = await this.shard('PUT', `/_shard/nodes/${n}`, {
        addr: new URL(this.url(n)).host,
        token: this.adminToken(n),
        region: east ? 'east' : 'west',
        zone: east ? 'e' : String.fromCharCode(97 + i),
      });
      if (!res.ok) throw new Error(`register ${n}: ${res.status} ${await res.text()}`);
    }
    // The lobby: made with its schema, statements and all, or there already.
    const lobby = await this.shard('PUT', '/_shard/tenants/lobby', { schema: LOBBY_SCHEMA, region: 'west' });
    if (lobby.status !== 201 && lobby.status !== 409) throw new Error(`lobby: ${lobby.status} ${await lobby.text()}`);
    if (this.opts.east) {
      await this.#run('router-east', binary('fennec-shard'), [
        '--listen', '127.0.0.1:0',
        '--directory', join(this.opts.dir, 'shard-east.fennec'),
        '--max-connections', '8192',
        '--replication-token', DIRECTORY_TOKEN,
        '--replica-of', this.routerUrl,
        '--near', 'east',
      ], { FENNEC_SHARD_TOKEN: this.opts.routerToken });
      // The lobby read near from the start: the result screen's leaderboard.
      await this.placeEast('lobby');
    }
  }

  /**
   * A read replica of `tenant` in east (`PUT .../read-replicas/east`, 201
   * placed, 200 there already), router E told of it -- its copy of the
   * directory follows router W's, so it is asked until it lists it -- and
   * caught up: a replica sends a marked read home until its image has come
   * and its primary has said hello, so marked reads go until router E
   * counts one the replica answered.
   */
  async placeEast(tenant: string): Promise<void> {
    const res = await this.shard('PUT', `/_shard/tenants/${tenant}/read-replicas/east`);
    if (res.status !== 201 && res.status !== 200) throw new Error(`read replica of ${tenant}: ${res.status} ${await res.text()}`);
    await res.body?.cancel();
    for (let i = 0; ; i++) {
      const got = await fetch(`${this.eastUrl}/_shard/tenants/${tenant}/read-replicas`, {
        headers: { authorization: `Bearer ${this.opts.routerToken}` },
      });
      const body = got.ok ? ((await got.json()) as { read_replicas?: { region: string }[] }) : null;
      if (body?.read_replicas?.some((r) => r.region === 'east')) break;
      if (i > 200) throw new Error(`router E never listed ${tenant}'s read replica`);
      await new Promise((r) => setTimeout(r, 25));
    }
    const probe = tenant === 'lobby' ? 'get matches limit 1' : 'get match limit 1';
    for (let i = 0, was = await this.answeredNear(); ; i++) {
      const res = await fetch(`${this.eastUrl}/t/${tenant}/query`, {
        method: 'POST',
        headers: { authorization: `Bearer ${this.opts.operatorToken}`, 'content-type': 'application/json', 'fennec-read': 'replica' },
        body: JSON.stringify({ query: probe }),
      });
      await res.body?.cancel();
      const now = await this.answeredNear();
      if (now > was) return;
      was = now;
      if (i > 400) throw new Error(`${tenant}'s read replica in east never answered`);
      await new Promise((r) => setTimeout(r, 25));
    }
  }

  /** Router E's count of marked reads, by where they were answered: `replica` its region's read replica, `fallback` home in its place. */
  async nearReads(): Promise<{ replica: number; fallback: number; home: number }> {
    const text = await (await fetch(`${this.eastUrl}/_metrics`, { headers: { authorization: `Bearer ${this.opts.routerToken}` } })).text();
    const count = (o: string) => {
      const line = text.split('\n').find((l) => l.startsWith(`fennec_router_replica_reads_total{outcome="${o}"}`));
      return line ? Number(line.split(' ').pop()) : 0;
    };
    return { replica: count('replica'), fallback: count('fallback'), home: count('home') };
  }

  async answeredNear(): Promise<number> {
    return (await this.nearReads()).replica;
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

  /** The process id of `name`: a node, `router` or `router-east`. */
  pid(name: string): number {
    const p = this.#procs.get(name);
    if (!p?.child.pid) throw new Error(`${name} has not started`);
    return p.child.pid;
  }

  /** Kills node `name` as a machine lost would be: SIGKILL, and nothing it held let go. */
  async kill(name: string): Promise<void> {
    const p = this.#procs.get(name);
    if (!p) throw new Error(`${name} has not started`);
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
