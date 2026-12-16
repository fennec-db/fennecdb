// Rookery's page: the room picker, a room's lobby and a board.
//
// The board's items live in a browser replica (`sync`, one shape keyed by
// `key`): every read, the canvas's live query, "find on board", undo's
// checks and the merge run in it, offline too, and every write is
// optimistic, queued, and sent once under its key. Everything else --
// the board's row, members, dots left, the feed -- is a polled live on the
// server, and cursors a subscription of their own while the tab is shown:
// one stream for the items, held by the leader tab, one for cursors, and
// short requests for the rest, inside the browser's six connections to the
// router (G1).
import { expr, inc, sync } from '@fennecdb/web';
import { Canvas } from './canvas.js';
import { download, markdown, snapshot, svgOf } from './export.js';
import { renderFeed, renderHistory } from './history.js';
import { choose, echoed, edit, faceDown, insertCard, Pending, reconcile, reseeded, stamp } from './pending.js';
import { $, h, toast } from './ui.js';

const GROUP_CAP = 100;
const route = location.pathname.match(/^\/r\/([a-z0-9-]+)(?:\/b\/([A-Za-z0-9._-]+))?/);
const params = new URLSearchParams(location.search);
const app = $('#app');

if ('serviceWorker' in navigator) navigator.serviceWorker.register('/sw.js').catch(() => {});

