// Parts of the standard that only old pages use, and pages that look whether they are there.
const all = list => list.split(' ');
check('node types', () => [Node, document, document.createElement('img')].map(o => all('ENTITY_REFERENCE_NODE ENTITY_NODE NOTATION_NODE').map(k => o[k])));
check('colours', () => { document.bgColor = 'red'; document.fgColor = 'blue'; return [document.bgColor, document.body.getAttribute('text'), document.linkColor, document.alinkColor, document.vlinkColor, document.applets.length]; });
check('nothing', () => [document.clear(), document.captureEvents(), document.releaseEvents()]);
check('image', () => { const i = document.createElement('img'); i.border = 2; i.hspace = 3; return [i.outerHTML, i.vspace, i.longDesc, i.lowsrc]; });
check('table', () => { const t = document.createElement('table'); t.createTHead(); t.createTFoot(); t.createCaption(); const n = t.children.length; t.deleteTHead(); t.deleteTFoot(); t.deleteCaption(); t.deleteCaption(); return [n, t.outerHTML, t.frame, t.rules, t.summary]; });
check('events', () => { const u = document.createEvent('UIEvent'), k = document.createEvent('KeyboardEvent'); u.initUIEvent('a', true, false, window, 4); k.initKeyboardEvent('b', false, true, window, 'x', 1, true, false, true, false); return [u.type, u.bubbles, u.detail, u.view === window, k.type, k.cancelable, k.location, k.ctrlKey, k.altKey, k.shiftKey, k.metaKey]; });
check('links', () => { const a = document.createElement('a'); a.rev = 'x'; a.shape = 'y'; return [a.outerHTML, a.coords, a.charset]; });
check('screen', () => [screen.availLeft, screen.availTop]);
check('cross origin', () => all('img script link video').map(t => { const e = document.createElement(t), out = [e.crossOrigin]; for (const v of ['', 'x', 'use-credentials', null]) { e.crossOrigin = v; out.push(e.crossOrigin, e.hasAttribute('crossorigin')); } return out; }));
