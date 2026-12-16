// The pending store: every card edit, kept in localStorage before its
// write is made, until it is known to have landed. No typed text is lost,
// across a refusal, a reload and the reveal.
//
// An edit is a compare-and-set on the stamp the editor read (`text_op`).
// Refused in this session, the write's promise rejects with its reason and
// the replica has already put the server's row back: the words merge
// (merge.js) and go again over the new stamp, at most three times, or a
// note opens with both texts. Refused after a reload, the refusal reaches
// only `onRefused`, with the statement and the reason but no values (G11),
// so at each `pushed()` every entry is decided by its own stamp: landed if
// the row carries it, if the feed holds it (someone edited after it
// landed), or if a later edit of mine chained on it landed; refused
// otherwise, and merged as above. The store is per account and shared by
// its tabs, so a tab that closed before its write was answered (G14) is
// reconciled by the next.
//
// A draft the reveal refused ("the cards were revealed") goes again face
// up under a fresh key, carrying the text typed into it: in this session
// from its insert's promise (`insertCard`), after a reload from the
// reconcile, which finds no row for the entry and the board revealed.
import { merge3 } from './merge.js';

export const EDITED = 'edited by someone else';
export const REVEALED = 'the cards were revealed';

let seq = 0;
/** A stamp `<sub>.<n>`: a person's successive changes carry successive ones, so an undo matches only its change. */
export const stamp = (me) => `${me}.${Date.now().toString(36)}${(seq++ % 1296).toString(36).padStart(2, '0')}`;

// A person's stamps sort as they were made: `Date.now()` in base 36 (eight
// digits until 2059), then a counter; an insert's `<stamp>.t` sorts with
// its stamp.
const older = (a, b) => typeof a === 'string' && a < b;

/**
 * A new card is face down unless the board is known to be past Gather. A
 * page that has not heard the board yet -- opened offline, or before its
 * first poll -- writes a draft: the reveal refuses it and it goes up face
 * up (`insertCard`), where a card placed face up would put its text in the
 * feed during Gather.
 */
export const faceDown = (board) => (board?.phase ?? 'gather') === 'gather';

export class Pending {
  /** In-flight ops of this tab: their promise decides them, not the reconcile. */
  inflight = new Set();
  /** This tab's last landed edit of each card, `{op, body}`, until its echo comes back (G20). */
  answered = new Map();
  /** Cards whose next edit waits for this tab's own echo (G20). */
  echoing = new Set();
  /** Drafts sent again face up, old key to new: an edit begun on the old key follows. */
  moved = new Map();

  constructor(storage, name) {
    this.storage = storage;
    this.name = name;
  }

  list() {
    try {
      return JSON.parse(this.storage.getItem(this.name) ?? '[]');
    } catch {
      return [];
    }
  }

  #write(list) {
    this.storage.setItem(this.name, JSON.stringify(list));
  }

  /** The latest entry for a card: what the canvas draws while it waits (G13). */
  forCard(key) {
    return this.list().filter((e) => e.key === key).at(-1) ?? null;
  }

  put(entry, replacing = null) {
    this.#write([...this.list().filter((e) => e.op !== entry.op && e.op !== replacing), entry]);
  }

  drop(op) {
    this.#write(this.list().filter((e) => e.op !== op));
  }
}

/**
 * `ctx`: `{db, store, me, fresh?, guard?}` -- `db` the replica, `fresh(key)`
 * waited before a row is read after a reload (the shape reseeds after
 * `pushed()`, F7; `reseeded(db)` is the page's), `guard: false` for a card
 * whose insert is unanswered, which a `require` cannot reach yet (G8).
 */
export async function edit(ctx, card, text) {
  const up = ctx.store.moved.get(card.key);
  if (up) card = (await ctx.db.from('items').where('key', up).first()) ?? card;
  let base = card.body ?? '';
  let seen = card.text_op;
  const last = ctx.store.answered.get(card.key);
  // G20: my last edit was answered before its echo, and an older echo of
  // mine came down the stream since and rolled the row back. Only then:
  // a row holding someone else's stamp, or a newer one of mine (another
  // tab), is what the edit is made over.
  const rolledBack = last && seen !== last.op && card.text_by === ctx.me && older(seen, last.op);
  if (last && seen !== last.op && !rolledBack) ctx.store.answered.delete(card.key);
  if (rolledBack) {
    base = last.body;
    seen = last.op;
  }
  const entry = { key: card.key, base, mine: text, op: stamp(ctx.me), seen, t: Date.now(), ...(ctx.tab ? { tab: ctx.tab } : {}) };
  // A draft keeps its place, so that one whose insert the reveal refused
  // can go again face up after a reload, when only the entry is left.
  if (card.hidden) entry.draft = place(card);
  ctx.store.put(entry);
  if (rolledBack) {
    // Chain on the stamp I landed once the replica holds it again (or
    // someone else's newer one), or the replica's own check refuses the
    // edit. The text is in the store meanwhile.
    ctx.store.inflight.add(entry.op);
    ctx.store.echoing.add(card.key);
    try {
      await echoed(ctx.db, card.key, 'text_op', last.op, ctx.me);
    } finally {
      ctx.store.echoing.delete(card.key);
    }
  }
  return send(ctx, entry, 3);
}

