// The form of what the browser adds to the language (Web IDL).
{
let line = 0; const say = (...v) => check('line ' + ++line, () => v);
const own = o => Object.getOwnPropertyNames(o), at = (o, k) => Object.getOwnPropertyDescriptor(o, k);
for (const n of ['EventTarget', 'Event', 'MouseEvent', 'Node', 'Element', 'HTMLElement', 'HTMLInputElement', 'HTMLImageElement', 'Document', 'URL', 'URLSearchParams', 'Headers', 'Request', 'Response', 'XMLHttpRequest', 'Performance', 'Storage', 'IDBDatabase', 'Navigator', 'Screen', 'History', 'MediaQueryList', 'CanvasRenderingContext2D', 'AudioBuffer', 'Cache', 'SubtleCrypto', 'SVGLength', 'XPathResult', 'PermissionStatus', 'CustomElementRegistry']) {
  const c = at(window, n).value, p = c.prototype, bad = [];
  for (const k of own(p)) {
    const d = at(p, k); if (k === 'constructor') { if (d.enumerable || d.value !== c) bad.push(k); continue; }
    if (!d.enumerable) bad.push(k + ' hidden');
    for (const f of [d.value, d.get, d.set]) if (typeof f === 'function') { if (!f.name) bad.push(k + ' nameless'); if ('prototype' in f) bad.push(k + ' constructible'); }
  }
  say(n, c.length, Object.getPrototypeOf(c).name || '-', bad.join());
}
for (const n of ['fetch', 'setTimeout', 'setInterval', 'clearTimeout', 'postMessage', 'btoa', 'atob', 'alert', 'matchMedia', 'getComputedStyle', 'requestAnimationFrame', 'queueMicrotask', 'structuredClone', 'open', 'scrollTo', 'scroll', 'moveTo']) {
  const d = at(window, n), f = d.value; let r = 'yes'; try { new f(); } catch (e) { r = e.name; }
  say(n, f.name, f.length, 'prototype' in f, d.enumerable, d.writable, d.configurable, r);
}
for (const n of ['name', 'status', 'history', 'localStorage', 'indexedDB', 'customElements', 'innerWidth', 'origin', 'closed', 'isSecureContext', 'locationbar', 'onclick', 'visualViewport']) { const d = at(window, n); say(n, !!d.get, !!d.set, d.enumerable, d.configurable); }
const lineage = x => { const l = []; for (; x; x = Object.getPrototypeOf(x)) l.push(Object.prototype.toString.call(x).slice(8, -1)); return l.join('>'); };
say(lineage(window), lineage(screen), lineage(performance), lineage(navigator.permissions));
say(own(new Event('x')).join(), own(location).sort().join(), at(location, 'href').configurable, own(matchMedia('all')).length);
const has = (o, l) => { const all = new Set(); for (const k in o) all.add(k); return l.split(' ').filter(k => !all.has(k)).join(); };
say(has(new Image(), 'src width nodeType appendChild addEventListener getAttribute onclick'), has(document, 'cookie createElement body'), has(window, 'fetch document setTimeout addEventListener'));
name = 5; innerWidth = 3; say(typeof name, name, innerWidth); name = '';
const a = document.createElement('a'); say([a.href, a.origin, a.host, a.protocol, a.pathname].join('|'));
const i = new Image(); say(i.decoding, i.fetchPriority); i.decoding = 'SYNC'; say(i.decoding); i.decoding = 'x'; say(i.decoding, i.getAttribute('decoding'));
say(matchMedia('screen   AND (MIN-width:1px)').media, matchMedia('(color: 8)').matches, matchMedia('(min-aspect-ratio: 1/9)').matches);
const table = document.createElement('table'), head = document.createElement('thead'); table.append(document.createElement('tbody')); table.tHead = head; table.caption = document.createElement('caption');
say([...table.children].map(e => e.localName).join()); try { table.tFoot = head; } catch (e) { say(e.name); } table.tHead = null; say(table.children.length);
document.body.innerHTML = '<p>a<b id=x>b</b>c'; document.getElementById('x').outerText = 'one\ntwo'; say(document.body.innerHTML);
}
check('permission of nonsense', () => navigator.permissions.query({ name: 'bogus' }).catch(e => e.name));
