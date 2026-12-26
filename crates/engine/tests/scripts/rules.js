const el = document.head.appendChild(document.createElement('style'));
el.textContent = `@import url("data:text/css,") screen; @layer a, b;
.x>p , #y { color : red; top:0 }  /* note */
@media (min-width:100px) and (max-width: 5000px) { .x { top: 1px } .z::before { left: 2px } }
@media print { .x { color: blue } }
@supports (display:grid) { i { color: green } }
@keyframes k { from { opacity: 0 } 50%, 75% { opacity: .5 } to { opacity: 1 } }
@font-face { font-family: F; src: url(f.woff) }
@layer c { b { color: red } }
[data-a=b]:hover { width: 1px !important }`;
const box = document.body.appendChild(document.createElement('div')); box.className = 'x'; box.innerHTML = '<p>1</p><i>2</i>';
const p = box.firstChild, color = () => getComputedStyle(p).color, s = el.sheet, r = s.cssRules;
const error = f => { try { f(); return 'none'; } catch (e) { return e.name; } };
check('kinds', () => Array.prototype.map.call(r, x => x.constructor.name + x.type).join());
check('texts', () => Array.prototype.map.call(r, x => x.cssText));
check('lists', () => [String(r), Array.isArray(r), Array.isArray(document.querySelectorAll('p')), r === s.cssRules, r[2] === r.item(2), r.length, String(r.item(99)), [...r].length].join());
check('sheet', () => [String(s), s.type, s.href, s.ownerNode === el, s.disabled, s.media.length, s.title, document.styleSheets.length > 0, String(document.styleSheets), document.styleSheets === document.styleSheets].join());
check('selector', () => { const q = r[2]; const out = [q.selectorText, color()]; q.selectorText = '.none'; out.push(q.selectorText, color()); q.selectorText = '123'; q.selectorText = '.x  p'; out.push(q.selectorText, color()); return out.join(); });
check('style', () => { const q = r[2]; q.style.color = 'rgb(1, 2, 3)'; const out = [color(), q.style[0], q.style.parentRule === q]; q.style.setProperty('color', 'blue', 'important'); out.push(q.cssText, q.style.getPropertyPriority('color')); q.style.removeProperty('color'); out.push(color()); return out.join('|'); });
check('insert', () => { const i = s.insertRule('.x p { color: rgb(9, 9, 9) }', s.cssRules.length); const out = [i, r.length, color(), r[i].parentStyleSheet === s, r[i].parentRule]; const q = r[i]; s.deleteRule(i); out.push(r.length, color(), q.parentStyleSheet); return out.join(); });
check('errors', () => [error(() => s.insertRule('p { }', 99)), error(() => s.insertRule('nothing', 0)), error(() => s.insertRule('p{} b{}', 0)), error(() => s.deleteRule(99)), error(() => s.insertRule('@import "x"', r.length)), error(() => s.insertRule('p{}', 0)), error(() => new CSSRule())].join());
check('media', () => { const m = r[3]; const out = [m.conditionText, m.media.mediaText, m.media.length, String(m.media), m.cssRules.length, m.cssRules[0].parentRule === m]; m.insertRule('.x p { color: rgb(4, 4, 4) }', 0); out.push(color(), m.cssRules.length); m.media.mediaText = 'print'; out.push(m.conditionText, color()); m.media.mediaText = 'all'; out.push(color()); m.deleteRule(0); out.push(color()); return out.join('|'); });
check('media list', () => { const m = r[4].media; m.appendMedium('screen'); m.appendMedium('print'); const out = [m.mediaText, m.length, m.item(0), m[1]]; m.deleteMedium('print'); out.push(m.mediaText, error(() => m.deleteMedium('tv'))); m.mediaText = 'print'; return out.join('|'); });
check('keyframes', () => { const k = r[6], out = [k.name, k.length, k[1].keyText, k.findRule('to').style.opacity, String(k.findRule('10%'))]; k.appendRule('10% { opacity: .1 }'); out.push(k.length, k.findRule('10%').cssText); k.deleteRule('10%'); out.push(k.cssRules.length); k[1].keyText = '20%'; out.push(k[1].cssText, error(() => { k[1].keyText = 'x'; })); k.name = 'n'; out.push(k.name); return out.join('|'); });
check('import', () => [r[0].href, r[0].media.mediaText, String(r[0].styleSheet), r[0].styleSheet.ownerRule === r[0]].join());
check('disabled', () => { const before = getComputedStyle(box).top; s.disabled = true; const out = [before, s.disabled, getComputedStyle(box).top]; s.disabled = false; out.push(getComputedStyle(box).top); return out.join(); });
check('new text', () => { const old = el.sheet; el.textContent = '.x p { color: rgb(7, 7, 7) }'; return [el.sheet === old, old.ownerNode, el.sheet.cssRules.length, color()].join(); });
check('constructed', () => {
  const c = new CSSStyleSheet({ media: 'screen' }); c.replaceSync('.x p { color: rgb(5, 5, 5) !important } @import "x";'); document.adoptedStyleSheets = [c];
  const out = [c.cssRules.length, c.ownerNode, c.media.mediaText, color()]; c.cssRules[0].style.setProperty('color', 'rgb(6, 6, 6)', 'important'); out.push(color()); c.insertRule('.x p { color: rgb(8, 8, 8) !important }', 1); out.push(color()); c.disabled = true; out.push(color()); document.adoptedStyleSheets = []; return [...out, color()].join('|');
});
check('declaration', () => { const e = document.createElement('p'); e.style.cssText = 'color:red; --a:b; nonsense: 1; top: 1px !important; top: 2px'; return [e.getAttribute('style'), e.style.length, [...e.style].join(), e.style[9]].map(String).join('|'); });
check('supports', () => [CSS.supports('margin', '10px 20px'), CSS.supports('margin', 'what'), CSS.supports('color', 'red'), CSS.supports('nonsense', '1'), CSS.supports('--a', 'b'), CSS.supports('(display: grid) and (color: red)'), CSS.supports(' color', 'red')].join());
check('gone', () => { const old = el.sheet; el.remove(); return [el.sheet, old.cssRules.length].join(); });
check('load', () => new Promise(ok => { const e = document.createElement('style'); e.textContent = 'u{}'; e.onload = v => ok(v.type + (v.target === e)); document.head.append(e); }));
check('nested', () => { const s = document.createElement('style'); s.textContent = `.na { color: red; & .nb { color: blue } .nc { color: green } > p { margin: 5px } margin: 3px; --x: { a: b }; padding: 2px; }
  .na, #ni { &.nd { width: 50px } .ne & { width: 60px } & + & { height: 7px } @media (min-width: 1px) { height: 9px; .nb { height: 11px } } @supports (display: grid) { & { border: 1px solid } } @layer q { width: 33px } }
  .nf { .ng &, .nh { width: 70px } &::before { content: 'x'; width: 9px; display: block } span& { width: 80px } }
  .nk { color: red; .nl { &:not(.nm) { width: 21px } + .nn { width: 22px } } color: teal }
  @media (min-width: 1px) { .no { .np { width: 31px } } } .nq { width: 1px; &:is(.nq) { width: 41px } } .nq.nq { width: 42px } .nr:is(h1, .nr) { a, b { width: 51px } }`; const d = document.createElement('div'); d.style.width = '400px';
  d.innerHTML = '<div class=na><span class=nb>b</span><span class=nc>c</span><p>p</p></div><div class="na nd"></div><div class=na></div><div class=ne><div class=na id=ni></div></div><div class=nf><div class=nh></div></div><div class=ng><div class=nf></div></div><span class=nf style="display:block"></span><div class=nk><div class=nl></div><div class=nn></div><div class="nl nm"></div></div><div class=no><div class=np></div></div><div class=nq></div><div class=nr><b style="display:block"></b></div>';
  document.body.append(s, d); const out = [...d.querySelectorAll('*')].map(e => { const s = getComputedStyle(e); return [e.className, s.color, s.width, s.margin, s.padding, s.borderTopWidth].join(' '); }); s.remove(); d.remove(); return out; });