/** A row as an insert would write it again: everything but its id and text. */
function place(row) {
  const { id: _id, body: _body, ...doc } = row;
  return doc;
}

async function send(ctx, entry, tries) {
  ctx.store.inflight.add(entry.op);
  try {
    await ctx.db
      .from('items')
      .where('key', entry.key)
      .where('text_op', entry.seen)
      .where('gone_at', null)
      .update({ body: entry.mine, text_op: entry.op, text_by: ctx.me }, ctx.guard === false ? {} : { require: 1, reason: EDITED });
  } catch (e) {
    ctx.store.inflight.delete(entry.op);
    // G8: a card whose insert has not come back from the server yet is
    // held under a temporary id no `require` may name. The edit goes
    // unguarded, its stamp still in the filter, and the reconcile decides it.
    if (e?.reason === undefined && /insert the server has not answered/.test(e?.message ?? '') && ctx.guard !== false) {
      return send({ ...ctx, guard: false }, entry, tries);
    }
    // A refusal the merge cannot answer (403: taken off the board) keeps
    // the text in the store and says why.
    if (e?.reason !== EDITED) return { refused: e, entry };
    return resolve(ctx, entry, tries);
  }
  ctx.store.inflight.delete(entry.op);
  if (ctx.guard === false) return { sent: true, op: entry.op, entry };
  ctx.store.drop(entry.op);
  ctx.store.answered.set(entry.key, { op: entry.op, body: entry.mine });
  return { landed: true, op: entry.op };
}

/**
 * Waits while the replica's row holds an older stamp of mine in `field`
 * than `op`, which an answered write leaves until its own echo (G20): the
 * stream's rows overwrite the replica's once nothing waits on them. Ends
 * at `op`, at someone else's stamp, or after 5 s, whichever is first.
 */
export async function echoed(db, key, field, op, me, ms = 5000) {
  const by = field.replace(/_op$/, '_by');
  const t0 = Date.now();
  for (;;) {
    const row = await db.from('items').where('key', key).select(field, by).first();
    if (!row || row[field] === op || row[by] !== me || Date.now() - t0 > ms) return row;
    await new Promise((r) => setTimeout(r, 5));
  }
}

/**
 * The page's `fresh` (F7): after a reload the shape reseeds only after
 * `pushed()`, so a row read at once may be the one this replica held
 * before. Waits until the replica holds the server's stamp of the row, or
 * no row where the server has none, for at most 4 s.
 */
export const reseeded = (db) => async (key) => {
  const want = (await db.remote.rows('get items select text_op where key = $1', [key]))[0]?.text_op;
  for (let i = 0; i < 400 && (await db.from('items').where('key', key).select('text_op').first())?.text_op !== want; i++) {
    await new Promise((r) => setTimeout(r, 10));
  }
};

/**
 * Inserts a card. A draft the reveal refused goes again face up under
 * `<key>.up`, with the text typed into it since: the latest pending entry
 * for it, which the insert replaces. `{key}` where it landed, `{refused}`
 * otherwise.
 */
export async function insertCard(ctx, d) {
  try {
    await ctx.db.from('items').insertNew(d);
    return { key: d.key };
  } catch (e) {
    if (e?.reason !== REVEALED) return { refused: e };
    return faceUp(ctx, d);
  }
}

async function faceUp(ctx, d) {
  const typed = ctx.store.list().filter((e) => e.key === d.key);
  const doc = { ...d, key: `${d.key}.up`, hidden: false, body: typed.at(-1)?.mine ?? d.body ?? '' };
  ctx.store.moved.set(d.key, doc.key);
  for (const e of typed) ctx.store.drop(e.op);
  try {
    await ctx.db.from('items').insertNew(doc);
    return { key: doc.key, up: true };
  } catch (e) {
    // Refused face up too (the board closed, or I was taken off it): the
    // text stays, in a note.
    const lost = { key: doc.key, mine: doc.body, op: stamp(ctx.me), t: Date.now(), lost: true, why: e?.reason ?? e?.message };
    if (lost.mine) ctx.store.put(lost);
    return { refused: e, lost };
  }
}

