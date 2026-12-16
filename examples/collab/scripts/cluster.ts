// `npm run cluster`: two tenant nodes and the router in the foreground,
// over data/cluster, until Ctrl-C. The router listens on ROOKERY_ROUTER's
// port (7700) and the nodes on the two after it, so a directory kept from
// one run to the next keeps the addresses its standbys follow.
// ROOKERY_LEASE=<s> sets automatic failover (default 2); 0 leaves it to a person.
import { fileURLToPath } from 'node:url';
import { Cluster } from '../src/cluster.ts';
import { config } from '../src/config.ts';

const cfg = config();
const cluster = new Cluster({
  dir: fileURLToPath(new URL('../data/cluster', import.meta.url)),
  basePort: Number(new URL(cfg.routerUrl).port),
  lease: Number(process.env.ROOKERY_LEASE ?? 2),
  cors: cfg.origin,
  jwtSecret: cfg.jwtSecret,
  operatorToken: cfg.operatorToken,
  shardToken: cfg.shardToken,
});
await cluster.start();
console.log(`router ${cluster.routerUrl}; nodes ${cluster.nodeNames.map((n) => cluster.nodeUrl(n)).join(', ')}`);
const stop = async () => {
  await cluster.stop();
  process.exit(0);
};
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
