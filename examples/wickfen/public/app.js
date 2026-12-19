// Wickfen in the page: the lobby over HTTP (`connect`), and a match as a
// replica (`sync`) of its tenant -- four shapes, an order an optimistic
// insert drawn at once, the server's rules the only judge. A spectator
// reads the match over HTTP, near: through /east/, its reads are answered
// by the match's read replica in east. A keeper's replica is kept in
// IndexedDB (`persist`): an order given offline survives a reload, and the
// page opened again sends it under its key, once. No build step: the
// modules are served from @fennecdb/web as they are written.
import { sync, unpersist } from '/vendor/fennec/fennec.js';
import { connect } from '/vendor/fennec/client.js';

const $ = (id) => document.getElementById(id);
const SVG = 'http://www.w3.org/2000/svg';
const DIRS = [[1, 0], [1, -1], [0, -1], [-1, 0], [-1, 1], [0, 1]];
const JOIN = "set tickets {state: 'joined'} where player = $1 and state = 'ready' returning match";
const db = `${location.origin}/db/t`;
// `?near=east`: this page stands in east, as a visitor abroad would -- its
// reads of the season go through router E, to the lobby's read replica.
const NEAR = new URLSearchParams(location.search).get('near') === 'east' ? 'east' : null;

let me = null;

async function post(path, body = {}) {
  const res = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const out = await res.json();
  if (!res.ok) throw Object.assign(new Error(out.error ?? res.statusText), { status: res.status });
  return out;
}

function show(id) {
  for (const s of ['welcome', 'lobby', 'match']) $(s).hidden = s !== id;
}

let toastTimer = 0;
function toast(text) {
  const t = $('toast');
  t.textContent = text;
  t.classList.add('on');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => t.classList.remove('on'), 2600);
}

// ---------------------------------------------------------------- lobby

async function start() {
  // `#watch=m-<id>`: a spectator's link, which needs no name.
  const watching = /^#watch=(m-[0-9a-f]{12})$/.exec(location.hash)?.[1];
  if (watching) return watch(watching, NEAR);
  const res = await fetch('/api/session');
  if (res.ok) {
    me = await res.json();
    // `#play=m-<id>`: this keeper's match, which a reload goes back to --
    // and with it the orders its replica kept, sent now.
    const playing = /^#play=(m-[0-9a-f]{12})$/.exec(location.hash)?.[1];
    if (playing) return play(playing).catch((err) => (toast(err.message), lobby()));
    return lobby();
  }
  show('welcome');
}

$('name-form').addEventListener('submit', async (e) => {
  e.preventDefault();
  try {
    me = await post('/api/session', { name: $('name').value });
    lobby();
  } catch (err) {
    toast(err.message);
  }
});

let queued = null;
let lobbyStops = [];

function lobby() {
  $('me').textContent = me.name;
  $('waiting').hidden = true;
  for (const b of document.querySelectorAll('[data-mode]')) b.disabled = false;
  show('lobby');
  watchLobby().catch((err) => toast(err.message));
}

/**
 * Live now -- the gate's cache of one query across every match, refreshed
 * every two seconds -- and this season's leaderboard, each a live query
 * of the lobby.
 */
async function watchLobby() {
  for (const s of lobbyStops) s();
  const { token } = await post('/api/token');
  const lobbyDb = connect(`${db}/lobby`, { token });
  lobbyStops = [
    lobbyDb.live('get live select name, mode, round, last, left order left limit 20', (rows) => {
      $('live-none').hidden = rows.length > 0;
      $('live').replaceChildren(
        ...rows.map((r) => {
          const li = document.createElement('li');
          const b = document.createElement('button');
          b.className = 'quiet';
          b.textContent = 'Watch';
          b.addEventListener('click', () => {
            location.hash = `watch=${r.name}`;
            watch(r.name, $('from-east').checked ? 'east' : NEAR).catch((err) => toast(err.message));
          });
          li.append(text(`${r.mode === 'fen' ? 'Fen' : 'Duel'} · round ${r.round} of ${r.last}`), b);
          return li;
        }),
      );
    }, { collections: ['live'], onError: () => {} }),
    lobbyDb.live(['get ratings select player, name, points, played where season = $1 order points desc limit 10', [season()]], (rows) => {
      $('leaders-none').hidden = rows.length > 0;
      $('leaders').replaceChildren(...rows.map((r) => leader(r)));
    }, { collections: ['ratings'], onError: () => {} }),
  ];
}