/** A refused entry against the row as it stands: removed, landed, merged and sent again, or a note. */
export async function resolve(ctx, entry, tries = 3) {
  if (ctx.fresh) await ctx.fresh(entry.key);
  const theirs = await ctx.db.from('items').where('key', entry.key).select('key', 'body', 'text_op', 'gone_at').first();
  if (!theirs) {
    // No row: a draft's insert the reveal refused after a reload (its
    // refusal named no key, G11) goes up face up with its text; anything
    // else keeps the text in a note.
    if (entry.draft && (await revealed(ctx, entry.draft.board))) {
      const r = await faceUp(ctx, { ...entry.draft, key: entry.key });
      if (r.up) return { up: r.key, entry };
      return { gone: true, lost: r.lost };
    }
    const lost = { ...entry, lost: true };
    ctx.store.put(lost);
    return { gone: true, lost };
  }
  if (theirs.text_op === entry.op) {
    ctx.store.drop(entry.op);
    return { landed: true, op: entry.op };
  }
  if (theirs.gone_at) {
    const removed = { ...entry, removed: true };
    ctx.store.put(removed);
    return { removed };
  }
  const m = merge3(entry.mine, entry.base, theirs.body ?? '');
  if (!m.clean || tries <= 0) {
    const note = { ...entry, note: true, theirs: theirs.body ?? '', theirsOp: theirs.text_op, conflicts: m.conflicts };
    ctx.store.put(note);
    return { note };
  }
  const next = { key: entry.key, base: theirs.body ?? '', mine: m.text, op: stamp(ctx.me), seen: theirs.text_op, t: Date.now(), merged: true };
  ctx.store.put(next, entry.op);
  const r = await send({ ...ctx, guard: true }, next, tries - 1);
  return r.landed ? { ...r, merged: true, text: m.text } : r;
}

async function revealed(ctx, board) {
  const phase = (await ctx.db.remote.rows('get boards select phase where key = $1', [board]))[0]?.phase;
  return phase !== undefined && phase !== 'gather';
}

/** A note's choice: `text` (mine, or an edited merge) over the stamp it showed, or null to keep theirs. */
export async function choose(ctx, note, text) {
  ctx.store.drop(note.op);
  if (text === null) return { kept: true };
  return edit(ctx, { key: note.key, body: note.theirs, text_op: note.theirsOp }, text);
}

/**
 * Every entry not in flight in this tab and older than `before`, decided by
 * its stamp. `landed(key, op)` asks the feed (`get activity select op where
 * item = $1 and op = $2`), the server's own record of an edit that landed.
 */
export async function reconcile(ctx, landed, before = Date.now()) {
  const out = { landed: [], merged: [], notes: [], removed: [], up: [], lost: [], refused: [] };
  const list = ctx.store.list();
  // Another tab's entry is that tab's to decide while it lives (G14): its
  // own write's promise tells it. Once the tab is gone, it is this one's.
  const others = (e) => e.tab && e.tab !== ctx.tab && ctx.alive?.(e.tab);
  const todo = list.filter((e) => !(e.note || e.removed || e.lost || e.t > before || ctx.store.inflight.has(e.op) || others(e)));
  // Newest first: an entry landed if the row carries its stamp or the feed
  // holds it, and so did each earlier one of mine it chained on, since its
  // filter found that stamp on the server. A draft's edits write no feed
  // line, so two edits of a draft are decided by the second.
  const done = new Set();
  const mark = (op) => {
    for (let e = list.find((x) => x.op === op); e && !done.has(e.op); e = list.find((x) => x.op === e.seen)) done.add(e.op);
  };
  for (const e of [...todo].reverse()) {
    if (done.has(e.op)) continue;
    if (ctx.fresh) await ctx.fresh(e.key);
    const row = await ctx.db.from('items').where('key', e.key).select('text_op').first();
    if (row?.text_op === e.op || (await landed(e.key, e.op))) mark(e.op);
  }
  for (const e of todo) {
    // An earlier entry's draft, sent face up, took its later ones along.
    if (!ctx.store.list().some((x) => x.op === e.op)) continue;
    if (done.has(e.op)) {
      ctx.store.drop(e.op);
      out.landed.push(e);
      continue;
    }
    const r = await resolve(ctx, e);
    if (r.note) out.notes.push(r.note);
    else if (r.removed) out.removed.push(r.removed);
    else if (r.up) out.up.push(r);
    else if (r.lost) out.lost.push(r.lost);
    else if (r.merged) out.merged.push(r);
    else if (r.landed) out.landed.push(e);
    else out.refused.push(r);
  }
  return out;
}
