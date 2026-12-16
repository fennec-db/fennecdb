// `npm start`: Rookery alone, against a router already running
// (`npm run cluster`), on ROOKERY_PORT (3000).
import { config } from './config.ts';
import { startApp } from './server.ts';

const cfg = config();
const { url } = await startApp(cfg, Number(process.env.ROOKERY_PORT ?? new URL(cfg.origin).port));
console.log(`Rookery on ${url}, the router at ${cfg.routerUrl}`);