/** This month, the season: the settle names it by the last bell's month on the server's clock. */
const season = () => new Date().toISOString().slice(0, 7);

function leader(r) {
  const li = document.createElement('li');
  li.append(text(r.name), text(`${r.points} pts · ${r.played} played`, 'score'));
  if (r.player === me?.sub) li.className = 'me';
  return li;
}

for (const b of document.querySelectorAll('[data-mode]')) {
  b.addEventListener('click', () => queue(b.dataset.mode).catch((err) => toast(err.message)));
}

/** A ticket stamped by the server's clock, then one held request until the gate seats this keeper. */
async function queue(mode) {
  const { token } = await post('/api/token');
  const lobbyDb = connect(`${db}/lobby`, { token });
  for (const b of document.querySelectorAll('[data-mode]')) b.disabled = true;
  $('waiting').hidden = false;
  try {
    await lobbyDb.call('queue', { mode });
  } catch (err) {
    if (err.status !== 409) throw err; // a ticket already waits: hold for it
  }
  const ticket = (queued = { stop: new AbortController(), lobbyDb });
  while (!ticket.stop.signal.aborted) {
    let match;
    try {
      const r = await lobbyDb.run(JOIN, [me.sub], { wait: 25_000, signal: ticket.stop.signal });
      match = r.rows[0]?.match;
    } catch (err) {
      if (ticket.stop.signal.aborted) return;
      throw err;
    }
    if (match) return play(match);
    // The wait ended unseated: no rows. A ticket left waiting three minutes
    // was dropped by `expire`: queue again.
    const t = await lobbyDb.rows('get tickets select state where player = $1', [me.sub]);
    if (!t.length) await lobbyDb.call('queue', { mode });
  }
}

$('leave').addEventListener('click', async () => {
  if (!queued) return;
  try {
    await queued.lobbyDb.call('leave');
    queued.stop.abort();
    lobby();
  } catch (err) {
    toast(err.reason ?? err.message); // 'already matched': the seat is on its way
  }
});

// ---------------------------------------------------------------- a match

const state = { match: [], board: [], keepers: [], orders: [], rounds: [], replica: null, name: null, leave: null, spectator: null, settled: null };
// Read by test/browser.test.ts and the bench's M9 in real Chrome.
globalThis.wickfen = state;

function enter(name) {
  for (const s of lobbyStops) s();
  lobbyStops = [];
  state.name = name;
  state.settled = null;
  show('match');
  $('result').hidden = true;
  $('points').hidden = true;
  $('season-board').hidden = true;
}

async function play(name) {
  const { token } = await post('/api/token', { match: name });
  enter(name);
  history.replaceState(null, '', `${location.pathname}${location.search}#play=${name}`);
  // The store names the account: another guest on this browser never
  // opens it, nor sends the orders it holds.
  const key = `wickfen:${me.sub}:${name}`;
  const replica = await sync({
    url: `${db}/${name}`,
    token,
    tokenProvider: async () => (await post('/api/token', { match: name })).token,
    wasm: '/vendor/fennec/fennec.wasm',
    persist: key,
    // The board with no `select`: the token's rule withholds `heat` and
    // `by`, and a write that changed only them is told to no stream.
    shapes: [{ collection: 'match' }, { collection: 'board' }, { collection: 'keepers' }, { collection: 'orders', key: 'key' }],
    onRefused: (e) => toast(e.reason ?? (e.status === 409 ? 'one order a round' : e.message)),
  });
  state.replica = replica;
  await replica.ready();
  const watch = (q, key) => replica.live(q, (rows) => {
    state[key] = rows;
    render();
  });
  const stops = [
    watch('get match', 'match'),
    watch('get board', 'board'),
    watch('get keepers order seat', 'keepers'),
    watch('get orders', 'orders'),
  ];
  // Presence: a beat every 5 s, sent beside the replica's queue so an order never waits behind one.
  const beat = () => replica.remote.run('set keepers {seen: now()} where sub = $1', [me.sub]).catch(() => {});
  beat();
  const beats = setInterval(beat, 5000);
  const pill = setInterval(showPill, 500);
  state.leave = async () => {
    for (const s of stops) s();
    clearInterval(beats);
    clearInterval(pill);
    $('pill').hidden = true;
    const over = state.match[0]?.phase === 'over';
    state.replica = null;
    await replica.close();
    // A match that is over has nothing left to send: its store goes as it
    // is left (one closed at its result stays: nothing sweeps). Refused while
    // another tab of this match still keeps it: that tab's leaving deletes it.
    if (over) await unpersist(key).catch(() => {});
  };
  state.live = true;
  requestAnimationFrame(tick);
}

