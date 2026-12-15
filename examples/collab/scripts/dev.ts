// `npm run dev`: the whole thing on this machine -- two tenant nodes and the
// router over data/dev, Rookery on :3000, the demo room seeded the first
// time, and twelve bots in it (scripts/bots.ts) unless ROOKERY_BOTS=0.
// Ctrl-C stops all of it; the data stays for the next run.
import { fileURLToPath } from 'node:url';
import { Cluster } from '../src/cluster.ts';
import { config } from '../src/config.ts';
import { DEMO_CODE, DEMO_ROOM, seedDemo } from '../src/seed.ts';
import { startApp } from '../src/server.ts';
import { runBots } from './bots.ts';

const cfg = config();
const cluster = new Cluster({
  dir: fileURLToPath(new URL('../data/dev', import.meta.url)),
  basePort: Number(new URL(cfg.routerUrl).port),
  lease: Number(process.env.ROOKERY_LEASE ?? 2),
  cors: cfg.origin,
  jwtSecret: cfg.jwtSecret,
  operatorToken: cfg.operatorToken,
  shardToken: cfg.shardToken,
});
await cluster.start();
const { rooms, url } = await startApp(cfg, Number(new URL(cfg.origin).port));
await seedDemo(cfg, rooms);
console.log(`Rookery on ${url}/r/${DEMO_ROOM}?code=${DEMO_CODE}`);
console.log(`router ${cluster.routerUrl}, nodes ${cluster.nodeNames.map((n) => cluster.nodeUrl(n)).join(', ')}`);
const bots = process.env.ROOKERY_BOTS === '0' ? null : await runBots(cfg, Number(process.env.ROOKERY_BOTS ?? 12));
const stop = async () => {
  await bots?.stop();
  await cluster.stop();
  process.exit(0);
};
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
