// The wall: an SVG canvas, pannable and zoomable, drawn with DOM calls
// alone -- never markup from data, so a card's text is text whatever it
// holds. Items are kept by key and updated in place; the replica's live
// query hands over the whole board at the next frame, and cursors arrive
// from their own subscription.
const NS = 'http://www.w3.org/2000/svg';

export function el(tag, attrs = {}, ...kids) {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) if (v !== null && v !== undefined) e.setAttribute(k, String(v));
  for (const k of kids) e.append(k);
  return e;
}

/** Lines of at most `width` characters, broken at spaces: SVG text does not wrap. */
export function wrap(text, width = 26, max = 6) {
  const lines = [];
  let line = '';
  for (const word of String(text ?? '').split(/\s+/).filter(Boolean)) {
    if ((line + ' ' + word).trim().length > width && line) {
      lines.push(line);
      line = word;
    } else line = (line + ' ' + word).trim();
    if (lines.length === max) break;
  }
  if (line && lines.length < max) lines.push(line);
  return lines;
}

export class Canvas {
  #svg;
  #world;
  #layers;
  #nodes = new Map();
  #cursors = new Map();
  #view = { x: 0, y: 0, k: 1 };
  #drag = null;
  // Pointer gestures in a row that moved nothing: a double click opens a
  // card only when both its clicks were still, so two quick drags -- which
  // the browser counts as a double click too -- never open the editor.
  #still = 0;
  #pan = null;
  items = new Map();
  selected = new Set();
  tool = 'select';

  /** `on`: {drop(keys, dx, dy), drag(key, dx, dy), place(x, y, w, h), pick(key, e), point(x, y), open(key), plus(key)} */
  constructor(host, on) {
    this.on = on;
    this.#svg = el('svg', { class: 'wall', role: 'application', 'aria-label': 'board' });
    this.#world = el('g');
    this.#layers = { frames: el('g'), arrows: el('g'), cards: el('g'), dots: el('g'), cursors: el('g') };
    this.#world.append(...Object.values(this.#layers));
    this.#svg.append(el('defs', {}, el('pattern', { id: 'hatch', width: 8, height: 8, patternUnits: 'userSpaceOnUse', patternTransform: 'rotate(45)' }, el('line', { x1: 0, y1: 0, x2: 0, y2: 8, class: 'hatch' }))), this.#world);
    host.append(this.#svg);
    this.#svg.addEventListener('pointerdown', (e) => this.#down(e));
    this.#svg.addEventListener('pointermove', (e) => this.#move(e));
    this.#svg.addEventListener('pointerup', (e) => this.#up(e));
    this.#svg.addEventListener('dblclick', (e) => {
      if (this.#still < 2) return;
      // The pointer is captured on the svg from its pointerdown, so a double
      // click's target is the svg itself: the item is the one under it.
      const key = this.#keyAt(e) ?? document.elementFromPoint(e.clientX, e.clientY)?.closest?.('[data-key]')?.dataset.key ?? null;
      if (key) this.on.open?.(key);
    });
    this.#svg.addEventListener('wheel', (e) => this.#wheel(e), { passive: false });
    this.#apply();
  }

  get svg() {
    return this.#svg;
  }