/**
 * A spectator: the match read over HTTP with a spectator's token, the
 * public board alone, orders only once their bell has rung. From east the
 * reads go through router E to the match's read replica there, placed on
 * the first spectator's visit; each live query's stream stays home, and
 * each run is a read near, after the furthest change the streams named.
 * What a bell's run wakes is read near too, as one batch, and drawn only
 * once it is not from before that bell.
 */
async function watch(name, near) {
  const w = await post('/api/watch', { match: name, near });
  enter(name);
  state.spectator = w;
  const remote = connect(`${location.origin}${w.db}`, { token: w.token, reads: 'nearest' });
  const badge = $('watching');
  badge.hidden = false;
  badge.textContent = w.near ? `watching from ${w.near}` : 'watching';
  // Two streams, not five. Over HTTP/1.1 a page has six connections to its
  // origin, and a stream holds one for as long as it is open: a live query
  // a collection -- five, and the orders' own second on `rounds` -- held all
  // six, and the reads they ran waited for a connection that never came: the
  // fen never drawn, or never again (test/browser.test.ts). A bell writes
  // the match row, the board and the rung round in one block, and only a
  // rung round shows a spectator any order: the match's stream says when to
  // read all four, as one batch -- one snapshot, one request -- marked near
  // (`read: true`), for the replica in east to answer. The batch goes after
  // the client's own position, and a spectator has none: a replica may
  // answer it from before the bell. The run that woke it read the match
  // after the stream's change, so a snapshot whose match is behind that one
  // is read again at home, and that answer's position marks the next. The
  // keepers' marks, written by an order, come on a stream of their own.
  const READS = ['get match', 'get board', 'get orders', 'get rounds select n, at order n'];
  // A bell moves the round on, or the last one ends the match at its round.
  const step = (m) => (m ? m.round + (m.phase === 'over' ? 0.5 : 0) : -1);
  const snapshot = async (read) => (await remote.batch(READS, { read })).results.map((r) => r.rows ?? []);
  let runs = 0;
  const bell = remote.live('get match', async ([rang]) => {
    const run = ++runs;
    let read = await snapshot(true).catch(() => null);
    if (read && step(read[0][0]) < step(rang)) read = await snapshot(false).catch(() => null);
    if (!read || run !== runs) return; // a later bell's reads are drawn instead
    [state.match, state.board, state.orders, state.rounds] = read;
    // How far behind the bell this page is: when it saw the last bell,
    // against the moment the server rang it (one clock in development).
    const last = state.rounds.at(-1);
    if (last) badge.textContent = `${w.near ? `watching from ${w.near}` : 'watching'} · ${Math.max(0, Date.now() - Date.parse(last.at))} ms behind`;
    render();
  }, { collections: ['match'], onError: () => {} });
  const marks = remote.live('get keepers order seat', (rows) => {
    state.keepers = rows;
    render();
  }, { collections: ['keepers'], onError: () => {} });
  const stops = [bell, marks];
  state.leave = async () => {
    for (const s of stops) s();
    badge.hidden = true;
    state.spectator = null;
    state.live = false;
  };
  state.live = true;
  requestAnimationFrame(tick);
}

$('again').addEventListener('click', async () => {
  await state.leave?.().catch((err) => toast(err.message));
  if (location.hash) history.replaceState(null, '', location.pathname + location.search);
  if (me) lobby();
  else start().catch((err) => toast(err.message));
});

function showPill() {
  const s = state.replica?.status() ?? [];
  const pending = Math.max(0, ...s.map((x) => x.pending));
  let text = 'online';
  if (s.some((x) => x.token)) text = 'token wanted';
  else if (s.some((x) => !x.connected)) text = `offline${pending ? ` · ${pending} waiting` : ''}`;
  else if (s.some((x) => !x.seeded)) text = 'catching up';
  const p = $('pill');
  p.hidden = false;
  p.textContent = text;
  p.dataset.state = text.split(' ')[0];
}

