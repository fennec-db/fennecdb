// Wickfen's processes beside the database, in one place: the page's server,
// the gate (matchmaking, *Live now*, the retention sweep), two bellhouses
// (the clock and the settle) and the bots. Each could run on a machine of its
// own (scripts/bell.ts runs a bellhouse alone); `npm run dev` runs them in
// one process over a cluster of its own.
import { readFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import type { Server } from 'node:http';
import { Bellhouse, type BellEvent } from './bell.ts';
import { BotHouse } from './bots.ts';
import { MATCH_SCHEMA } from './cluster.ts';
import { Gate } from './gate.ts';
import { wickfenServer } from './server.ts';
import type { Tokens } from './tokens.ts';

export interface AppOptions {
  router: string;
  /** Router E, for spectators abroad: /east/ is piped to it. */
  east?: string;
  routerToken: string;
  tokens: Tokens;
  /** Where the page listens: `127.0.0.1:3000`, or `:0` for a port the system picks. */
  listen?: string;
  bots?: number;
  len?: number;
  gatherMs?: number;
  log?: (line: string) => void;
}

export interface App {
  url: string;
  server: Server;
  gate: Gate;
  bells: Bellhouse[];
  bots: BotHouse | null;
  stop(): Promise<void>;
}

/** The browser module, compiled once for every bot's replica. */
export async function wasmModule(): Promise<WebAssembly.Module> {
  const path = createRequire(import.meta.url).resolve('@fennecdb/web/fennec.wasm');
  return WebAssembly.compile(await readFile(path));
}

export async function startApp(o: AppOptions): Promise<App> {
  const log = o.log ?? (() => {});
  const len = o.len ?? 4000;
  const gatherMs = o.gatherMs ?? 8000;
  const gate = new Gate({
    router: o.router,
    routerToken: o.routerToken,
    tokens: o.tokens,
    schema: MATCH_SCHEMA,
    len,
    gatherMs,
    onMatch: (m) => log(`match ${m.name}: ${m.mode} on ${m.map}, ${m.keepers.map((k) => k.name).join(', ')}`),
    onError: (e) => log(`gate: ${String((e as Error).message ?? e)}`),
  });
  await gate.start();
  const onBell = (e: BellEvent) => {
    if (e.kind === 'error') log(`${e.holder} ${e.match}: ${e.error}`);
    if (e.kind === 'done') log(`${e.holder} ${e.match}: over`);
  };
  const bells = ['bell-1', 'bell-2'].map((name) => new Bellhouse({ router: o.router, tokens: o.tokens, name, onEvent: onBell }));
  for (const b of bells) b.start();
  let bots: BotHouse | null = null;
  if (o.bots) {
    bots = new BotHouse({ router: o.router, tokens: o.tokens, wasm: await wasmModule(), count: o.bots });
    bots.start();
  }
  const server = wickfenServer({ router: o.router, east: o.east, routerToken: o.routerToken, tokens: o.tokens, len, gatherMs });
  const [host, port] = (o.listen ?? '127.0.0.1:3000').split(':');
  await new Promise<void>((r) => server.listen(Number(port), host, r));
  const addr = server.address() as { address: string; port: number };
  return {
    url: `http://${addr.address}:${addr.port}`,
    server,
    gate,
    bells,
    bots,
    async stop() {
      bots?.stop();
      server.closeAllConnections();
      await new Promise((r) => server.close(r));
      await Promise.all([gate.stop(), ...bells.map((b) => b.stop())]);
    },
  };
}
