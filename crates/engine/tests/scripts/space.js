// Boxes in space: how large they look, what is hit, and what scripts read.
const say = (k, v) => console.log(`${k} = ${v}`);
document.head.insertAdjacentHTML('beforeend', `<style>
body { margin: 20px } .p { perspective: 400px; width: 120px; height: 80px } .b { width: 120px; height: 80px }
.cube { width: 80px; height: 80px; position: relative; transform-style: preserve-3d; transform: rotateX(-25deg) rotateY(35deg) }
.cube div { position: absolute; inset: 0 }
.card { width: 100px; height: 70px; position: relative; transform-style: preserve-3d }
.card div { position: absolute; inset: 0; backface-visibility: hidden } .back { transform: rotateY(180deg) }</style>`);
const list = ['rotateY(50deg)', 'rotateX(50deg)', 'translateZ(80px)', 'translate3d(0,0,0)', 'rotate3d(1,1,0,45deg)', 'perspective(200px) rotateY(30deg)',
  'matrix3d(1,0,0,0.002,0,1,0,0,0,0,1,0,10,5,0,1)', 'scale3d(1,2,3) translateZ(10px)', 'rotateY(180deg)', 'rotate(30deg)', 'scaleZ(2)'];
const rect = e => { const r = e.getBoundingClientRect(); return [r.left, r.top, r.width, r.height].map(v => Math.round(v * 10) / 10).join(' '); };
for (const t of list) {
  document.body.innerHTML = `<div class=p><div class=b style="transform:${t}"></div></div>`;
  const b = document.querySelector('.b');
  say(t, rect(b) + ' ' + getComputedStyle(b).transform.replace(/-?[\d.]+(e-?\d+)?/g, n => +(+n).toFixed(3) + 0));
}
document.body.innerHTML = `<div class=p><div class=cube>${[['translateZ(40px)', 1], ['rotateY(90deg) translateZ(40px)', 2], ['rotateY(180deg) translateZ(40px)', 3], ['rotateY(-90deg) translateZ(40px)', 4], ['rotateX(90deg) translateZ(40px)', 5], ['rotateX(-90deg) translateZ(40px)', 6]].map(([t, i]) => `<div id=f${i} style="transform:${t}"></div>`).join('')}</div></div>`;
for (let i = 1; i < 7; i++) say('face ' + i, rect(document.getElementById('f' + i)));
for (const [x, y] of [[75, 70], [35, 60], [60, 25], [100, 70], [60, 95], [130, 60]]) say(`hit ${x} ${y}`, document.elementFromPoint(x, y)?.id || document.elementFromPoint(x, y)?.localName);
for (const a of [0, 60, 120, 180, 250, 300]) {
  document.body.innerHTML = `<div class=p><div class=card style="transform:rotateY(${a}deg)"><div id=front></div><div class=back id=back></div></div></div>`;
  say('card ' + a, document.elementFromPoint(70, 55)?.id + ' ' + rect(document.querySelector('.back')));
}
const c = getComputedStyle(document.querySelector('.card')), q = getComputedStyle(document.querySelector('.p'));
say('styles', [c.transformStyle, c.backfaceVisibility, q.perspective, q.perspectiveOrigin, getComputedStyle(document.querySelector('.back')).backfaceVisibility].join(' | '));
const s = document.createElement('div');
document.body.append(s);
s.style.cssText = 'width:100px;height:50px;transform-origin:10px 20% 5px;perspective-origin:left 10px;translate:1px 2px 3px;rotate:y 20deg;scale:1 2 3';
const o = getComputedStyle(s);
say('single', [o.transformOrigin, o.perspectiveOrigin, o.translate, o.rotate, o.scale, o.transform].join(' | '));