  /** Board coordinates of a pointer event. */
  at(e) {
    const r = this.#svg.getBoundingClientRect();
    return { x: (e.clientX - r.left - this.#view.x) / this.#view.k, y: (e.clientY - r.top - this.#view.y) / this.#view.k };
  }

  #apply() {
    this.#world.setAttribute('transform', `translate(${this.#view.x} ${this.#view.y}) scale(${this.#view.k})`);
    this.#svg.style.backgroundPosition = `${this.#view.x}px ${this.#view.y}px`;
    this.#svg.style.backgroundSize = `${24 * this.#view.k}px ${24 * this.#view.k}px`;
  }

  #wheel(e) {
    e.preventDefault();
    const r = this.#svg.getBoundingClientRect();
    const px = e.clientX - r.left;
    const py = e.clientY - r.top;
    const k = Math.min(3, Math.max(0.2, this.#view.k * Math.exp(-e.deltaY / 500)));
    this.#view.x = px - ((px - this.#view.x) * k) / this.#view.k;
    this.#view.y = py - ((py - this.#view.y) * k) / this.#view.k;
    this.#view.k = k;
    this.#apply();
  }

  #keyAt(e) {
    return e.target.closest?.('[data-key]')?.dataset.key ?? null;
  }

  #down(e) {
    const p = this.at(e);
    const key = this.#keyAt(e);
    if (e.target.closest?.('[data-plus]')) return this.on.plus?.(e.target.closest('[data-plus]').dataset.plus);
    if (this.tool === 'hand' || e.button === 1 || (!key && this.tool === 'select')) {
      this.#pan = { x: e.clientX - this.#view.x, y: e.clientY - this.#view.y };
      this.#svg.setPointerCapture(e.pointerId);
      if (!key && this.tool === 'select') this.select([]);
      return;
    }
    if (this.tool === 'card' || this.tool === 'frame') {
      this.#drag = { place: true, x0: p.x, y0: p.y, x: p.x, y: p.y };
      this.#svg.setPointerCapture(e.pointerId);
      return;
    }
    if (!key) return;
    if (this.tool !== 'select') return this.on.pick?.(key, e);
    if (!this.selected.has(key)) this.select(e.shiftKey ? [...this.selected, key] : [key]);
    const it = this.items.get(key);
    if (!it || it.kind === 'dot') return;
    // A frame carries the cards in it.
    const keys = new Set(this.selected);
    for (const k of this.selected) if (this.items.get(k)?.kind === 'frame') for (const c of this.items.values()) if (c.parent === k && c.kind === 'card') keys.add(c.key);
    this.#drag = { keys: [...keys], lead: key, x0: p.x, y0: p.y, dx: 0, dy: 0 };
    this.#svg.setPointerCapture(e.pointerId);
  }

