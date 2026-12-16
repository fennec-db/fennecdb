// `npm run dev`: the whole of Wickfen on one machine -- three tenant nodes
// and router W in west, a node and router E in east, over a new directory
// under data/, the page on
// 127.0.0.1:3000 (PORT to move it), the gate, two bellhouses and three
// bots -- so a visitor alone is in a match within seconds. Ctrl-C stops
// every process it started.
import { mkdirSync, mkdtempSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { startApp } from '../src/app.ts';
import { Cluster } from '../src/cluster.ts';

const data = fileURLToPath(new URL('../data/', import.meta.url));
mkdirSync(data, { recursive: true });
const dir = mkdtempSync(join(data, 'dev-'));
const routerToken = 'wickfen-dev-router-0123456789abcdef';
const cluster = new Cluster({
  dir,
  east: true,
  replicas: true,
  lease: 3,
  requestRate: 20,
  operatorToken: 'wickfen-dev-operator-0123456789abcd',
  routerToken,
});
await cluster.start();
const app = await startApp({
  router: cluster.routerUrl,
  east: cluster.eastUrl,
  routerToken,
  tokens: cluster.tokens,
  listen: `127.0.0.1:${process.env.PORT ?? 3000}`,
  bots: 3,
  log: (l) => console.log(l),
});
console.log(`cluster in ${dir}: router W ${cluster.routerUrl}, router E ${cluster.eastUrl}, nodes ${cluster.nodeNames.map((n) => cluster.url(n)).join(' ')}`);
console.log(`Wickfen on ${app.url}`);

let stopping = false;
const stop = async () => {
  if (stopping) return;
  stopping = true;
  await app.stop();
  await cluster.stop();
  process.exit(0);
};
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
