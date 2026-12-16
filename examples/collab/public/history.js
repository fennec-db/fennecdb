// The feed and a card's history, both read from `activity`, which only
// bindings and the facilitator's statements write. A draft's text never
// reaches either: its insert's line carries none, and an edit is logged
// only once the card is face up.
import { h } from './ui.js';

const ago = (at) => {
  const s = Math.max(0, Math.round((Date.now() - Date.parse(at)) / 1000));
  return s < 60 ? `${s}s` : s < 3600 ? `${Math.round(s / 60)}m` : `${Math.round(s / 3600)}h`;
};

/** "Mara moved 'Flaky deploys'": the line a feed row reads as. */
export function line(a, nameOf, titleOf) {
  const what = a.item ? titleOf(a.item) : '';
  return `${nameOf(a.actor)} ${a.verb}${what ? ` ‘${what}’` : ''}`;
}

export function renderFeed(host, rows, nameOf, titleOf) {
  host.replaceChildren(...rows.map((a) => h('li', { class: `feed-${a.verb.replace(/\s+/g, '-')}` }, h('span', {}, line(a, nameOf, titleOf)), h('time', { datetime: a.at }, ago(a.at)))));
}

/** A card's earlier texts, newest first, each with Restore (an edit back to it, as any edit). */
export async function renderHistory(host, db, key, nameOf, restore) {
  // The feed lives on the server: offline, say so rather than leave the
  // read's rejection unhandled (a browser test saw one per card selected).
  let rows;
  try {
    rows = await db.remote.rows("get activity select actor, verb, body, was, at where item = $1 and verb = 'edited' order at desc limit 50", [key]);
  } catch {
    return host.replaceChildren(h('p', { class: 'muted' }, 'The history comes back with the network.'));
  }
  if (!rows.length) return host.replaceChildren(h('p', { class: 'muted' }, 'No edits yet.'));
  host.replaceChildren(
    ...rows.map((r) =>
      h('li', {},
        h('div', { class: 'hist-text' }, r.body ?? ''),
        h('div', { class: 'hist-meta' }, `${nameOf(r.actor)} · ${ago(r.at)} ago`),
        h('button', { class: 'link', onclick: () => restore(r.was ?? '') }, 'Restore the text before'),
      ),
    ),
  );
}
