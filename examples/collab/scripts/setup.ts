// `npm run setup`: the app's own tenant and the demo room `dune`, against a
// running cluster (`npm run cluster`). Run once; a second run changes nothing.
import { config } from '../src/config.ts';
import { Rooms } from '../src/rooms.ts';
import { DEMO_CODE, DEMO_ROOM, seedDemo } from '../src/seed.ts';

const cfg = config();
const rooms = new Rooms(cfg);
await rooms.home();
const made = await seedDemo(cfg, rooms);
console.log(made ? `room ${DEMO_ROOM} made; its join code is ${DEMO_CODE}` : `room ${DEMO_ROOM} was there already`);
