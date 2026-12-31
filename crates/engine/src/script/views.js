// View transitions. The pictures of the page before and after lie in a tree of
// their own on top of the document (see `views.rs`), where the styles of the
// page reach them as `::view-transition-old(name)` and the like.
({ $, S, doc, need, sealed, getters, hidden, marked, inner }) => {
const ViewTransition = sealed('ViewTransition', 'updateCallbackDone ready finished types'), ViewTransitionTypeSet = sealed('ViewTransitionTypeSet', '');
const TAGS = { '': 'fsview', '-group': 'fsviewgroup', '-image-pair': 'fsviewpair', '-old': 'fsviewold', '-new': 'fsviewnew' }, PATIENCE = 4000, MARK = 'data-fastshark-view';
let now = null;
const promised = () => { const r = {}; r.p = new Promise((ok, no) => { r.ok = ok; r.no = no; }); return r; };

getters(ViewTransitionTypeSet.prototype, { size() { return this[S].size; } });
for (const k of ['add', 'delete', 'has', 'clear', 'forEach', 'entries', 'keys', 'values']) ViewTransitionTypeSet.prototype[k] = { [k](...a) {
  if (/^(add|delete|has)$/.test(k)) { need(a, 1); a[0] = String(a[0]); }
  const s = this[S], v = k === 'forEach' ? s.forEach((v, w) => a[0].call(a[1], v, w, this)) : s[k](...a); if (now && now[S].types === this) tell(now[S]); return k === 'add' ? this : v;
} }[k];
hidden(ViewTransitionTypeSet.prototype, Symbol.iterator, ViewTransitionTypeSet.prototype.values);
const tell = s => marked(doc.documentElement, MARK, [...s.types[S]].join(' '));

// What the browser itself says about the parts.
const SHEET = `
fsview { position: fixed; inset: 0; display: block }
fsviewgroup { position: absolute; top: 0; left: 0; display: block; animation-duration: .25s; animation-fill-mode: both }
fsviewpair { position: absolute; inset: 0; display: block; animation-duration: inherit; animation-fill-mode: inherit; animation-delay: inherit; animation-timing-function: inherit; animation-iteration-count: inherit; animation-direction: inherit; animation-play-state: inherit }
fsviewold, fsviewnew { position: absolute; inset-block-start: 0; display: block; inline-size: 100%; block-size: auto; animation-duration: inherit; animation-fill-mode: inherit; animation-delay: inherit; animation-timing-function: inherit; animation-iteration-count: inherit; animation-direction: inherit; animation-play-state: inherit }
fsviewold { animation-name: -ua-view-transition-fade-out } fsviewnew { animation-name: -ua-view-transition-fade-in }
@keyframes -ua-view-transition-fade-out { to { opacity: 0 } }
@keyframes -ua-mix-blend-mode-plus-lighter { from { mix-blend-mode: plus-lighter } to { mix-blend-mode: plus-lighter } }
@keyframes -ua-view-transition-fade-in { from { opacity: 0 } }
style { display: none }`;
const quoted = n => '"' + n.replace(/["\\\n]/g, c => '\\' + c.codePointAt(0).toString(16) + ' ') + '"', key = n => n.replace(/[^\w-]/g, c => '_' + c.codePointAt(0).toString(16) + '_');
const parts = l => { const m = new Map(); for (let i = 0; i < l.length; i += 5) m.set(l[i], { classes: l[i + 1], w: l[i + 2], h: l[i + 3], at: l[i + 4] }); return m; };
const box = p => `width: ${p.w}px; height: ${p.h}px; transform: ${p.at}`;
const written = s => {
  let t = SHEET;
  for (const [name, p] of s.all) {
    const a = s.old.get(name), b = s.fresh.get(name), q = `[name=${quoted(name)}]`, moves = `-ua-view-transition-group-anim-${key(name)}`;
    t += `\nfsviewgroup${q} { ${box(b || a)}${a && b ? `; animation-name: ${moves}` : ''} }`;
    if (a && b) t += `\n@keyframes ${moves} { from { ${box(a)} } }\nfsviewpair${q} { isolation: isolate } fsviewold${q} { animation-name: -ua-view-transition-fade-out, -ua-mix-blend-mode-plus-lighter } fsviewnew${q} { animation-name: -ua-view-transition-fade-in, -ua-mix-blend-mode-plus-lighter }`;
  }
  return t;
};

const build = s => {
  const root = s.root = $.viewLayer(doc.documentElement); inner(root); const make = (tag, name, classes) => { const e = doc.createElement(tag); if (name !== undefined) e.setAttribute('name', name); if (classes) e.setAttribute('class', classes); return e; };
  // Those that go away lie where they were, the others as they are now.
  s.all = new Map([...s.old, ...s.fresh]); const names = [...s.all.keys()]; if (names.includes('root')) { names.splice(names.indexOf('root'), 1); names.unshift('root'); }
  s.sheet = make('style'); s.sheet.textContent = s.text = written(s); root.append(s.sheet);
  const top = make('fsview');
  for (const name of names) {
    const c = s.all.get(name).classes, group = make('fsviewgroup', name, c), pair = make('fsviewpair', name, c);
    for (const [tag, from] of [['fsviewold', s.old], ['fsviewnew', s.fresh]]) { const p = from.get(name); if (!p) continue; const e = make(tag, name, c); e.setAttribute('width', p.w); e.setAttribute('height', p.h); pair.append(e); }
    group.append(pair); top.append(group);
  }
  root.append(top); $.viewShow(root);
};

const clear = t => { const s = t[S]; if (s.state === 'done') return; const was = s.state; s.state = 'done'; clearTimeout(s.clock); if (now === t) { now = null; marked(doc.documentElement, MARK, null); } if (was !== 'waiting') $.viewEnd(doc.documentElement); };
// Without pictures. What the page wanted to change it still does.
const skip = (t, why) => { const s = t[S]; if (s.state === 'done') return; if (!s.called) $.task(() => call(t)); clear(t); s.isReady.no(why); s.updated.then(() => s.isOver.ok(), e => s.isOver.no(e)); };
const call = t => {
  const s = t[S]; if (s.called) return; s.called = true;
  let v; try { v = Promise.resolve(s.update ? s.update() : undefined); } catch (e) { v = Promise.reject(e); }
  v.then(() => s.isUpdated.ok(), e => { s.isUpdated.no(e); if (s.state !== 'done') { clear(t); s.isReady.no(e); s.isOver.no(e); } });
};
const twice = name => new DOMException(`Transition was aborted because of invalid state: there are several elements with the view-transition-name '${name}'`, 'InvalidStateError');
const begin = t => {
  const s = t[S]; if (s.state !== 'waiting') return;
  const l = $.viewTake(false); if (typeof l === 'string') return skip(t, twice(l));
  s.old = parts(l); s.state = 'held'; $.viewHold(true);
  s.clock = setTimeout(() => skip(t, new DOMException('Transition was aborted because of timeout in DOM update', 'TimeoutError')), PATIENCE);
  $.task(() => { call(t); s.updated.then(() => go(t), () => {}); });
};
const go = t => {
  const s = t[S]; if (s.state !== 'held') return; clearTimeout(s.clock);
  const l = $.viewTake(true); if (typeof l === 'string') return skip(t, twice(l));
  s.fresh = parts(l); s.state = 'moving'; s.size = innerWidth + 'x' + innerHeight; build(s); $.viewHold(false); s.isReady.ok(); requestAnimationFrame(() => step(t));
};
const step = t => {
  const s = t[S]; if (s.state !== 'moving') return;
  // As long as anything moves that belongs to it.
  const isAlive = [...s.root.querySelectorAll('*')].some(e => $.motions(e).some(([id]) => { const m = $.motionState(id); return m && (m[1] === 'running' || m[1] === 'paused'); }));
  if (!isAlive || !$.visible() || s.size !== innerWidth + 'x' + innerHeight) { clear(t); s.isOver.ok(); return; }
  if ($.viewMoved()) { const l = $.viewTake(true); if (typeof l === 'string') { clear(t); s.isOver.ok(); return; } const p = parts(l); for (const k of s.fresh.keys()) if (p.has(k)) s.fresh.set(k, p.get(k)); const w = written(s); if (w !== s.text) s.sheet.textContent = s.text = w; }
  requestAnimationFrame(() => step(t));
};
ViewTransition.prototype.skipTransition = { skipTransition() { const s = this[S]; if (s.state === 'moving') { clear(this); s.isOver.ok(); } else skip(this, new DOMException('Transition was skipped', 'AbortError')); } }.skipTransition;

const start = o => {
  const update = typeof o === 'function' ? o : o ? o.update : null, types = new ViewTransitionTypeSet(S, new Set([...(o && typeof o !== 'function' && o.types || [])].map(String)));
  if (update != null && typeof update !== 'function') throw new TypeError("Failed to execute 'startViewTransition' on 'Document': member update is not a function.");
  const isUpdated = promised(), isReady = promised(), isOver = promised(), t = new ViewTransition(S, { update, types, updateCallbackDone: isUpdated.p, updated: isUpdated.p, ready: isReady.p, finished: isOver.p, isUpdated, isReady, isOver, state: 'waiting', called: false });
  isReady.p.catch(() => {}); isOver.p.catch(() => {});
  if (now) now.skipTransition(); now = t; tell(t[S]);
  if (!$.visible()) skip(t, new DOMException('Transition was aborted because of invalid state', 'InvalidStateError')); else requestAnimationFrame(() => begin(t));
  return t;
};

// `::view-transition-old(name)` as an element, and the other way round.
const find = text => { const m = /^::view-transition(-group|-image-pair|-old|-new)?(?:\(\s*(.*?)\s*\))?$/.exec(text); return m && now ? $.viewPart(TAGS[m[1] || ''], (m[2] || '').replace(/\\(.)/g, '$1')) : null; };
const textOf = e => { const k = Object.keys(TAGS).find(k => TAGS[k] === e.localName); return k === undefined || !now || e.getRootNode() !== now[S].root ? null : `::view-transition${k}${k && `(${e.getAttribute('name')})`}`; };
return { ViewTransition, ViewTransitionTypeSet, start, find, textOf, active: () => now };
}
