// The board out of the app: JSON (one read-only /batch, so every part is
// of one snapshot at one Fennec-Seq), SVG (the canvas as drawn) and
// Markdown (frames with their cards, ranked by dots, then by +1s).
export async function snapshot(db, board) {
  const r = await db.remote.batch([
    ['get boards where key = $1', [board]],
    ['get items where board = $1 and gone_at is null', [board]],
    ['get members where board = $1', [board]],
    ['get activity where board = $1 order at desc limit 10000', [board]],
  ]);
  const [boards, items, members, activity] = r.results.map((x) => x.rows ?? x);
  return { seq: r.seq, board: boards[0] ?? null, items, members, activity };
}

export function markdown(snap, nameOf) {
  const items = snap.items;
  const dots = (k) => items.filter((i) => i.kind === 'dot' && i.parent === k).length;
  const rank = (a, b) => dots(b.key) - dots(a.key) || (b.plus ?? 0) - (a.plus ?? 0);
  const cards = items.filter((i) => i.kind === 'card' && !i.hidden);
  const out = [`# ${snap.board?.title ?? 'Board'}`, ''];
  const frames = items.filter((i) => i.kind === 'frame');
  for (const f of [...frames, { key: null, body: 'Not in a frame' }]) {
    const mine = cards.filter((c) => (f.key ? c.parent === f.key : !frames.some((x) => x.key === c.parent))).sort(rank);
    if (!mine.length) continue;
    out.push(`## ${f.body ?? 'Frame'}`, '');
    for (const c of mine) out.push(`- ${String(c.body ?? '').replace(/\n/g, ' ')} (${dots(c.key)} dots, +${c.plus ?? 0}, ${nameOf(c.author)})`);
    out.push('');
  }
  return out.join('\n');
}

export function svgOf(svg) {
  const copy = svg.cloneNode(true);
  copy.setAttribute('xmlns', 'http://www.w3.org/2000/svg');
  return new XMLSerializer().serializeToString(copy);
}

export function download(name, type, text) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(new Blob([text], { type }));
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 1000);
}
