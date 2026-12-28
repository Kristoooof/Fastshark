// Text that scripts mark.
{
const fails = f => { try { return String(f()); } catch (e) { return e.name; } }, kind = o => Object.prototype.toString.call(o).slice(8, -1), keys = c => Object.getOwnPropertyNames(c.prototype).sort().join();
const p = document.createElement('p'); p.style.cssText = 'position:absolute;left:0;top:0;margin:0;font:20px monospace'; p.textContent = 'hello world'; document.body.append(p);
const range = (a, b) => { const r = document.createRange(); r.setStart(p.firstChild, a); r.setEnd(p.firstChild, b); return r; };
check('a highlight', () => { const a = range(0, 2), h = new Highlight(a, range(3, 4)), l = [kind(h), h.size, h.priority, h.type, h.has(a), h.add(a) === h, h.size, h.delete(a), h.delete(a), h.size]; h.priority = 3.7; h.type = 'spelling-error'; h.type = 'x'; l.push(h.priority, h.type, [...h].map(String), [...h.keys()].length); h.clear(); l.push(h.size); return l; });
check('the registry', () => { const r = CSS.highlights, h = new Highlight(range(0, 5)), l = [kind(r), r.size, r === CSS.highlights, r.set('a', h) === r, r.get('a') === h, r.has('b'), r.get('b'), [...r].length, [...r.keys()]]; const seen = []; r.forEach((v, k, m) => seen.push(k, v === h, m === r)); l.push(seen); return l; });
check('under a point', () => { const all = CSS.highlights.highlightsFromPoint(5, 10); return [all.length, all[0].highlight === CSS.highlights.get('a'), all[0].ranges.length, CSS.highlights.highlightsFromPoint(500, 300).length]; });
check('static ranges', () => new Highlight(new StaticRange({ startContainer: p, startOffset: 0, endContainer: p, endOffset: 1 })).size);
check('errors', () => [fails(() => new Highlight(1)), fails(() => new Highlight().add(1)), fails(() => CSS.highlights.set('x', 1)), fails(() => CSS.highlights.set('x')), fails(() => new HighlightRegistry()), fails(() => Highlight())]);
check('members', () => [keys(Highlight), keys(HighlightRegistry), CSS.supports('selector(::highlight(x))')]);
check('done', () => { const r = CSS.highlights, l = [r.delete('a'), r.delete('a')]; r.clear(); p.remove(); return [...l, r.size]; });
}
