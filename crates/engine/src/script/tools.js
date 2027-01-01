// The page's end of the inspector: it answers questions about the page, and
// tells what has changed. Only there while somebody inspects the page. Pages
// may have changed everything they can reach, so nothing here relies on that.
({ $, S, doc, parse, quote, sheetsIn, sheetText, styleOf, inspect, MutationObserver, later, loads, listen }) => {
const at = Array.prototype, each = (l, f) => { for (let i = 0; i < l.length; i++) f(l[i], i); }, cut = (t, n) => t.length > n ? t.slice(0, n) + '…' : t;
// Without `toJSON` of the page.
const json = v => { if (typeof v === 'string') return quote(v); if (v === null || v === undefined || typeof v !== 'object') return v === undefined ? 'null' : String(v); let t = ''; if (v instanceof Array) { each(v, x => { t += (t ? ',' : '') + json(x); }); return `[${t}]`; } for (const k in v) t += `${t ? ',' : ''}${quote(k)}:${json(v[k])}`; return `{${t}}`; };
const say = m => $.toolSay(json(m));

// ---- Nodes, which have numbers at the other end ----
let last = 0; const ids = new Map(), nodes = new Map(), opened = new Set();
const idOf = n => { let i = ids.get(n); if (!i) { ids.set(n, i = ++last); nodes.set(i, n); } return i; };
const nodeOf = i => { const n = nodes.get(i); if (!n) throw new Error('Ez az elem már nincs meg.'); return n; };
const shadow = n => n.nodeType === 1 ? $.shadowRoot(n) : null;
const below = n => { const l = [], s = shadow(n); if (s) l.push(s); if (n.localName === 'template' && n.content) l.push(n.content); for (let c = n.firstChild; c; c = c.nextSibling) if (c.nodeType !== 3 || /\S/.test(c.data)) l.push(c); return l; };
const above = n => n.parentNode || n.host || null;
const tell = n => {
  const l = below(n), o = { id: idOf(n), t: n.nodeType, n: n.nodeType === 1 ? n.nodeName.toLowerCase() === n.localName ? n.localName : n.nodeName : n.nodeName, k: l.length };
  if (n.nodeType === 1) { o.a = []; each(n.attributes, a => { o.a.push([a.name, cut(a.value, 2000)]); }); if (l.length === 1 && l[0].nodeType === 3 && l[0].data.length <= 120) o.one = [idOf(l[0]), l[0].data]; }
  else if (n.nodeType === 3 || n.nodeType === 8 || n.nodeType === 4) o.x = cut(n.data, 5000);
  else if (n.nodeType === 11) o.n = n.host ? '#shadow-root' : '#tartalom';
  return o;
};
const MANY = 1000;
const open = n => { opened.add(idOf(n)); if (n.nodeType === 11) watch(n); const l = below(n), o = []; each(l, (c, i) => { if (i < MANY) o.push(tell(c)); }); return { id: idOf(n), list: o, more: Math.max(l.length - MANY, 0) }; };

// What has changed, a few times a second.
let changed = new Set(), waits = false;
const watcher = new MutationObserver(records => {
  each(records, r => { const n = r.type === 'characterData' ? above(r.target) : r.target; if (n && ids.has(n)) changed.add(ids.get(n)); if (r.type !== 'childList') { const p = above(n || r.target); if (p && ids.has(p)) changed.add(ids.get(p)); } });
  if (!waits && changed.size) { waits = true; later(() => { waits = false; const l = []; changed.forEach(i => { if (nodes.has(i) && l.length < 200) l.push(i); }); changed = new Set(); tidy(); if (l.length) say({ on: 'changed', list: l }); }, 250); }
});
const watch = n => watcher.observe(n, { childList: true, attributes: true, characterData: true, subtree: true });
// Nodes that are gone must not stay because of this.
const tidy = () => { nodes.forEach((n, i) => { let p = n; while (above(p)) p = above(p); if (p !== doc && p.nodeType !== 11) { nodes.delete(i); ids.delete(n); opened.delete(i); } }); };

// ---- Styles ----
const pieces = t => { const l = []; let from = 0, depth = 0, q = ''; for (let i = 0; i <= t.length; i++) { const c = t[i]; if (c === '\\') { i++; continue; } if (q) { if (c === q) q = ''; continue; } if (c === '"' || c === "'") q = c; else if (c === '(' || c === '{' || c === '[') depth++; else if (c === ')' || c === '}' || c === ']') depth--; else if (c === undefined || c === ';' && depth <= 0) { const d = t.slice(from, i), k = d.indexOf(':'); from = i + 1; if (k > 0) l.push([d.slice(0, k).trim(), d.slice(k + 1).trim()]); } } return l; };
const SHORT = /^(margin|padding|background|animation|transition|flex|list-style|overflow|inset|text-decoration|font|border(-(top|right|bottom|left|width|style|color|radius))?|outline)$/, ALONE = /^(border-(radius|collapse|spacing)|outline-offset|font-(feature|palette|size-adjust|synthesis|variation).*)$/;
const covers = (a, b) => a === b || a === 'all' && !b.startsWith('--') || SHORT.test(a) && b.startsWith(a + '-') && !ALONE.test(b) || /^border-(width|style|color)$/.test(a) && /^border-(top|right|bottom|left)-/.test(b) && b.endsWith(a.slice(6));
const declared = t => pieces(t).map(([n, v]) => { const m = /\s*!\s*important$/i.exec(v); const name = n.startsWith('--') ? n : n.toLowerCase(); return { n: name, v: m ? v.slice(0, m.index) : v, i: !!m, bad: !name.startsWith('--') && !$.supports(`(${name}: ${m ? v.slice(0, m.index) : v})`) }; });
const rulesOf = e => {
  const all = [], root = e.getRootNode(); let order = 0;
  const read = (s, where) => { let t = null; try { t = sheetText(s); } catch {} if (t === null && s.ownerNode) t = $.toolLinked(s.ownerNode); const m = s.media && s.media.mediaText; if (!t || m && !$.media(m)) return; const l = $.toolWritten(e, t); for (let i = 0; i < l.length; i += 5) all.push({ s: l[i], w: l[i + 1], d: declared(l[i + 2]), o: l[i + 3] ? l[i + 3].split('\n') : [], p: l[i + 4], f: where, at: order++ }); };
  each(sheetsIn(root), s => read(s, s.href || '<style>')); each(root.adoptedStyleSheets || [], s => read(s, 'szkript'));
  const isLow = r => r.o.some(t => t.startsWith('@layer')); all.sort((a, b) => isLow(b) - isLow(a) || a.w - b.w || a.at - b.at); all.reverse();
  const own = { s: 'element.style', own: true, d: declared(e.getAttribute('style') || ''), o: [], p: false, f: '' }, list = [own, ...all];
  // What something stronger says does not count.
  for (const important of [true, false]) for (let i = 0; i < list.length; i++) if (!list[i].p) for (let j = list[i].d.length; j--;) { const d = list[i].d[j]; if (d.i !== important || d.bad) continue; if (won.some(w => covers(w, d.n))) d.off = true; else won.push(d.n); }
  won.length = 0; return list;
};
const won = [];
const sides = (c, k, end = '') => ['top', 'right', 'bottom', 'left'].map(s => parseFloat(c.getPropertyValue(`${k}-${s}${end}`)) || 0);
const boxOf = e => { const c = styleOf(e), r = e.getBoundingClientRect(); return { x: r.left, y: r.top, w: r.width, h: r.height, margin: sides(c, 'margin'), border: sides(c, 'border', '-width'), padding: sides(c, 'padding'), shown: c.display !== 'none', display: c.display, position: c.position }; };
const elementOf = n => { while (n && n.nodeType !== 1) n = above(n); return n || doc.documentElement; };
const light = n => { if (!n) return $.toolLight(null, 0, 0, 0, 0); const e = elementOf(n); $.toolLight(e, ...sides(styleOf(e), 'margin')); };

// ---- The console ----
let chosen = null, before;
const HELP = { $0: () => chosen, $_: () => before, $: () => (s, r = doc) => r.querySelector(s), $$: () => (s, r = doc) => [...r.querySelectorAll(s)] };
const run = async code => {
  const made = []; for (const k in HELP) if (!(k in window)) { Object.defineProperty(window, k, { get: HELP[k], configurable: true, enumerable: false }); made.push(k); }
// An object is not a block, and `await` is possible everywhere.
  const attempt = all => $.toolRun(all.find(t => $.toolReadable(t)) || all[0]);
  try { const waits = /\bawait\b/.test(code); let v = attempt(waits ? [code, `(async () => (${code}\n))()`, `(async () => { ${code}\n})()`] : /^\s*\{[^]*\}\s*$/.test(code) ? [`(${code}\n)`, code] : [code]); if (waits) v = await v; before = v; return { text: cut(inspect(v, 1), 20000), kind: v === null ? 'null' : typeof v, node: v && $.isNode(v) ? idOf(v) : 0 }; }
  catch (e) { return { text: inspect(e).split('\n').filter(l => !/^\s+at .*\b(tools|fastshark):\d/.test(l)).join('\n'), kind: 'error' }; } finally { for (const k of made) delete window[k]; }
};

// ---- What can be asked ----
const store = k => { const l = []; try { const s = window[k]; for (let i = 0; i < s.length; i++) { const n = s.key(i); l.push([n, cut(s.getItem(n) || '', 5000)]); } } catch {} return l; };
const ASK = {
  start() { const p = doc.contentType; return { url: doc.URL, title: doc.title, type: p, root: tell(doc), open: open(doc) }; },
  open: ({ id }) => open(nodeOf(id)),
  tell: ({ id }) => tell(nodeOf(id)),
  // After `changed`: the nodes, and what is in those that are open there.
  news: ({ list }) => { const l = []; each(list, ([id, isOpen]) => { const n = nodes.get(id); if (n) l.push([tell(n), isOpen ? open(n) : null]); }); return l; },
  // Everything around a node, so that it can be seen.
  path({ id }) { const l = []; for (let n = above(nodeOf(id)); n; n = above(n)) l.unshift(open(n)); return l; },
  clicked() { const e = $.toolClicked(); return e ? idOf(e) : 0; },
  choose({ id }) { chosen = id ? nodeOf(id) : null; },
  light({ id }) { light(id ? nodes.get(id) : null); },
  pick({ on }) { $.toolPick(on); if (!on) light(null); },
  styles({ id }) { const e = elementOf(nodeOf(id)); return { rules: rulesOf(e), box: boxOf(e) }; },
  computed({ id }) { const c = styleOf(elementOf(nodeOf(id))), l = []; for (let i = 0; i < c.length; i++) l.push([c[i], cut(c.getPropertyValue(c[i]), 1000)]); return l; },
  attr({ id, old, name, value }) { const e = nodeOf(id); if (old && old !== name) e.removeAttribute(old); if (name) e.setAttribute(name, value); },
  text({ id, value }) { nodeOf(id).data = value; },
  html({ id }) { const n = nodeOf(id); return n.nodeType === 1 ? n.outerHTML : n.nodeType === 11 ? n.innerHTML : n.nodeType === 9 ? n.documentElement.outerHTML : n.data; },
  setHtml({ id, value }) { const n = nodeOf(id); if (n.nodeType === 1 && n.parentNode) n.outerHTML = value; },
  drop({ id }) { const n = nodeOf(id); if (n.nodeType !== 9 && n.parentNode) n.parentNode.removeChild(n); },
  show({ id }) { elementOf(nodeOf(id)).scrollIntoView({ block: 'center' }); },
  run: ({ code }) => run(code),
  find({ text }) {
    const l = [], seen = new Set(), add = n => { if (l.length < 200 && !seen.has(n)) { seen.add(n); l.push(idOf(n)); } }, low = text.toLowerCase(); if (!low) return l;
    const roots = []; const walk = n => { if (n.nodeType === 11 || n.nodeType === 9) roots.push(n); else if (n.nodeType === 1) { let is = n.localName.includes(low) || `<${n.localName}` === low; if (!is) each(n.attributes, a => { is = is || a.name.includes(low) || a.value.toLowerCase().includes(low); }); if (is) add(n); } else if (n.nodeType === 3 && n.data.toLowerCase().includes(low)) add(n); each(below(n), walk); };
    walk(doc); if ($.isSelector(text)) each(roots, r => each(r.querySelectorAll(text), add)); return l;
  },
  loads: ({ from }) => { const l = loads(); return { all: l.length, list: l.slice(from) }; },
  store: () => ({ local: store('localStorage'), session: store('sessionStorage'), cookies: doc.cookie ? doc.cookie.split('; ').map(t => { const i = t.indexOf('='); return [t.slice(0, i), t.slice(i + 1)]; }) : [] }),
  keep({ where, name, value }) { if (where === 'cookies') doc.cookie = value === null ? `${name}=; path=/; expires=Thu, 01 Jan 1970 00:00:00 GMT` : `${name}=${value}; path=/`; else { const s = window[where === 'local' ? 'localStorage' : 'sessionStorage']; if (value === null) s.removeItem(name); else s.setItem(name, value); } },
};
$.toolPicked = (e, isOver) => { light(e); if (isOver) { $.toolPick(false); light(null); } say({ on: 'picked', id: idOf(e), over: isOver }); };
watch(doc); listen(true);
return {
  async heard(text) { const q = parse(text); let r; try { const f = Object.hasOwn(ASK, q.do) ? ASK[q.do] : null; r = f ? await f(q) : null; } catch (e) { return say({ n: q.n, error: cut(String(e && e.message || e), 500) }); } say({ n: q.n, ok: r === undefined ? null : r }); },
  end() { watcher.disconnect(); $.toolPick(false); light(null); listen(false); delete $.toolPicked; },
};
}
