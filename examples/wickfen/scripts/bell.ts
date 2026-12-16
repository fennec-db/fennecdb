// `npm run bell`: one bellhouse alone, beside a cluster (src/env.ts), its
// events one JSON line each on stdout. Run two for two holders; kill one
// and the other rings on. WICKFEN_BELL_NAME names it, WICKFEN_BELL_WAIT
// sets its Fennec-Wait in ms.
import { Bellhouse } from '../src/bell.ts';
import { fromEnv } from '../src/env.ts';

const { router, tokens } = fromEnv();
const bell = new Bellhouse({
  router,
  tokens,
  name: process.env.WICKFEN_BELL_NAME ?? `bell-${process.pid}`,
  wait: process.env.WICKFEN_BELL_WAIT ? Number(process.env.WICKFEN_BELL_WAIT) : undefined,
  onEvent: (e) => process.stdout.write(JSON.stringify(e) + '\n'),
});
bell.start();
const stop = () => void bell.stop().then(() => process.exit(0));
process.on('SIGINT', stop);
process.on('SIGTERM', stop);