async function api(path, body) {
  const r = await fetch(path, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
  const j = await r.json().catch(() => ({}));
  if (!r.ok) throw Object.assign(new Error(j.error ?? r.statusText), { status: r.status });
  return j;
}

function form(title, fields, submit, note = null) {
  const f = h('form', { class: 'card-form' }, h('h2', {}, title), note && h('p', { class: 'muted' }, note), ...fields.map(([name, label, value = '']) => h('label', {}, label, h('input', { name, value, required: true, autocomplete: 'off' }))), h('button', { type: 'submit' }, title), h('p', { class: 'error', role: 'alert' }));
  f.addEventListener('submit', async (e) => {
    e.preventDefault();
    try {
      await submit(Object.fromEntries(new FormData(f)));
    } catch (err) {
      $('.error', f).textContent = err.message;
    }
  });
  return f;
}

function home() {
  app.replaceChildren(
    h('section', { class: 'home' },
      h('h1', {}, 'Rookery'),
      h('p', { class: 'lede' }, 'A live wall for workshops: write cards face down, reveal them at once, sort, vote with dots, decide.'),
      h('div', { class: 'forms' },
        form('Join a room', [['room', 'Room'], ['code', 'Join code'], ['name', 'Your name']], async (v) => {
          await api('/api/join', v);
          location.href = `/r/${v.room}`;
        }),
        form('New room', [['room', 'Room name (a-z, 0-9, -)'], ['name', 'Shown as']], async (v) => {
          const r = await api('/api/rooms', v);
          location.href = `/r/${r.room}?code=${encodeURIComponent(r.code)}`;
        }),
      ),
    ),
  );
}

/** Who I am in the room: the cookie's seat with a fresh token, or the one kept from before when offline. */
async function seatFor(slug) {
  const kept = `rookery:seat:${slug}`;
  try {
    const s = await api('/api/token', { room: slug });
    localStorage.setItem(kept, JSON.stringify({ ...s, token: undefined }));
    return s;
  } catch (e) {
    if (e.status === 401) return null;
    const s = JSON.parse(localStorage.getItem(kept) ?? 'null');
    return s ? { ...s, token: undefined } : null;
  }
}

async function main() {
  if (!route) return home();
  const slug = route[1];
  let seat = await seatFor(slug);
  if (!seat) {
    await new Promise((done) =>
      app.replaceChildren(form('Join the room', [['name', 'Your name'], ['code', 'Join code', params.get('code') ?? '']], async (v) => {
        seat = await api('/api/join', { room: slug, ...v });
        localStorage.setItem(`rookery:seat:${slug}`, JSON.stringify({ ...seat, token: undefined }));
        done();
      }, `Room ${slug}`)),
    );
  }
  let token = seat.token;
  const tokenProvider = async () => (token = (await api('/api/token', { room: slug })).token);
  setInterval(() => tokenProvider().then((t) => db.setToken(t)).catch(() => {}), (seat.ttl ?? 600) * 800);
  const pending = new Pending(localStorage, `rookery:${slug}:${seat.sub}:pending`);
  app.replaceChildren(h('p', { class: 'loading' }, 'Opening the room…'));
  const db = await sync({
    url: `${seat.router}/t/${seat.tenant}`,
    wasm: '/vendor/fennec.wasm',
    token,
    tokenProvider,
    shapes: [{ collection: 'items', key: 'key' }],
    persist: `rookery:${slug}:${seat.sub}`,
    // `?lab&leader=off`: every tab its own stream, to see the connection budget (G1).
    ...(params.has('lab') && params.get('leader') === 'off' ? { leader: false } : {}),
    onRefused: (e) => toast(`Refused: ${e.reason ?? e.message}`, 'warn'),
    onError: (e) => console.warn(e),
  });
  await db.ready();
  // G14: a write a tab hands the leader and closes before its answer is
  // told to no tab. Each tab holds a lock for its life and marks its
  // pending entries with it; another tab's entry is decided here only once
  // that lock is free, when the tab has gone.
  const tab = crypto.randomUUID();
  const lockOf = (t) => `rookery-tab-${t}`;
  navigator.locks?.request(lockOf(tab), () => new Promise(() => {}));
  let held = new Set();
  const ctx = {
    db, store: pending, me: seat.sub, tab, alive: (t) => held.has(lockOf(t)),
    // F7: after a reload the shape reseeds after pushed(); read "theirs" once the replica holds the server's stamp.
    fresh: reseeded(db),
  };
  const landed = async (key, op) => (await db.remote.rows('get activity select op where item = $1 and op = $2 limit 1', [key, op])).length > 0;
  const settleAll = async () => {
    const before = Date.now();
    await db.pushed();
    held = new Set(((await navigator.locks?.query())?.held ?? []).map((l) => l.name));
    const out = await reconcile(ctx, landed, before).catch(() => null);
    if (out?.merged.length) toast(`${out.merged.length} edit(s) refused while away were merged and sent again`);
    if (out?.up.length) toast(`The cards were revealed: ${out.up.length} draft(s) written before went up face up`);
    for (const n of [...(out?.notes ?? []), ...(out?.lost ?? [])]) showNote(n);
  };
  // Another tab's entries, settled here once that tab's lock is let go.
  const watching = new Set();
  const watch = () => {
    for (const e of navigator.locks ? pending.list() : []) {
      if (!e.tab || e.tab === tab || watching.has(e.tab)) continue;
      watching.add(e.tab);
      navigator.locks.request(lockOf(e.tab), () => {}).then(() => {
        watching.delete(e.tab);
        settleAll();
      });
    }
  };
  addEventListener('storage', (e) => e.key === pending.name && watch());
  watch();
  const room = { slug, seat, db, ctx, settleAll, token: () => token };
  if (route[2]) await boardView(room, route[2]);
  else lobby(room);
  settleAll();
}

function lobby({ slug, seat, db }) {
  const grid = h('div', { class: 'tiles' });
  app.replaceChildren(h('header', { class: 'top' }, h('a', { href: '/', class: 'brand' }, 'Rookery'), h('span', { class: 'room' }, slug), h('span', { class: 'who' }, seat.name)), h('main', { class: 'lobby' }, h('h1', {}, 'Boards'), grid));
  let here = new Map();
  db.remote.live(['get cursors select board, member', []], (rows) => {
    here = new Map();
    for (const r of rows) here.set(r.board, (here.get(r.board) ?? 0) + 1);
  }, { poll: 3000 });
  db.remote.live(['get boards order created desc', []], async (boards) => {
    const tiles = [];
    for (const b of boards) {
      const n = await db.from('items').where('board', b.key).where('kind', 'card').where('gone_at', null).count();
      tiles.push(h('a', { class: 'tile', href: `/r/${slug}/b/${b.key}` }, h('span', { class: `stamp phase-${b.phase}` }, b.phase), h('strong', {}, b.title), h('span', { class: 'muted' }, `${n} cards · ${here.get(b.key) ?? 0} here now`)));
    }
    const make = h('button', { class: 'tile new', onclick: async () => {
      const title = prompt('The new board\'s title');
      if (!title) return;
      const key = `${seat.sub.slice(0, 6)}-${Date.now().toString(36)}`;
      await db.remote.call('new_board', { key, title }, { idempotencyKey: `rookery-${stamp(seat.sub)}` });
      location.href = `/r/${slug}/b/${key}`;
    } }, '+ New board');
    grid.replaceChildren(...tiles, make);
  }, { poll: 2000 });
}

let showNote = () => {};

async function boardView(room, key) {
  const { db, seat, ctx, slug } = room;
  const me = seat.sub;
  const people = new Map();
  const cursors = new Map();
  const undo = [];
  const redo = [];
  let board = null;
  let role = 'viewer';
  let dotsLeft = 0;
  let editing = null;

  const nameOf = (sub) => people.get(sub)?.name ?? sub;
  const titleOf = (k) => String(canvas.items.get(k)?.body ?? '').slice(0, 40);
  const stage = h('div', { class: 'stage' });
  const chip = h('span', { class: 'chip' }, 'Live');
  const stepper = h('ol', { class: 'stepper' });
  const lead = h('span', { class: 'lead-actions' });
  const feed = h('ol', { class: 'feed' });
  const hist = h('ol', { class: 'history' });
  const whoList = h('ul', { class: 'people' });
  const notes = h('div', { class: 'notes' });
  const find = h('input', { type: 'search', placeholder: 'Find on board', 'aria-label': 'Find on board' });
  const tools = ['select', 'card', 'frame', 'arrow', 'dot', 'hand'];
  const toolBar = h('nav', { class: 'tools', 'aria-label': 'tools' }, ...tools.map((t) => h('button', { 'data-tool': t, title: t, onclick: () => setTool(t) }, t[0].toUpperCase() + t.slice(1))));
  const exportMenu = h('details', { class: 'menu' }, h('summary', {}, 'Export'),
    h('button', { onclick: async () => download(`${key}.json`, 'application/json', JSON.stringify(await snapshot(db, key), null, 2)) }, 'JSON'),
    h('button', { onclick: () => download(`${key}.svg`, 'image/svg+xml', svgOf(canvas.svg)) }, 'SVG'),
    h('button', { onclick: async () => download(`${key}.md`, 'text/markdown', markdown(await snapshot(db, key), nameOf)) }, 'Markdown'));
  app.replaceChildren(
    h('header', { class: 'top' }, h('a', { href: `/r/${slug}`, class: 'brand' }, 'Rookery'), h('strong', { class: 'title' }, '…'), stepper, lead, find, exportMenu, h('button', { onclick: () => settings() }, 'Settings'), chip),
    h('div', { class: 'body' }, toolBar, stage, h('aside', { class: 'rail' }, h('h3', {}, 'Here'), whoList, h('h3', {}, 'Activity'), feed, h('h3', {}, 'History'), hist, notes)),
    h('div', { id: 'toasts' }),
  );

  const canvas = new Canvas(stage, {
    drop: (keys, dx, dy) => move(keys, dx, dy),
    drag: (k, dx, dy) => beat.set({ drag: k, dx, dy }),
    point: (x, y) => beat.set({ x, y }),
    place: (x, y, w, hh, e) => place(x, y, w, hh, e),
    pick: (k, e) => pick(k, e),
    open: (k) => openEditor(k),
    plus: (k) => db.from('items').where('key', k).update({ plus: inc(1) }).catch(refused),
    selected: (keys) => keys.length === 1 && showHistory(keys[0]),
  });
  function setTool(t) {
    canvas.tool = t;
    for (const b of toolBar.children) b.classList.toggle('on', b.dataset.tool === t);
  }
  setTool('select');

  function refused(e) {
    toast(e.reason ? `${e.reason}: your change was taken back` : `Refused: ${e.message}`, 'warn');
  }

  // The canvas: the replica's live query, drawn at the next frame.
  let frame = 0;
  db.live(db.from('items').where('board', key).where('gone_at', null), (rows) => {
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => {
      canvas.set(rows, { me, people, text: (r) => (editing?.key === r.key ? editing.value : pending.forCard(r.key)?.mine ?? r.body) });
      cursorBeat.drafts = rows.filter((r) => r.hidden && r.author === me).length;
    });
  });
  const pending = ctx.store;

  // Polled lives: 304 while nothing changed, no stream held.
  db.remote.live(['get people', []], (rows) => rows.forEach((p) => people.set(p.sub, p)), { poll: 10000 });
  db.remote.live(['get boards where key = $1', [key]], ([b]) => {
    board = b ?? null;
    drawTop();
  }, { poll: 2000 });
  db.remote.live(['get members where board = $1', [key]], (rows) => {
    role = rows.find((m) => m.member === me)?.role ?? 'viewer';
    drawTop();
  }, { poll: 2000 });
  db.remote.live(['get allowances select dots where board = $1 and member = $2', [key, me]], ([a]) => {
    dotsLeft = a?.dots ?? 0;
    drawTop();
  }, { poll: 2000 });
  db.remote.live(['get activity where board = $1 order at desc limit 40', [key]], (rows) => renderFeed(feed, rows, nameOf, titleOf), { poll: 2000 });

  function drawTop() {
    $('.title').textContent = board?.title ?? key;
    const phases = [['gather', 'Gather'], ['reveal', 'Reveal'], ['sort', 'Sort'], ['vote', 'Vote'], ['decide', 'Decide']];
    const at = board?.phase ?? 'gather';
    const left = board?.vote_ends ? Math.max(0, Math.round((Date.parse(board.vote_ends) - Date.now()) / 1000)) : null;
    stepper.replaceChildren(...phases.map(([p, label]) => h('li', { class: p === at ? 'on' : '' }, label, p === 'vote' && at === 'vote' && left !== null ? ` ${Math.floor(left / 60)}:${String(left % 60).padStart(2, '0')}` : '', p === 'vote' && at === 'vote' ? ` · ${dotsLeft} dots left` : '')));
    const call = (name, args) => db.remote.call(name, args, { idempotencyKey: `rookery-${stamp(me)}` }).then(() => toast(`${name.replace('_', ' ')}: done`)).catch(refused);
    lead.replaceChildren(...(role !== 'lead' ? [] : [
      at === 'gather' && h('button', { onclick: () => call('reveal', { board: key }) }, 'Reveal'),
      at === 'sort' && h('button', { onclick: () => {
        const dots = Number(prompt('Dots each', '5'));
        const mins = Number(prompt('Minutes', '10'));
        if (dots) call('open_vote', { board: key, dots, ends: new Date(Date.now() + mins * 60000) });
      } }, 'Open the vote'),
      at !== 'decide' && h('button', { onclick: () => confirm('Close the board for good?') && call('close_board', { board: key }) }, 'Close'),
    ].filter(Boolean)));
  }
  setInterval(drawTop, 1000);

  // Cursors: a subscription while the tab is shown, into a Map, never the replica.
  let stopCursors = null;
  const byId = new Map();
  function watchCursors() {
    stopCursors?.();
    stopCursors = db.remote.subscribe('cursors', { board: `eq.${key}` }, (ev) => {
      const drop = (m) => {
        canvas.forget(m);
        cursors.delete(m);
      };
      if (ev.type === 'seed' && !ev.part) [...cursors.keys()].forEach(drop);
      for (const c of ev.type === 'seed' ? ev.rows : ev.puts) {
        byId.set(c.id, c.member);
        if (c.member === me) continue;
        cursors.set(c.member, c);
        canvas.cursor(c);
      }
      for (const id of ev.dels ?? []) {
        const m = byId.get(id);
        if (m) drop(m);
      }
      whoList.replaceChildren(...[...cursors.values()].map((c) => h('li', { style: `--c:${c.color}` }, c.name, c.drafts ? ` · writing ${c.drafts}` : '')));
    }, { onError: () => {} });
  }
  document.addEventListener('visibilitychange', () => (document.hidden ? (stopCursors?.(), (stopCursors = null)) : watchCursors()));
  if (!document.hidden) watchCursors();

  // Beats: one in flight, the newest position, at clamp(250 / people, 1, 10) Hz; a 429 pauses them.
  const cursorBeat = { x: 0, y: 0, drag: null, dx: 0, dy: 0, drafts: 0, dirty: false, last: 0, until: 0, busy: false };
  const beat = { set: (p) => Object.assign(cursorBeat, p, { dirty: true }) };
  const rate = () => Math.min(10, Math.max(1, 250 / Math.max(1, cursors.size + 1)));
  (function tick() {
    const now = Date.now();
    const due = cursorBeat.dirty || now - cursorBeat.last > 5000;
    if (due && !cursorBeat.busy && now >= cursorBeat.until && !document.hidden) {
      cursorBeat.busy = true;
      cursorBeat.dirty = false;
      cursorBeat.last = now;
      const b = cursorBeat;
      db.remote.from('cursors')
        .upsert({ member: me, board: key, name: seat.name, color: seat.color, x: b.x, y: b.y, drag: b.drag, dx: b.dx, dy: b.dy, drafts: b.drafts, seen: new Date() }, { x: b.x, y: b.y, drag: b.drag, dx: b.dx, dy: b.dy, drafts: b.drafts, seen: new Date() })
        .catch((e) => {
          if (e.status === 429) cursorBeat.until = Date.now() + (e.retryAfterMs ?? e.retry_after_ms ?? 1000);
        })
        .finally(() => (cursorBeat.busy = false));
    }
    setTimeout(tick, 1000 / rate());
  })();

  // Writes. A drop is one write; a frame's or a selection's move one write
  // over all its cards, capped (each card is two rows and one binding run).
  async function move(keys, dx, dy) {
    beat.set({ drag: null, dx: 0, dy: 0 });
    if (keys.length > GROUP_CAP) return toast(`Move at most ${GROUP_CAP} at once`, 'warn');
    const op = stamp(me);
    const q = db.from('items');
    if (keys.length === 1) {
      const r = canvas.items.get(keys[0]);
      const entry = { field: 'pos', keys, op, before: { x: r.x, y: r.y }, after: { x: r.x + dx, y: r.y + dy } };
      await q.where('key', keys[0]).update({ x: r.x + dx, y: r.y + dy, pos_op: op, pos_by: me }).then(() => push(entry)).catch(refused);
    } else {
      await q.where('key', 'in', keys).update({ x: expr('x + ?', dx), y: expr('y + ?', dy), pos_op: op, pos_by: me }).then(() => push({ field: 'group', keys, op, dx, dy })).catch(refused);
    }
  }
  function push(entry) {
    undo.push(entry);
    redo.length = 0;
  }
  const doc = (kind, x, y, w, hh, extra = {}) => {
    const op = stamp(me);
    return { key: `${op}.${Math.random().toString(36).slice(2, 8)}`, board: key, kind, parent: null, target: null, x: Math.round(x), y: Math.round(y), w, h: hh, z: Date.now() % 1e6, body: null, color: seat.color, author: me, hidden: false, plus: 0, pos_op: `${op}.p`, pos_by: me, text_op: `${op}.t`, text_by: me, gone_op: `${op}.g`, gone_by: me, gone_at: null, made: new Date(), ...extra };
  };
  // A draft that met the reveal goes again face up under a fresh key, with
  // the text typed into it meanwhile (pending.js).
  async function insert(d) {
    const r = await insertCard(ctx, d);
    if (r.up) toast('The cards were revealed: your draft went up face up');
    else if (r.lost) showNote(r.lost);
    else if (r.refused) refused(r.refused);
  }
  function place(x, y, w, hh) {
    if (canvas.tool === 'card') {
      const d = doc('card', x, y, 200, 120, { hidden: faceDown(board), body: '' });
      insert(d);
      setTool('select');
      setTimeout(() => openEditor(d.key), 50);
    } else if (canvas.tool === 'frame' && w > 40 && hh > 40) {
      const title = prompt('Frame label') ?? 'Frame';
      insert(doc('frame', x, y, Math.round(w), Math.round(hh), { body: title, color: null }));
      setTool('select');
    }
  }
  let arrowFrom = null;
  function pick(k, e) {
    const it = canvas.items.get(k);
    if (canvas.tool === 'dot') {
      const mine = e.target.dataset?.dot && canvas.items.get(e.target.dataset.dot);
      if (mine && mine.author === me) return takeBack(mine);
      if (it?.kind !== 'card') return;
      return insert(doc('dot', it.x, it.y, 12, 12, { parent: k, color: seat.color }));
    }
    if (canvas.tool === 'arrow') {
      if (!arrowFrom) return (arrowFrom = k), toast('Now the card it points to');
      insert(doc('arrow', 0, 0, 0, 0, { parent: arrowFrom, target: k }));
      arrowFrom = null;
    }
  }
  function takeBack(d) {
    db.from('items').where('key', d.key).update({ gone_at: new Date(), gone_op: stamp(me), gone_by: me }).catch(refused);
  }
  async function remove(keys) {
    for (const k of keys) {
      const op = stamp(me);
      await db.from('items').where('key', k).update({ gone_at: new Date(), gone_op: op, gone_by: me }).then(() => push({ field: 'gone', keys: [k], op })).catch(refused);
    }
  }

  // Undo and redo: a compare-and-set on the change's own stamp, all or none for a group.
  async function back(stack, other) {
    const e = stack.pop();
    if (!e) return;
    const q = db.from('items');
    const op = stamp(me);
    try {
      for (const k of e.keys) await echoed(db, k, e.field === 'gone' ? 'gone_op' : 'pos_op', e.op, me);
      if (e.field === 'pos') {
        await q.where('key', e.keys[0]).where('pos_op', e.op).update({ ...e.before, pos_op: op, pos_by: me }, { require: 1, reason: 'moved since' });
        other.push({ ...e, op, before: e.after, after: e.before });
      } else if (e.field === 'group') {
        await q.where('pos_op', e.op).update({ x: expr('x - ?', e.dx), y: expr('y - ?', e.dy), pos_op: op, pos_by: me }, { require: e.keys.length, reason: 'some of these moved since' });
        other.push({ ...e, op, dx: -e.dx, dy: -e.dy });
      } else if (e.field === 'gone') {
        const row = await q.where('key', e.keys[0]).select('gone_at').first();
        await q.where('key', e.keys[0]).where('gone_op', e.op).update({ gone_at: row?.gone_at ? null : new Date(), gone_op: op, gone_by: me }, { require: 1, reason: 'restored or removed since' });
        other.push({ ...e, op });
      }
    } catch (err) {
      // A short count found in the replica refuses with a reason and no status,
      // sends nothing and tells no onRefused (F6): the promise is the one to read.
      const row = canvas.items.get(e.keys[0]);
      if (/insert the server has not answered/.test(err.message)) toast('Not yet: the server has not answered that card\'s insert', 'warn');
      else toast(`Can't undo: ${nameOf(e.field === 'gone' ? row?.gone_by : row?.pos_by)} changed it since`, 'warn');
    }
  }
  addEventListener('keydown', (e) => {
    if (e.target.closest?.('input, textarea, dialog')) return;
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.key.toLowerCase() === 'z') return e.preventDefault(), e.shiftKey ? back(redo, undo) : back(undo, redo);
    if (e.key === 'Delete' || e.key === 'Backspace') return remove([...canvas.selected]);
    if (e.key === 'Escape') return canvas.select([]);
    const t = { v: 'select', c: 'card', f: 'frame', a: 'arrow', d: 'dot', h: 'hand' }[e.key];
    if (t && !mod) setTool(t);
  });

  // Editing a card's text: through the pending store, merged if refused.
  function openEditor(k) {
    const r = canvas.items.get(k);
    if (!r || r.kind !== 'card' || (r.hidden && r.author !== me)) return;
    const box = canvas.svg.getBoundingClientRect();
    const node = canvas.svg.querySelector(`[data-key="${CSS.escape(k)}"] .card-box`)?.getBoundingClientRect() ?? box;
    const ta = h('textarea', { class: 'editor', style: `left:${node.left - box.left}px;top:${node.top - box.top}px;width:${node.width}px;height:${node.height}px` });
    ta.value = pending.forCard(k)?.mine ?? r.body ?? '';
    editing = { key: k, value: ta.value };
    ta.addEventListener('input', () => (editing.value = ta.value));
    const done = async () => {
      ta.remove();
      editing = null;
      if (ta.value === (r.body ?? '')) return;
      const out = await edit(ctx, r, ta.value);
      if (out.merged) toast('Someone edited this card; your words were merged');
      if (out.note) showNote(out.note);
      if (out.removed) showNote(out.removed);
      if (out.lost) showNote(out.lost);
      if (out.refused) refused(out.refused);
    };
    ta.addEventListener('blur', done, { once: true });
    ta.addEventListener('keydown', (e) => e.key === 'Enter' && (e.metaKey || e.ctrlKey) && ta.blur());
    stage.append(ta);
    ta.focus();
  }
  showNote = (n) => {
    const close = () => box.remove();
    const box = h('div', { class: 'note', role: 'dialog' },
      h('strong', {}, n.lost ? 'Your card did not reach the board' : n.removed ? 'The card was removed' : `${nameOf(canvas.items.get(n.key)?.text_by)} edited this card too`),
      h('p', { class: 'mine' }, 'Yours: ', n.mine),
      n.lost && h('p', { class: 'muted' }, n.why ?? 'It is not on the board.'),
      !n.removed && !n.lost && h('p', { class: 'theirs' }, 'Theirs: ', n.theirs),
      n.lost
        ? h('button', { onclick: () => (pending.drop(n.op), close()) }, 'Dismiss')
        : n.removed
        ? h('button', { onclick: async () => {
          const row = await db.from('items').where('key', n.key).first();
          await db.from('items').where('key', n.key).where('gone_op', row.gone_op).update({ gone_at: null, gone_op: stamp(me), gone_by: me }, { require: 1, reason: 'restored or removed since' }).catch(refused);
          pending.drop(n.op);
          await edit(ctx, await db.from('items').where('key', n.key).first(), n.mine);
          close();
        } }, 'Restore with your text')
        : [
          h('button', { onclick: () => choose(ctx, n, n.mine).then(close) }, 'Use mine'),
          h('button', { onclick: () => choose(ctx, n, null).then(close) }, 'Keep theirs'),
          h('button', { onclick: () => {
            const text = prompt('The merged text', `${n.theirs}\n${n.mine}`);
            if (text !== null) choose(ctx, n, text).then(close);
          } }, 'Edit merged'),
        ],
    );
    notes.append(box);
  };
  for (const n of pending.list().filter((e) => e.note || e.removed || e.lost)) showNote(n);

  async function showHistory(k) {
    const r = canvas.items.get(k);
    if (!r || r.kind !== 'card' || r.hidden) return hist.replaceChildren();
    renderHistory(hist, db, k, nameOf, async (text) => {
      const out = await edit(ctx, await db.from('items').where('key', k).first(), text);
      if (out.note) showNote(out.note);
    });
  }

  // Find on board: `match` on the replica, offline too.
  find.addEventListener('input', async () => {
    if (!find.value.trim()) return canvas.select([]);
    const found = await db.from('items').where('board', key).where('gone_at', null).match('body', find.value, { prefix: true }).select('key').highlight('body').run();
    canvas.select(found.rows.map((r) => r.key));
  });

  // Settings: a row write under If-Match; a 412 carries no values, so read again.
  async function settings() {
    const id = (await db.remote.rows('get boards select id where key = $1', [key]))[0]?.id;
    const url = `${seat.router}/t/${seat.tenant}/boards/${id}`;
    const get = async () => {
      const r = await fetch(url, { headers: { authorization: `Bearer ${room.token()}` } });
      return { row: await r.json(), tag: r.headers.get('etag') };
    };
    let { row, tag } = await get();
    const title = h('input', { value: row.title ?? '' });
    const about = h('textarea', {}, row.about ?? '');
    const msg = h('p', { class: 'error' });
    const dlg = h('dialog', { class: 'settings' }, h('h2', {}, 'Board settings'), h('label', {}, 'Title', title), h('label', {}, 'About', about), msg,
      h('button', { onclick: async () => {
        const res = await fetch(url, { method: 'PATCH', headers: { authorization: `Bearer ${room.token()}`, 'content-type': 'application/json', 'if-match': tag, 'idempotency-key': `rookery-${stamp(me)}` }, body: JSON.stringify({ title: title.value, about: about.value }) });
        if (res.status === 412) {
          ({ row, tag } = await get());
          msg.textContent = `Someone saved first: theirs is "${row.title}". Yours is kept below; save again to replace it.`;
          title.classList.toggle('changed', title.value !== row.title);
          return;
        }
        if (res.ok && (await res.json()).updated === 0) msg.textContent = 'Only a facilitator changes the settings.';
        else dlg.close();
      } }, 'Save'), h('button', { onclick: () => dlg.close() }, 'Cancel'));
    document.body.append(dlg);
    dlg.addEventListener('close', () => dlg.remove());
    dlg.showModal();
  }

  // The status chip, and the pending store reconciled whenever the queue empties.
  let wasPending = 0;
  setInterval(() => {
    const s = db.status()[0];
    if (!s) return;
    chip.textContent = !s.connected ? `Offline · ${s.pending} changes waiting` : s.pending ? `Sending ${s.pending}` : 'Live';
    chip.className = `chip ${!s.connected ? 'off' : s.pending ? 'busy' : 'live'}`;
    if (wasPending && !s.pending) room.settleAll();
    wasPending = s.pending;
    if (lab) lab.replaceChildren(h('pre', {}, JSON.stringify({ status: db.status(), pending: pending.list(), cursorHz: rate() }, null, 1)));
  }, 1000);

  // The lab drawer (?lab): the offline switch, the queue, the store.
  const lab = params.has('lab') ? h('div', { class: 'lab-body' }) : null;
  if (lab) {
    // The replica and the pending store, for the console and the browser tests.
    globalThis.rookery = { db, pending, me, board: key };
    let online = true;
    app.append(h('aside', { class: 'lab' }, h('h3', {}, 'Lab'), h('button', { onclick: (e) => {
      online = !online;
      db.setOnline(online);
      e.target.textContent = online ? 'Go offline' : 'Go online';
    } }, 'Go offline'), h('p', { class: 'muted' }, 'More bots: npm run bots'), lab));
  }
}

main().catch((e) => {
  console.error(e);
  app.replaceChildren(h('p', { class: 'error' }, `Could not open the room: ${e.message}`));
});
