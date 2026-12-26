// What the browser hands out has a type of its own, with everything that belongs to it.
{
const kind = o => { const l = []; for (; o; o = Object.getPrototypeOf(o)) l.push(Object.prototype.toString.call(o).slice(8, -1)); return l.join('>'); };
const fails = f => { try { return f(); } catch (e) { return e.name; } }, svg = n => document.createElementNS('http://www.w3.org/2000/svg', n);
const p = document.createElement('p'), file = Object.assign(document.createElement('input'), { type: 'file' }); p.textContent = 'x'; p.dataset.aB = '1'; document.body.append(p);
check('lists', () => [kind(file.files), file.files.length, file.files.item(0), kind(p.getClientRects()), p.getClientRects().length, [...p.getClientRects()].length, p.getClientRects()[0] instanceof DOMRect, Array.isArray(p.getClientRects()), Object.keys(p.getClientRects())]);
check('rects of nothing', () => document.createElement('p').getClientRects().length);
check('dataset', () => [kind(p.dataset), JSON.stringify(p.dataset), p.dataset instanceof DOMStringMap, 'aB' in p.dataset, p.dataset.b]);
check('constructors', () => [FileList, DOMStringMap, DOMRectList, DataTransferItemList, Geolocation, GeolocationPositionError].map(c => fails(() => new c())));
check('fonts', () => [kind(document.fonts), document.fonts instanceof FontFaceSet, document.fonts.status]);
check('dragged', () => { const d = new DataTransfer(); d.items.add('a', 'text/plain'); d.items.add(new File(['x'], 'n.txt', { type: 'text/plain' })); return [kind(d.items), d.items.length, d.items[0].kind, d.items[1].kind, [...d.items].length, kind(d.files), d.files.length, d.files[0].name, d.files.item(0).name]; });
check('location', () => [kind(navigator.geolocation), typeof navigator.geolocation.getCurrentPosition, GeolocationPositionError.TIMEOUT]);
check('points', () => { const a = new DOMPoint(1, 2), b = DOMPointReadOnly.fromPoint({ x: 3 }); a.x = 5; return [kind(a), kind(b), JSON.stringify(a), JSON.stringify(b), Object.keys(a), a.matrixTransform({ e: 1 }).x, b instanceof DOMPoint]; });
check('quads', () => { const q = DOMQuad.fromRect({ x: 1, y: 2, width: 3, height: 4 }), b = new DOMQuad({ x: 5 }, { y: -1 }).getBounds(); return [kind(q), q.p3.x, q.p3.y, JSON.stringify(q.getBounds()), b.x, b.y, b.width, b.height, q.p1 === q.p1, JSON.stringify(DOMQuad.fromQuad(q)) === JSON.stringify(q)]; });
check('animations', () => { const a = p.animate([{ opacity: 0 }, { opacity: 1 }], 1000), l = [a instanceof Animation, kind(a), kind(a.effect), kind(a.timeline), a.timeline === document.timeline, a.effect.getTiming().duration, fails(() => new AnimationEffect()), fails(() => new AnimationTimeline())]; a.cancel(); return l; });
check('animation made by hand', () => { const a = new Animation(new KeyframeEffect(p, { opacity: [0, 1] }, 500)); return [a.playState, a.effect.getComputedTiming().endTime, new Animation().effect]; });
check('old elements', () => ['dir', 'frame', 'frameset'].map(n => kind(document.createElement(n)).split('>')[0]));
const parts = 'Blend ColorMatrix ComponentTransfer Composite ConvolveMatrix DiffuseLighting DisplacementMap DistantLight DropShadow Flood FuncA FuncB FuncG FuncR GaussianBlur Image Merge MergeNode Morphology Offset PointLight SpecularLighting SpotLight Tile Turbulence'.split(' ');
const value = v => v === null || typeof v !== 'object' ? v : 'numberOfItems' in v ? v.numberOfItems : 'valueAsString' in v ? v.valueAsString : 'align' in v ? v.align + ' ' + v.meetOrSlice : '?';
for (const n of parts) check('fe' + n, () => { const e = svg('fe' + n), c = e.constructor; return [kind(e), ...Object.getOwnPropertyNames(c.prototype).filter(k => k !== 'constructor' && !/^[A-Z]/.test(k)).sort().map(k => typeof c.prototype[Symbol.toStringTag] === 'string' && typeof Object.getOwnPropertyDescriptor(c.prototype, k).value === 'function' ? k + '()' : `${k} ${kind(e[k]).split('>')[0]} ${value(e[k].baseVal)}`), Object.keys(c).sort().map(k => k + c[k])]; });
check('the attributes of filters', () => {
  const b = svg('feGaussianBlur'); b.setAttribute('stdDeviation', '3'); const l = [b.stdDeviationX.baseVal, b.stdDeviationY.baseVal]; b.setStdDeviation(1, 2); l.push(b.stdDeviationX.baseVal, b.stdDeviationY.baseVal);
  const m = svg('feBlend'); m.setAttribute('mode', 'screen'); l.push(m.mode.baseVal); m.mode.baseVal = 2; l.push(m.getAttribute('mode'), fails(() => { m.mode.baseVal = 0; })); m.in1.baseVal = 'a'; l.push(m.getAttribute('in'));
  const c = svg('feColorMatrix'); c.setAttribute('values', '1 2, 3'); l.push(c.values.baseVal.numberOfItems, c.values.baseVal.getItem(2).value); m.setAttribute('width', '5'); l.push(m.width.baseVal.value); return l;
});
check('animated drawings', () => ['animate', 'animateMotion', 'animateTransform', 'set', 'mpath'].map(n => kind(svg(n))));
check('units', () => [SVGUnitTypes.SVG_UNIT_TYPE_OBJECTBOUNDINGBOX, fails(() => new SVGUnitTypes())]);
}