/** The clock's ring drains towards the bell, read off the match row's `ends_at`. */
function tick() {
  const m = state.match[0];
  if (state.live && m) {
    const left = m.phase === 'play' || m.phase === 'gather' ? Math.max(0, Date.parse(m.ends_at) - Date.now()) : 0;
    const whole = m.phase === 'gather' ? 8000 : m.len;
    $('clock-ring').style.strokeDashoffset = String(100.5 * (1 - Math.min(1, left / whole)));
  }
  if (state.live) requestAnimationFrame(tick);
}

function render() {
  const m = state.match[0];
  if (!m) return;
  const byHex = new Map(state.board.map((c) => [c.hex, c]));
  const at = new Map(state.board.map((c) => [`${c.q},${c.r}`, c]));
  const near = (c) => DIRS.map(([dq, dr]) => at.get(`${c.q + dq},${c.r + dr}`)).filter(Boolean);
  const color = new Map(state.keepers.map((k) => [k.sub, k.color]));
  const mySub = state.spectator ? null : me?.sub;
  const mine = m.phase === 'play' ? state.orders.find((o) => o.keeper === mySub && o.round === m.round) : undefined;
  const canOrder = !state.spectator && m.phase === 'play' && !mine;
  // The last rung round: its orders were revealed at its bell, and drawn as trails.
  const rung = m.phase === 'over' ? m.round : m.round - 1;

  $('round').textContent =
    m.phase === 'gather' ? 'Gathering…' : m.phase === 'over' ? 'The last bell' : `Round ${m.round} of ${m.last}`;

  const scores = new Map(state.keepers.map((k) => [k.sub, 0]));
  for (const c of state.board) if (c.state === 'lit') scores.set(c.owner, (scores.get(c.owner) ?? 0) + c.value);
  const list = $('keepers');
  list.replaceChildren(
    ...state.keepers.map((k) => {
      const li = document.createElement('li');
      li.className = `keeper ${k.color}`;
      const present = k.seen && Date.now() - Date.parse(k.seen) < 12_000;
      const ready = m.phase === 'play' && k.ordered === m.round;
      li.append(
        dot(present ? 'present' : 'absent'),
        text(k.sub === mySub ? `${k.name} (you)` : k.name),
        text(String(scores.get(k.sub) ?? 0), 'score'),
        text(ready ? '✦' : '', 'ready'),
      );
      li.title = ready ? 'has ordered this round' : 'has not ordered yet';
      return li;
    }),
  );

  // No board yet (the match row's event first): a radius of 0, not -Infinity, which no viewBox takes.
  const R = Math.max(0, ...state.board.map((c) => Math.max(Math.abs(c.q), Math.abs(c.r), Math.abs(c.q + c.r))));
  const size = 20;
  const px = (c) => [size * Math.sqrt(3) * (c.q + c.r / 2), size * 1.5 * c.r];
  const span = size * Math.sqrt(3) * (R + 0.6);
  const board = $('board');
  board.setAttribute('viewBox', `${-span} ${-span} ${2 * span} ${2 * span}`);
  const hexes = state.board.map((c) => {
    const [x, y] = px(c);
    const g = document.createElementNS(SVG, 'g');
    g.setAttribute('transform', `translate(${x.toFixed(1)} ${y.toFixed(1)})`);
    const poly = document.createElementNS(SVG, 'polygon');
    poly.setAttribute('points', corners(size - 1));
    const lantern = c.state === 'lit' ? color.get(c.owner) ?? '' : '';
    const fresh = c.changed_in === rung && rung > 0 ? 'fresh' : '';
    g.setAttribute('class', `hex ${c.kind} ${c.state} ${lantern} ${fresh}`);
    g.append(poly);
    if (c.kind === 'wisp' && c.state !== 'lit') g.append(circle(0, 0, 4, 'mote'));
    if (c.state === 'lit') g.append(circle(0, 0, 6, 'flame'));
    const myLanterns = canOrder ? near(c).filter((n) => n.state === 'lit' && n.owner === mySub) : [];
    if (canOrder && c.state === 'open' && myLanterns.length) {
      g.classList.add('reach');
      g.addEventListener('click', () => kindle(m.round, myLanterns[0].hex, c.hex));
    }
    return g;
  });
  // Trails: every order of the last rung round, and my own of this round, a spark not yet rung.
  const trails = state.orders
    .filter((o) => o.round === rung || o === mine)
    .map((o) => {
      const a = byHex.get(o.src);
      const b = byHex.get(o.dst);
      if (!a || !b) return null;
      const [x1, y1] = px(a);
      const [x2, y2] = px(b);
      const line = document.createElementNS(SVG, 'line');
      for (const [k, v] of Object.entries({ x1, y1, x2, y2 })) line.setAttribute(k, v.toFixed(1));
      line.setAttribute('class', `trail ${color.get(o.keeper) ?? ''} ${o === mine ? 'spark' : ''}`);
      return line;
    })
    .filter(Boolean);
  board.replaceChildren(...hexes, ...trails);

  if (m.phase === 'over') finish(scores, m);
}

