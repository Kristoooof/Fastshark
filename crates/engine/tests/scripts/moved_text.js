// The text with the selection changes, together with others.
const say = (k, v) => console.log(`${k} = ${v}`);
document.body.innerHTML = '<div id=h><p style="font:16px monospace">alma</p><p>korte</p><p style="font:16px monospace">fa</p></div>';
const h = document.getElementById('h'), [a, , c] = h.children, t = c.firstChild;
const w = t => { const r = document.createRange(); r.selectNode(t); return Math.round(r.getBoundingClientRect().width); };
getSelection().setBaseAndExtent(a.firstChild, 2, t, 1);
say('elobb', w(t));
getSelection().getRangeAt(0).deleteContents();
say('utana', [w(t), w(a.firstChild), h.textContent]);
