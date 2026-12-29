// What a page takes back looks as it would without the page.
const say = (k, v) => console.log(`${k} = ${v}`);
document.head.insertAdjacentHTML('beforeend', `<style>
* { margin: 0; padding: 0; font: inherit; color: teal; white-space: pre-line; display: inline }
h1, ul, p, b, pre, button { font: revert; margin: revert; padding: revert; display: revert }
.all * { all: revert } .plain { all: unset } .weiter { all: revert !important }
div[contenteditable] { white-space: normal; white-space: revert }
table { all: revert; color: olive } a { color: revert; text-decoration: revert }
</style>`);
document.body.innerHTML = `<div style="font-size:20px;color:rgb(1,2,3)"><h1>a</h1><ul><li>b</li></ul><p>c</p><pre>d</pre><b>e</b><a href="#x">f</a>
<div class=all id=d><h2>g</h2><blockquote>h</blockquote><i>i</i><textarea></textarea></div><h3 class=plain>j</h3><h3 class=weiter style="display:none;margin:3px">k</h3>
<div contenteditable=plaintext-only>l</div><table><tr><td>m</td></tr></table></div>`;
for (const [i, e] of document.querySelectorAll('body *').entries()) {
  const c = getComputedStyle(e);
  say(i + ' ' + e.localName + (e.className && '.' + e.className), [c.display, c.marginTop, c.marginLeft, c.paddingLeft, c.fontSize, c.fontWeight, c.fontStyle, c.color, c.whiteSpace, c.textDecorationLine].join(' | '));
}
