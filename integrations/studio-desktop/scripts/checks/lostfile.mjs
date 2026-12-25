// A studio window whose page lost its script: loaded again on Windows, and on
// every system what a wait for a window left blank says of it.
//
// The studio draws nothing until its one script runs, and a browser asks for a
// lost file no second time: five windows of the Windows checks stayed blank for
// good so (docs/design/integrations.md#studio-desktop, "A page with no
// script"). There the app loads such a page again (src/bun/lostfile.ts, which
// says why not elsewhere). What lost those files cannot be had on demand, so
// this loses one: a window's server is reached through a proxy here that closes
// every request for the page's script unanswered, for as many of the window's
// documents as it is to lose. A window that loses its first has the studio from
// its second. One that loses every one is loaded again three times and then
// left as those five were, elsewhere left so at once, and what a wait for it
// says of the app, the page and the server is held here: what the next window
// that never draws will say, whatever it lost.
import assert from 'node:assert/strict';
import { createServer, request } from 'node:http';
import { STUDIO_MS, WIN, assertClean, cmd, data, evalIn, lastState, lines, log, quit, startApp, startServer, step, until, waitFor, waitStudio } from './lib.mjs';

assertClean('before');
const SMALL = data('small', 10);
const TOKEN = 'lostfile-check-token';
const SCRIPT = '/_studio/app.js';
/** How often the app loads such a page again. */
const TRIES = WIN ? 3 : 0;
const server = await startServer(['--file', SMALL, '--studio', '--http', '127.0.0.1:0'], { FENNEC_HTTP_TOKEN: TOKEN });
const upstream = new URL(server.origin);

/** A way to the server on which the first `documents` studio pages asked for never get their script. */
async function losing(documents) {
  const way = { pages: 0 };
  const proxy = createServer((req, res) => {
    if (req.url === '/_studio/') way.pages++;
    if (req.url === SCRIPT && way.pages <= documents) return void req.socket.destroy();
    const out = request({ host: upstream.hostname, port: upstream.port, method: req.method, path: req.url, headers: req.headers }, (back) => {
      res.writeHead(back.statusCode ?? 502, back.headers);
      back.pipe(res);
    });
    out.on('error', () => res.destroy());
    req.pipe(out);
  });
  await new Promise((r) => proxy.listen(0, '127.0.0.1', r));
  way.origin = `http://127.0.0.1:${proxy.address().port}`;
  way.close = () => {
    proxy.closeAllConnections();
    return new Promise((r) => proxy.close(r));
  };
  return way;
}
/** A window on that way, and its reports from here on. */
function open(key, way) {
  const n = lines().length;
  cmd({ cmd: 'store-window', key, origin: way.origin, token: TOKEN });
  return { key, n, its: () => lines().slice(n).filter((l) => l.key === key) };
}
/** Said once by each document that lost its script. */
const lost = (l) => l.detail?.type === 'file-lost' && l.detail.again;
/** Which loads again a window had for a lost file, and for which (firstload.ts's, on Linux, name none). */
const again = (w) => w.its().filter((l) => l.what === 'load-again' && l.file).map((l) => [l.tries, new URL(l.file).pathname]);

const app = startApp('lostfile');
await waitFor((l) => l.what === 'ready', 60000, 'the app ready');

const once = await losing(1);
if (WIN) {
  step('a page that lost its script is loaded again, and the studio is there');
  const w = open('store:once', once);
  await waitStudio(w.key, w.n);
  assert.equal(once.pages, 2, 'the page asked for, and once more');
  assert.deepEqual(again(w), [[1, SCRIPT]], 'loaded again once, for its script');
  const at = (pred) => w.its().find(pred);
  log(`its script lost ${at(lost).detail.ms} ms after its navigation began; the studio loaded ${at((l) => l.detail?.loaded).at - at((l) => l.what === 'load-again').at} ms after the load again`);
} else log('a page that lost its script is not loaded again on macOS and Linux, where WebKit hands the next one the preload that failed');

step(`a page that loses its script every time is ${TRIES ? `loaded again ${TRIES} times, then ` : ''}left blank, and a wait for it says so`);
const always = await losing(Infinity);
const w = open('store:always', always);
await until(() => w.its().filter(lost)[TRIES], STUDIO_MS, 'the script of its last document lost');
// Nothing of the studio's own says more now; a script of its that threw would, by this event. Raised
// here, not thrown: an engine may say only "Script error." of what a script handed to it threw.
await evalIn(w.key, `window.dispatchEvent(new ErrorEvent('error', { message: 'thrown by the check', filename: location.href, lineno: 1 })); return true;`);
await waitFor((l) => l.key === w.key && l.detail?.type === 'page-error', 15000, "the page's own exception said");
// 2 s is the wait for what must not come: the studio in a window left.
const said = await waitStudio(w.key, w.n, 2000).then(
  () => assert.fail('a page with no script loaded'),
  (e) => e.message.slice(e.message.indexOf('--- asked once the wait had failed ---')),
);
log(said);
assert.match(said, /^the main process: answered in \d+ ms/m);
const files = /^its page: http\S+\/_studio\/, complete, nothing drawn; came: (?<came>[^;]*); refused: none; lost: (?<lost>[^;]*); neither: (?<neither>[^;]*)$/m.exec(said)?.groups;
assert.ok(files, 'what became of the page and its files');
assert.ok(files.came.includes('/_studio/app.css') && !files.came.includes(SCRIPT), 'its stylesheet came, and not its script');
assert.ok((WIN ? files.lost : files.lost + files.neither).includes(SCRIPT), 'its script is named as lost, or on WebKit, which lists no failed file, as neither');
assert.match(said, new RegExp(`^its page said it lost: .*${SCRIPT.replace('.', '\\.')} \\(script\\) at \\d+ ms.*; loaded again \\d+ times$`, 'm'));
assert.match(said, /^its page threw: .*thrown by the check/m);
assert.match(said, /^its server, asked for app\.js by this check: no answer/m, 'the way to its server gives the script to no one');
assert.equal(lastState(w.key).title, 'fennec studio', "the page's own title: its script never ran");
assert.deepEqual(again(w).map(([tries]) => tries), [1, 2, 3].slice(0, TRIES), 'and no more');
// The page may be asked for more often than that: Linux loads one again whose first load WebKitGTK
// cancelled (firstload.ts), Windows one that came before its preload (webview2.ts).
assert.ok(always.pages > TRIES, `each load again asked for the page: ${always.pages}`);

step('quit');
// The server first: a quit holds the app to leaving no server of its own, and this one is the check's.
await server.stop();
await once.close();
await always.close();
await quit(app);
log('clean');
