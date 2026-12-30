// Handlers of the window at the body, and events by the name that they had before.
{
const log = [], b = document.body, end = e => log.push(`${e.type} ${e.eventPhase} ${e.constructor.name}`);
b.onhashchange = () => log.push('hash'); check('one', () => [window.onhashchange === b.onhashchange, typeof b.onhashchange, 'onhashchange' in document, 'onpagereveal' in b]);
window.onload = null; b.onload = end; check('load', () => [window.onload === end, b.onload === end]); b.onload = null;
b.setAttribute('onmessage', 'this.kept = event.data'); check('markup', () => [typeof window.onmessage, typeof b.onmessage]);
b.onresize = 5; check('nothing', () => [window.onresize, b.onresize, b.onblur]);
document.head.append(Object.assign(document.createElement('style'), { textContent: '@keyframes k { to { opacity: .5 } } .k { animation: k 20ms }' }));
const make = () => { const d = document.createElement('div'); d.textContent = 'x'; b.append(d); return d; };
const p = make(), q = make(), r = p.appendChild(document.createElement('p')); r.textContent = 'y';
p.addEventListener('webkitAnimationEnd', e => { log.push('old outside'); end(e); }); r.onwebkitanimationend = end; r.addEventListener('webkitAnimationStart', end); r.addEventListener('animationstart', e => log.push('new only'));
q.addEventListener('webkitAnimationEnd', () => log.push('no')); q.addEventListener('animationend', () => log.push('yes'));
const t = make(); t.onmousewheel = end; t.dispatchEvent(new WheelEvent('wheel', { bubbles: true })); t.dispatchEvent(new Event('mousewheel'));
r.className = q.className = 'k'; location.hash = 'x';
check('log', async () => { await new Promise(ok => setTimeout(ok, 300)); return log.sort(); });
}
