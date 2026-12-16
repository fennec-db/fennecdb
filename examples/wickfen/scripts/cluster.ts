// `npm run cluster`: three tenant nodes and router W in region west, node
// e1 and router E in region east, over a new directory under data/,
// written to data/cluster.json for `npm start` and `npm run bell`. Ctrl-C
// stops them.
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { Cluster } from '../src/cluster.ts';
import { CLUSTER_FILE } from '../src/env.ts';

const data = fileURLToPath(new URL('../data/', import.meta.url));
mkdirSync(data, { recursive: true });
const dir = mkdtempSync(join(data, 'cluster-'));
const routerToken = 'wickfen-dev-router-0123456789abcdef';
const cluster = new Cluster({ dir, east: true, replicas: true, lease: 3, requestRate: 20, operatorToken: 'wickfen-dev-operator-0123456789abcd', routerToken });
await cluster.start();
writeFileSync(CLUSTER_FILE, JSON.stringify({ dir, router: cluster.routerUrl, east: cluster.eastUrl, routerToken, keys: join(dir, 'keys') }, null, 2));
console.log(`router W ${cluster.routerUrl}, router E ${cluster.eastUrl}; nodes ${cluster.nodeNames.map((n) => `${n} ${cluster.url(n)}`).join(', ')}`);
console.log(`the operator's token: wickfen-dev-operator-0123456789abcd; written to ${CLUSTER_FILE}`);
const stop = async () => {
  await cluster.stop();
  rmSync(CLUSTER_FILE, { force: true });
  process.exit(0);
};
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
