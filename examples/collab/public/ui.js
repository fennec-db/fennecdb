// DOM helpers: elements built by calls, text set as text, never markup.
export function h(tag, attrs = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined || v === false) continue;
    if (k.startsWith('on')) e.addEventListener(k.slice(2), v);
    else if (k === 'class') e.className = v;
    // The CSP's `style-src 'self'` refuses a style attribute; CSSOM is no attribute.
    else if (k === 'style') {
      for (const d of String(v).split(';')) {
        const i = d.indexOf(':');
        if (i > 0) e.style.setProperty(d.slice(0, i).trim(), d.slice(i + 1).trim());
      }
    } else e.setAttribute(k, v === true ? '' : String(v));
  }
  for (const k of kids.flat()) if (k !== null && k !== undefined && k !== false) e.append(k instanceof Node ? k : document.createTextNode(String(k)));
  return e;
}

export const $ = (sel, root = document) => root.querySelector(sel);

let toastTimer = null;
export function toast(text, kind = 'info') {
  const host = $('#toasts');
  const t = h('div', { class: `toast ${kind}`, role: 'status' }, text);
  host.append(t);
  clearTimeout(toastTimer);
  setTimeout(() => t.remove(), 6000);
}