async function kindle(round, src, dst) {
  // The order is local at once -- drawn before the server answers -- and
  // put back, with the server's reason, if `kindle` refuses it.
  state.replica.from('orders').insertNew({ keeper: me.sub, round, src, dst }).catch(() => {});
}

function finish(scores, m) {
  const ranked = [...scores].sort((a, b) => b[1] - a[1]);
  const place = (s) => 1 + ranked.filter(([, t]) => t > s).length;
  const names = new Map(state.keepers.map((k) => [k.sub, k.name]));
  if (state.spectator) {
    $('result-title').textContent = 'The last bell has rung.';
  } else {
    const mine = place(scores.get(me.sub) ?? 0);
    $('result-title').textContent = mine === 1 ? 'Your lanterns burn brightest.' : `You place ${ordinal(mine)}.`;
  }
  $('places').replaceChildren(
    ...ranked.map(([sub, s]) => {
      const li = document.createElement('li');
      li.textContent = `${ordinal(place(s))}: ${names.get(sub) ?? 'a keeper'}, ${s}`;
      if (sub === me?.sub && !state.spectator) li.className = 'me';
      return li;
    }),
  );
  $('result').hidden = false;
  // The settle names the lobby's change its points landed at, in the match
  // row: the season is read after it, never from before this match.
  if (!state.spectator && m.settled_seq != null && state.settled !== m.settled_seq) {
    state.settled = m.settled_seq;
    seasonAfter(m).catch((err) => toast(err.message));
  }
}

/**
 * This player's points from the match and the season's leaderboard, read
 * after the settle's change (`Fennec-After`, `Fennec-History`): through
 * router E from east, marked for the lobby's read replica, which answers
 * once it holds that change -- or home, where a replica cannot in time.
 * The client keeps its own position and names no one else's, so the read
 * is a `fetch` of its own.
 */
async function seasonAfter(m) {
  const { token } = await post('/api/token');
  const read = async (query, params) => {
    const res = await fetch(`/${NEAR ? 'east' : 'db'}/t/lobby/query`, {
      method: 'POST',
      headers: {
        authorization: `Bearer ${token}`,
        'content-type': 'application/json',
        'fennec-read': 'replica',
        'fennec-after': String(m.settled_seq),
        ...(m.settled_history ? { 'fennec-history': m.settled_history } : {}),
      },
      body: JSON.stringify({ query, params }),
    });
    const out = await res.json();
    if (!res.ok) throw new Error(out.error ?? res.statusText);
    return Array.isArray(out) ? out : out.rows;
  };
  const [mine] = await read('get results select place, points where match = $1 and player = $2', [state.name, me.sub]);
  const board = await read('get ratings select player, name, points, played where season = $1 order points desc limit 10', [m.ends_at.slice(0, 7)]);
  if (mine) {
    $('points').textContent = `+${mine.points} ${mine.points === 1 ? 'point' : 'points'} this season`;
    $('points').hidden = false;
  }
  $('season-board').replaceChildren(...board.map((r) => leader(r)));
  $('season-board').hidden = false;
}

const ordinal = (n) => `${n}${n === 1 ? 'st' : n === 2 ? 'nd' : n === 3 ? 'rd' : 'th'}`;

function corners(r) {
  return Array.from({ length: 6 }, (_, i) => {
    const a = (Math.PI / 180) * (60 * i - 30);
    return `${(r * Math.cos(a)).toFixed(1)},${(r * Math.sin(a)).toFixed(1)}`;
  }).join(' ');
}

function circle(cx, cy, r, cls) {
  const c = document.createElementNS(SVG, 'circle');
  c.setAttribute('cx', cx);
  c.setAttribute('cy', cy);
  c.setAttribute('r', r);
  c.setAttribute('class', cls);
  return c;
}

function dot(cls) {
  const s = document.createElement('span');
  s.className = `dot ${cls}`;
  return s;
}

function text(t, cls = '') {
  const s = document.createElement('span');
  s.textContent = t;
  if (cls) s.className = cls;
  return s;
}

start().catch((err) => toast(err.message));
