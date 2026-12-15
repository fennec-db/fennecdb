// A word-level three-way merge of a card's text, over node-diff3.
//
// When two people edit one card, the second write is refused (its
// compare-and-set read a stamp that moved on). The words of the refused
// edit (`mine`) and of the one that won (`theirs`) both came from the text
// both started from (`base`): where they changed different words, both
// changes are kept, and the result goes again as a new compare-and-set.
// Where they changed the same words, there is no right answer, and the
// page shows a note with both.
//
// Words and the spaces between them are tokens of their own, so a merge
// keeps line breaks and spacing as written.
import { diff3Merge } from 'node-diff3';

export const tokens = (s) => String(s ?? '').split(/(\s+)/).filter((t) => t !== '');

/**
 * `{clean: true, text}` where the edits touch different words; otherwise
 * `{clean: false, text: null, conflicts}`, `conflicts` the regions where
 * both changed the same words, each `{mine, base, theirs}` as text.
 */
export function merge3(mine, base, theirs) {
  if (mine === theirs) return { clean: true, text: mine, conflicts: [] };
  if (base === theirs) return { clean: true, text: mine, conflicts: [] };
  if (base === mine) return { clean: true, text: theirs, conflicts: [] };
  const regions = diff3Merge(tokens(mine), tokens(base), tokens(theirs), { excludeFalseConflicts: true });
  const out = [];
  const conflicts = [];
  for (const r of regions) {
    if (r.ok) out.push(...r.ok);
    else conflicts.push({ mine: r.conflict.a.join(''), base: r.conflict.o.join(''), theirs: r.conflict.b.join('') });
  }
  return conflicts.length ? { clean: false, text: null, conflicts } : { clean: true, text: out.join(''), conflicts };
}