check('container', async () => { const s = document.createElement('style'); s.textContent = `.ca { container-type: inline-size; width: 500px; padding: 0 10px } .cb { container: side / size; width: 200px; height: 90px }
  @container (min-width: 400px) { .cx { color: red } @container side (height < 100px) { .cx { width: 31px } } } @container side (width > 300px) { .cx { color: blue } } @container (200px <= inline-size < 400px) { .cx { height: 13px } }
  @container none (min-width: 1px) { .cx { color: pink } } @container not (min-width: 300px) { .cx { margin: 2px } } .cy { @container (min-width: 450px) { display: flex; & > i { width: 41px } } } @container (orientation: landscape) { .cx { padding: 1px } }`;
  const d = document.createElement('div'); d.innerHTML = '<div class=ca><div class=cx></div><div class=cy><i></i></div><div class=cb><p class=cx></p></div></div><div class=cx></div>'; document.body.append(s, d);
  const look = () => [...d.querySelectorAll('.cx,.cy,i')].map(e => { e.getBoundingClientRect(); const s = getComputedStyle(e); return [s.color, s.width, s.height, s.margin, s.padding, s.display].join(' '); }); const out = [look()];
  d.querySelector('.ca').style.width = '300px'; out.push(look()); d.querySelector('.cb').style.cssText = 'width:310px;height:120px'; out.push(look()); d.querySelector('.ca').style.width = ''; d.querySelector('.cb').style.containerType = 'normal'; out.push(look());
  out.push(getComputedStyle(d.firstChild).containerType, getComputedStyle(d.querySelector('.cb')).containerName, CSS.supports('container-type: size'), matchMedia('(scripting: enabled)').matches); s.remove(); d.remove(); return out; });
check('styles of hidden', () => { const s = document.createElement('style'); s.textContent = '.ha { display: none; color: red; --v: 7px } .hb { display: flex; width: 40px; padding: var(--v) } .hb > span { font-size: 2em; margin: 1em }'; const d = document.createElement('div'); d.innerHTML = '<div class=ha style="font-size:20px"><div class=hb><span>x</span><i hidden></i><b></b></div></div>'; document.body.append(s, d);
  const out = [...d.querySelectorAll('*')].map(e => { const s = getComputedStyle(e); return [s.display, s.color, s.width, s.paddingTop, s.fontSize, s.marginLeft, s.fontWeight].join(' '); }); d.querySelector('.hb').style.color = 'blue'; out.push(getComputedStyle(d.querySelector('span')).color); d.firstChild.className = ''; out.push(getComputedStyle(d.querySelector('span')).marginLeft); s.remove(); d.remove(); return out; });