  #move(e) {
    const p = this.at(e);
    this.on.point?.(p.x, p.y);
    if (this.#pan) {
      this.#view.x = e.clientX - this.#pan.x;
      this.#view.y = e.clientY - this.#pan.y;
      return this.#apply();
    }
    const d = this.#drag;
    if (!d) return;
    if (d.place) {
      d.x = p.x;
      d.y = p.y;
      return;
    }
    d.dx = p.x - d.x0;
    d.dy = p.y - d.y0;
    for (const k of d.keys) this.#nodes.get(k)?.setAttribute('transform', `translate(${d.dx} ${d.dy})`);
    this.on.drag?.(d.lead, d.dx, d.dy);
  }

  #up(e) {
    if (this.#pan) {
      this.#pan = null;
      return;
    }
    const d = this.#drag;
    this.#drag = null;
    if (!d) return;
    if (d.place) {
      const w = Math.abs(d.x - d.x0);
      const h = Math.abs(d.y - d.y0);
      return this.on.place?.(Math.min(d.x, d.x0), Math.min(d.y, d.y0), w, h, e);
    }
    for (const k of d.keys) this.#nodes.get(k)?.removeAttribute('transform');
    if (Math.abs(d.dx) + Math.abs(d.dy) > 2) {
      this.#still = 0;
      this.on.drop?.(d.keys, Math.round(d.dx), Math.round(d.dy), d.lead);
    } else {
      this.#still++;
      this.on.drag?.(null, 0, 0);
    }
  }

  select(keys) {
    this.selected = new Set(keys);
    for (const [k, n] of this.#nodes) n.classList.toggle('selected', this.selected.has(k));
    this.on.selected?.([...this.selected]);
  }

  /** The board's rows, drawn: `text(key)` is the body to show (the pending store's while an edit waits, G13). */
  set(rows, { me, people, text }) {
    const seen = new Set();
    const dots = new Map();
    for (const r of rows) {
      seen.add(r.key);
      this.items.set(r.key, r);
      if (r.kind === 'dot') dots.set(r.parent, [...(dots.get(r.parent) ?? []), r]);
    }
    for (const k of [...this.items.keys()]) {
      if (!seen.has(k)) {
        this.items.delete(k);
        this.#nodes.get(k)?.remove();
        this.#nodes.delete(k);
      }
    }
    for (const r of rows) {
      if (r.kind === 'dot') continue;
      const node = this.#draw(r, { me, people, text: text(r), dots: dots.get(r.key) ?? [] });
      const had = this.#nodes.get(r.key);
      if (had) had.replaceWith(node);
      else this.#layer(r).append(node);
      this.#nodes.set(r.key, node);
    }
  }

  #layer(r) {
    return r.kind === 'frame' ? this.#layers.frames : r.kind === 'arrow' ? this.#layers.arrows : this.#layers.cards;
  }

  #draw(r, { me, people, text, dots }) {
    const g = el('g', { 'data-key': r.key, class: `item ${r.kind}${this.selected.has(r.key) ? ' selected' : ''}` });
    const person = people.get(r.author);
    if (r.kind === 'frame') {
      g.append(
        el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, rx: 6, class: 'frame-box' }),
        el('text', { x: r.x + 14, y: r.y + 28, class: 'stamp' }, document.createTextNode(String(r.body ?? 'Frame').toUpperCase())),
      );
      return g;
    }
    if (r.kind === 'arrow') {
      const a = this.items.get(r.parent);
      const b = this.items.get(r.target);
      if (!a || !b) return g;
      const [x1, y1, x2, y2] = [a.x + a.w / 2, a.y + a.h / 2, b.x + b.w / 2, b.y + b.h / 2];
      const mx = (x1 + x2) / 2 + (y2 - y1) * 0.15;
      const my = (y1 + y2) / 2 - (x2 - x1) * 0.15;
      g.append(el('path', { d: `M${x1} ${y1} Q${mx} ${my} ${x2} ${y2}`, class: 'arrow-line' }));
      return g;
    }
    const face = r.hidden && r.author !== me;
    g.append(
      el('rect', { x: r.x, y: r.y, width: r.w, height: r.h, rx: 3, class: 'card-box' }),
      el('rect', { x: r.x, y: r.y, width: r.w, height: 8, class: 'band', fill: r.color ?? person?.color ?? '#999' }),
    );
    if (face) {
      g.append(
        el('rect', { x: r.x, y: r.y + 8, width: r.w, height: r.h - 8, fill: 'url(#hatch)', class: 'face-down' }),
        el('text', { x: r.x + r.w / 2, y: r.y + r.h / 2 + 10, class: 'initial' }, document.createTextNode((person?.name ?? '?').slice(0, 1).toUpperCase())),
      );
    } else {
      for (let i = 0; i < 5; i++) g.append(el('line', { x1: r.x + 10, x2: r.x + r.w - 10, y1: r.y + 32 + i * 18, y2: r.y + 32 + i * 18, class: 'rule' }));
      wrap(text, Math.floor(r.w / 7.4)).forEach((line, i) => g.append(el('text', { x: r.x + 12, y: r.y + 28 + i * 18, class: 'card-text' }, document.createTextNode(line))));
      if (r.hidden) g.append(el('text', { x: r.x + r.w - 10, y: r.y + 24, class: 'draft-tag' }, document.createTextNode('draft')));
      const plus = el('g', { 'data-plus': r.key, class: 'plus' }, el('rect', { x: r.x + r.w - 44, y: r.y + r.h - 24, width: 36, height: 18, rx: 9 }), el('text', { x: r.x + r.w - 26, y: r.y + r.h - 11 }, document.createTextNode(`+${r.plus ?? 0}`)));
      g.append(plus);
    }
    dots.forEach((d, i) => g.append(el('circle', { cx: r.x + 14 + i * 14, cy: r.y + r.h - 14, r: 6, class: 'dot', fill: people.get(d.author)?.color ?? '#c00', 'data-dot': d.key })));
    return g;
  }

  /** Another person's cursor, and the item they drag drawn at its live offset under their nib. */
  cursor(c) {
    let n = this.#cursors.get(c.member);
    if (!c.x && c.x !== 0) return;
    if (!n) {
      n = el('g', { class: 'cursor' });
      n.append(el('path', { d: 'M0 0 L4 14 L7 9 L13 8 Z', fill: c.color }), el('text', { x: 14, y: 22, class: 'nametag', fill: c.color }, document.createTextNode(c.name ?? '')));
      this.#layers.cursors.append(n);
      this.#cursors.set(c.member, n);
    }
    n.setAttribute('transform', `translate(${c.x} ${c.y}) scale(${1 / this.#view.k})`);
    for (const [k, node] of this.#nodes) {
      if (k === c.drag) {
        node.setAttribute('transform', `translate(${c.dx ?? 0} ${c.dy ?? 0})`);
        node.classList.add('dragged');
        node.style.setProperty('--ring', c.color);
      } else if (node.dataset.dragBy === c.member) node.removeAttribute('transform');
      node.dataset.dragBy = k === c.drag ? c.member : node.dataset.dragBy === c.member ? '' : (node.dataset.dragBy ?? '');
      if (k !== c.drag && node.dataset.dragBy === '') node.classList.remove('dragged');
    }
  }

  forget(member) {
    this.#cursors.get(member)?.remove();
    this.#cursors.delete(member);
  }
}
