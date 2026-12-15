// `npm start`: the page, the gate, two bellhouses and three bots, beside a
// cluster `npm run cluster` runs (or the one WICKFEN_ROUTER names).
import { startApp } from './app.ts';
import { fromEnv } from './env.ts';

const app = await startApp({
  ...fromEnv(),
  listen: `127.0.0.1:${process.env.PORT ?? 3000}`,
  bots: Number(process.env.WICKFEN_BOTS ?? 3),
  log: (l) => console.log(l),
});
console.log(`Wickfen on ${app.url}`);
const stop = () => void app.stop().then(() => process.exit(0));
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
