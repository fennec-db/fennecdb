// The pending store: every card edit, kept in localStorage before its
// write is made, until it is known to have landed. No typed text is lost,
// across a refusal and across a reload.
//
// An edit is a compare-and-set on the stamp the editor read (`text_op`).
// Refused in this session, the write's promise rejects with its reason and
// the replica has already put the server's row back: the words merge
// (merge.js) and go again over the new stamp, at most three times, or a
// note opens with both texts. Refused after a reload, the refusal reaches
// only `onRefused`, with the statement and the reason but no values (G11),
// so at each `pushed()` every entry is decided by its own stamp: landed if
// the row carries it, or if the feed holds it (someone edited after it
// landed); refused otherwise, and merged as above. The store is per account
// and shared by its tabs, so a tab that closed before its write was answered
// (G14) is reconciled by the next.
import { merge3 } from './merge.js';

export const EDITED = 'edited by someone else';

let seq = 0;
/** A stamp `<sub>.<n>`: a person's successive changes carry successive ones, so an undo matches only its change. */
export const stamp = (me) => `${me}.${Date.now().toString(36)}${(seq++ % 1296).toString(36).padStart(2, '0')}`;

export class Pending {
  /** In-flight ops of this tab: their promise decides them, not the reconcile. */
  inflight = new Set();
  /** This tab's last landed edit of each card, `{op, body}`, until its echo comes back (G20). */
  answered = new Map();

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
 * `pushed()`, F7), `guard: false` for a card whose insert is unanswered,
 * which a `require` cannot reach yet (G8).
 */
export async function edit(ctx, card, text) {
  let base = card.body ?? '';
  let seen = card.text_op;
  const last = ctx.store.answered.get(card.key);
  if (last && seen !== last.op) {
    // G20: my last edit was answered before its echo, and an older echo of
    // mine came down the stream since and rolled the row back. Chain on the
    // stamp I landed, once the replica holds it (or someone else's newer
    // one), or the replica's own check refuses the edit.
    base = last.body;
    seen = last.op;
    await echoed(ctx.db, card.key, 'text_op', last.op, ctx.me);
  }
  const entry = { key: card.key, base, mine: text, op: stamp(ctx.me), seen, t: Date.now() };
  ctx.store.put(entry);
  return send(ctx, entry, 3);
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

/** A refused entry against the row as it stands: removed, landed, merged and sent again, or a note. */
export async function resolve(ctx, entry, tries = 3) {
  if (ctx.fresh) await ctx.fresh(entry.key);
  const theirs = await ctx.db.from('items').where('key', entry.key).select('key', 'body', 'text_op', 'gone_at').first();
  if (!theirs) return { gone: true, entry };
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
  const out = { landed: [], merged: [], notes: [], removed: [], refused: [] };
  for (const e of ctx.store.list()) {
    if (e.note || e.removed || e.t > before || ctx.store.inflight.has(e.op)) continue;
    if (ctx.fresh) await ctx.fresh(e.key);
    const row = await ctx.db.from('items').where('key', e.key).select('text_op').first();
    if (row?.text_op === e.op || (await landed(e.key, e.op))) {
      ctx.store.drop(e.op);
      out.landed.push(e);
      continue;
    }
    const r = await resolve(ctx, e);
    if (r.note) out.notes.push(r.note);
    else if (r.removed) out.removed.push(r.removed);
    else if (r.merged) out.merged.push(r);
    else if (r.landed) out.landed.push(e);
    else out.refused.push(r);
  }
  return out;
}
