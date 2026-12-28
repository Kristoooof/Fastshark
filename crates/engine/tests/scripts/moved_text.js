// The text with the selection changes, together with others. The width is
// counted in letters, as the font is another one on every system.
const say = (k, v) => console.log(`${k} = ${v}`);
document.body.innerHTML = '<div id=h><p style="font:16px monospace">alma</p><p>korte</p><p style="font:16px monospace">fa</p></div>';
const h = document.getElementById('h'), [a, , c] = h.children, t = c.firstChild;
const w = t => { const r = document.createRange(); r.selectNode(t); return r.getBoundingClientRect().width; };
const one = w(a.firstChild) / 4, letters = t => Math.round(w(t) / one * 10) / 10;
getSelection().setBaseAndExtent(a.firstChild, 2, t, 1);
say('elobb', letters(t));
getSelection().getRangeAt(0).deleteContents();
say('utana', [letters(t), letters(a.firstChild), h.textContent]);
