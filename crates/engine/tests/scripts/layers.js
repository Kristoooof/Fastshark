// What lies on top, for boxes that have left the one with their `z-index`.
const top_ = (html, x = 50, y = 50) => { document.body.innerHTML = html; const e = document.elementFromPoint(x, y); document.body.innerHTML = ''; return e.id || e.localName; };
const box = (id, css, inner = '') => `<div id=${id} style="width:100px;height:100px;left:0;top:0;${css}">${inner}</div>`;
const other = box('other', 'position:absolute;z-index:3');
check('fixed in a high box', () => top_(box('a', 'position:relative;z-index:9;width:0;height:0', box('f', 'position:fixed')) + other));
check('fixed in a low box', () => top_(box('a', 'position:relative;z-index:1;width:0;height:0', box('f', 'position:fixed;z-index:99')) + other));
check('fixed deep in a high box', () => top_(box('a', 'position:relative;z-index:9;width:0;height:0', '<div>' + box('m', 'position:fixed;width:1px;height:1px', box('b', 'position:absolute;transform:translate(0)')) + '</div>') + other));
check('fixed in fixed', () => top_(box('a', 'position:fixed;z-index:9;width:0;height:0', box('f', 'position:fixed;z-index:-1')) + other));
check('the outermost counts', () => top_(box('a', 'position:relative;z-index:2;width:0;height:0', box('m', 'position:relative;z-index:50;width:0;height:0', box('f', 'position:fixed'))) + other));
check('without an order', () => top_(box('a', 'position:relative;width:0;height:0', box('f', 'position:fixed;z-index:4')) + other));
check('translucent box', () => top_(box('a', 'opacity:.9;width:0;height:0', box('f', 'position:fixed;z-index:99')) + other));
check('two fixed boxes', () => top_(box('a', 'position:relative;z-index:9;width:0;height:0', box('f', 'position:fixed;z-index:2') + box('g', 'position:fixed;z-index:1')) + other));
check('flex item with an order', () => top_('<div style="display:flex">' + box('a', 'z-index:9;width:0;height:0', box('f', 'position:fixed')) + '</div>' + other));
check('order changes', () => { document.body.innerHTML = box('a', 'position:relative;z-index:1;width:0;height:0', box('f', 'position:fixed')) + other; const l = [], a = document.getElementById('a'), see = () => l.push(document.elementFromPoint(50, 50).id); see(); a.style.zIndex = 9; see(); a.style.zIndex = 'auto'; see(); a.style.zIndex = 4; see(); document.body.innerHTML = ''; return l; });
