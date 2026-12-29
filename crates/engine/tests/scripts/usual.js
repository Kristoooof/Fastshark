// List boxes, dialogs, numbers of lists and titles in frames.
const say = (k, v) => console.log(`${k} = ${v}`);
document.body.innerHTML = `<style>body { margin: 10px; font: 16px/20px serif } li::marker { color: red; content: counter(list-item, upper-roman) } dialog::backdrop { background: rgb(1 2 3 / .5) }
p::first-letter { font-size: 40px; float: left }</style><ol reversed id=a><li>x<li>y</ol><ol type=i start=4 id=b><li id=c>x<li type=A id=d>y</ol>
<select multiple id=e><option>1<option selected>2<option>3</select><fieldset id=f style="border:4px solid;width:200px;padding:10px"><legend id=g style="height:20px;width:50px;padding:0">x</legend><div id=h>y</div></fieldset>
<dialog id=i style="width:100px;height:50px">x</dialog><table id=j><tfoot><tr><td id=k>1</tfoot><tbody><tr><td id=l>2</table><p id=m>Abc</p><img id=n vspace=3><dir id=o></dir>`;
const css = (e, ...p) => p.map(p => getComputedStyle(e)[p]).join(' | ');
say('type', css(b, 'listStyleType') + ' ' + css(d, 'listStyleType'));
say('marker', getComputedStyle(c, '::marker').color);
say('list box', css(e, 'display', 'cursor') + ' ' + e.selectedOptions.length);
const r = x => { const q = x.getBoundingClientRect(); return [q.left, q.top, q.width, q.height].map(Math.round); };
const rf = r(f), rg = r(g), rh = r(h);
say('legend', [rf[3], rg[1] - rf[1], rg[0] - rf[0], rh[1] - rf[1]].join(' '));
i.showModal();
say('dialog', css(i, 'position', 'display', 'paddingTop', 'borderTopWidth', 'overflowX') + ' ' + r(i).slice(2));
say('centre', Math.round(r(i)[0] + r(i)[2] / 2) === Math.round(document.documentElement.clientWidth / 2));
say('backdrop', getComputedStyle(i, '::backdrop').backgroundColor + ' ' + document.elementFromPoint(3, 3).id);
i.close();
say('foot', r(k)[1] > r(l)[1]);
say('letter', getComputedStyle(m, '::first-letter').fontSize + ' ' + m.textContent);
say('old', css(n, 'marginTop') + ' ' + css(o, 'display', 'paddingLeft', 'marginTop'));
