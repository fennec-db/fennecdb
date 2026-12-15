// Wickfen in the page: the lobby over HTTP (`connect`), and a match as a
// replica (`sync`) of its tenant -- four shapes, an order an optimistic
// insert drawn at once, the server's rules the only judge. No build step:
// the modules are served from @fennecdb/web as they are written.
import { sync } from '/vendor/fennec/fennec.js';
import { connect } from '/vendor/fennec/client.js';

const $ = (id) => document.getElementById(id);
const SVG = 'http://www.w3.org/2000/svg';
const DIRS = [[1, 0], [1, -1], [0, -1], [-1, 0], [-1, 1], [0, 1]];
const JOIN = "set tickets {state: 'joined'} where player = $1 and state = 'ready' returning match";
const db = `${location.origin}/db/t`;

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
  const res = await fetch('/api/session');
  if (res.ok) {
    me = await res.json();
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

function lobby() {
  $('me').textContent = me.name;
  $('waiting').hidden = true;
  for (const b of document.querySelectorAll('[data-mode]')) b.disabled = false;
  show('lobby');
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

const state = { match: [], board: [], keepers: [], orders: [], replica: null, name: null, leave: null };

async function play(name) {
  const { token } = await post('/api/token', { match: name });
  state.name = name;
  show('match');
  $('result').hidden = true;
  const replica = await sync({
    url: `${db}/${name}`,
    token,
    tokenProvider: async () => (await post('/api/token', { match: name })).token,
    wasm: '/vendor/fennec/fennec.wasm',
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
  state.leave = () => {
    for (const s of stops) s();
    clearInterval(beats);
    clearInterval(pill);
    $('pill').hidden = true;
    replica.close();
    state.replica = null;
  };
  requestAnimationFrame(tick);
}

$('again').addEventListener('click', () => {
  state.leave?.();
  lobby();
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
  if (state.replica && m) {
    const left = m.phase === 'play' || m.phase === 'gather' ? Math.max(0, Date.parse(m.ends_at) - Date.now()) : 0;
    const whole = m.phase === 'gather' ? 8000 : m.len;
    $('clock-ring').style.strokeDashoffset = String(100.5 * (1 - Math.min(1, left / whole)));
  }
  if (state.replica) requestAnimationFrame(tick);
}

function render() {
  const m = state.match[0];
  if (!m) return;
  const byHex = new Map(state.board.map((c) => [c.hex, c]));
  const at = new Map(state.board.map((c) => [`${c.q},${c.r}`, c]));
  const near = (c) => DIRS.map(([dq, dr]) => at.get(`${c.q + dq},${c.r + dr}`)).filter(Boolean);
  const color = new Map(state.keepers.map((k) => [k.sub, k.color]));
  const mine = m.phase === 'play' ? state.orders.find((o) => o.keeper === me.sub && o.round === m.round) : undefined;
  const canOrder = m.phase === 'play' && !mine;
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
        text(k.sub === me.sub ? `${k.name} (you)` : k.name),
        text(String(scores.get(k.sub) ?? 0), 'score'),
        text(ready ? '✦' : '', 'ready'),
      );
      li.title = ready ? 'has ordered this round' : 'has not ordered yet';
      return li;
    }),
  );

  const R = Math.max(...state.board.map((c) => Math.max(Math.abs(c.q), Math.abs(c.r), Math.abs(c.q + c.r))));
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
    const myLanterns = near(c).filter((n) => n.state === 'lit' && n.owner === me.sub);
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

  if (m.phase === 'over') finish(scores);
}

async function kindle(round, src, dst) {
  // The order is local at once -- drawn before the server answers -- and
  // put back, with the server's reason, if `kindle` refuses it.
  state.replica.from('orders').insertNew({ keeper: me.sub, round, src, dst }).catch(() => {});
}

function finish(scores) {
  const ranked = [...scores].sort((a, b) => b[1] - a[1]);
  const place = (s) => 1 + ranked.filter(([, t]) => t > s).length;
  const names = new Map(state.keepers.map((k) => [k.sub, k.name]));
  const mine = place(scores.get(me.sub) ?? 0);
  $('result-title').textContent = mine === 1 ? 'Your lanterns burn brightest.' : `You place ${ordinal(mine)}.`;
  $('places').replaceChildren(
    ...ranked.map(([sub, s]) => {
      const li = document.createElement('li');
      li.textContent = `${ordinal(place(s))}: ${names.get(sub)}, ${s}`;
      if (sub === me.sub) li.className = 'me';
      return li;
    }),
  );
  $('result').hidden = false;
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
