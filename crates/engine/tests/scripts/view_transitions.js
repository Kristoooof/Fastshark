// The page turns into another one, with pictures of both.
document.body.innerHTML = `<style>body { margin: 0 } header { height: 40px; view-transition-name: top } .k { width: 100px; height: 80px; margin: 20px; view-transition-name: card; view-transition-class: big red }
.b .k { width: 200px; height: 160px } ::view-transition-group(*) { animation-duration: 1s; animation-timing-function: linear } ::view-transition-group(.big) { color: rgb(1, 2, 3) } ::view-transition-old(root):only-child { color: red }
:root:active-view-transition { --on: yes } html:active-view-transition-type(slide, x) { --kind: slide } .b::view-transition-new(card) { color: red }</style><header>a</header><div class=k>b</div><p style="view-transition-name:gone">c</p>`;
const html = document.documentElement, of = n => getComputedStyle(html, n), k = document.querySelector('.k'), says = p => p.then(() => 'ok', e => e.name), v = n => of('').getPropertyValue(n);
const texts = () => document.getAnimations().map(a => a.effect.pseudoElement + ' ' + a.animationName + ' ' + a.playState).sort();
const seen = {}, put = (name, f) => { try { seen[name] = f(); } catch (e) { seen[name] = String(e); } };
const all = (async () => {
put('values', () => [getComputedStyle(html).viewTransitionName, getComputedStyle(k).viewTransitionName, getComputedStyle(k).viewTransitionClass, getComputedStyle(document.body).viewTransitionName, CSS.supports('selector(::view-transition-group(a.b.c))'), CSS.supports('selector(::view-transition-old(a b))'), CSS.supports('view-transition-name', '3'), CSS.supports('view-transition-class', 'a none')]);
let log = [], t = document.startViewTransition({ update: () => { log.push('update', v('--on'), v('--kind')); document.body.className = 'b'; html.className = 'b'; document.querySelector('p').remove(); }, types: ['slide'] });
put('begins', () => [log.length, t === document.activeViewTransition, [...t.types], v('--on'), v('--kind'), String(t), t.finished instanceof Promise]);
await t.updateCallbackDone; log.push('updated'); await t.ready;
put('order', () => log);
put('animations', texts);
for (const a of document.getAnimations()) { a.pause(); a.currentTime = 500; }
put('group', () => { const s = of('::view-transition-group(card)'); return [s.width, s.height, s.transform, s.position, s.color, s.animationDuration, of('::view-transition-group(gone)').width !== 'auto']; });
put('pictures', () => ['old', 'new'].map(n => { const s = of(`::view-transition-${n}(card)`); return [s.width, s.height, s.opacity, s.mixBlendMode, s.color]; }));
put('whole', () => { const s = of('::view-transition'), g = of('::view-transition-group(root)'); return [s.width === innerWidth + 'px', g.width === innerWidth + 'px', of('::view-transition-image-pair(root)').isolation]; });
put('page', () => [document.elementFromPoint(50, 90) === html, k.offsetWidth, k.getBoundingClientRect().top, html.children.length, html.shadowRoot, html.lastChild === document.body, document.body.parentNode === html, [...document.querySelectorAll('body:last-child')].length]);
put('own animation', () => { const a = html.animate({ opacity: [0, 1] }, { duration: 1000, pseudoElement: '::view-transition-new(root)', fill: 'both' }); a.pause(); a.currentTime = 250; const o = of('::view-transition-new(root)').opacity; a.cancel(); return [o, a.effect.target === html, a.effect.pseudoElement]; });
let over = false; t.finished.then(() => { over = true; }); await new Promise(ok => setTimeout(ok, 60)); put('lasts', () => [over, of('::view-transition-old(card)').opacity, document.getAnimations()[0].playState]);
let ends = []; html.addEventListener('animationend', e => ends.push(e.target === html, e.pseudoElement)); for (const a of document.getAnimations()) a.finish(); await t.finished;
put('ended', () => [ends.length > 0, ends[0], ends.includes('::view-transition-group(card)'), document.activeViewTransition, v('--on'), document.getAnimations().length, document.elementFromPoint(50, 90) === k]);
t = document.startViewTransition(() => { log = ['again']; }); const r = says(t.ready); t.skipTransition(); put('skipped', () => log); const done = [await r, await says(t.finished), log[0]]; put('result', () => done);
t = document.startViewTransition(() => { throw new RangeError('x'); }); const bad = [await says(t.ready), await says(t.finished), await says(t.updateCallbackDone)]; put('throws', () => bad);
const one = document.startViewTransition(() => {}), two = document.startViewTransition(() => {}), both = [await says(one.ready), await says(two.ready)]; put('two', () => both); two.skipTransition(); await two.finished;
document.querySelector('header').style.viewTransitionName = 'card'; t = document.startViewTransition(() => { log = ['done']; }); const same = [await says(t.ready), await says(t.finished), log[0]]; put('same name twice', () => same);
put('nothing left', () => [document.activeViewTransition, k.offsetWidth, document.body.offsetWidth === innerWidth]);
})().catch(e => { seen.failed = String(e); });
for (const n of ['values', 'begins', 'order', 'animations', 'group', 'pictures', 'whole', 'page', 'own animation', 'lasts', 'ended', 'skipped', 'result', 'throws', 'two', 'same name twice', 'nothing left', 'failed']) check(n, async () => { await all; return seen[n]; });
