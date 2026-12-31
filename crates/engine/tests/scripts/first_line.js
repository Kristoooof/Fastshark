// The heights of lines tell which of them has the other style.
document.body.innerHTML = `<style>main, p, div { margin: 0; line-height: 20px; font-size: 10px } .l::first-line { line-height: 50px; color: rgb(1, 2, 3); font-size: 12px; background: rgb(9, 8, 7) }
.k::first-line { line-height: 70px } .i { display: inline-block } .c > * { display: inline-block }</style><main></main>`;
const m = document.querySelector('main'), high = html => { m.innerHTML = html; return [...m.children].map(e => e.offsetHeight); };
check('lines', () => high('<p class=l>a<br>b<br>c</p><p>a<br>b</p>'));
check('in a child', () => high('<div class=l><p>a<br>b</p><p>c</p></div>'));
check('both', () => high('<div class=l><p class=k>a<br>b</p><p>c</p></div>'));
check('text before a block', () => high('<div class=l>x<p>a<br>b</p></div>'));
check('not in boxes of their own', () => high('<div class=l><span class=i>a<br>b</span></div><div class=l><p style="float:left">a</p><p style="position:absolute">a</p></div>'));
check('nothing in it', () => high('<div class=l></div><div class=l><p></p><p>a</p></div>'));
check('no inline element', () => high('<span class=l>a<br>b</span>'));
check('own style counts', () => high('<div class=l><span style="line-height:90px">a</span><br>b</div>'));
check('inherited by elements', () => high('<div class=l><b>a<br>b</b></div>'));
check('computed', () => { m.innerHTML = '<p class=l>a<br>b</p>'; const s = getComputedStyle(m.firstChild, '::first-line'); return [s.color, s.lineHeight, s.fontSize, s.backgroundColor, getComputedStyle(m.firstChild).color]; });
// Chromium keeps old lines, unless they are made from the start.
check('later changes', () => {
  const out = [], say = () => { m.offsetHeight; m.style.display = 'none'; m.offsetHeight; m.style.display = ''; out.push(m.firstChild.offsetHeight); }; m.innerHTML = '<div class=l><p id=a>a<br>b</p><p id=b>c</p></div>'; const d = m.firstChild;
  say(); m.querySelector('#b').textContent = 'd'; say(); d.prepend(Object.assign(document.createElement('p'), { textContent: 'n' })); say(); out.push(m.querySelector('#a').offsetHeight);
  d.firstChild.remove(); say(); out.push(m.querySelector('#a').offsetHeight); d.className = 'k'; say(); d.className = ''; say(); m.querySelector('#a').style.color = 'red'; d.className = 'l'; say(); return out;
});
check('wide enough', () => { m.innerHTML = '<p class="i w">word word word</p>'; m.insertAdjacentHTML('beforeend', '<style>.w::first-line { font-size: 40px }</style>'); return m.firstChild.offsetHeight; });
