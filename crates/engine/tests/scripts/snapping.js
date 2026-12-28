// Where scrolling comes to rest.
{
const nap = (n = 3) => new Promise(ok => { const f = () => n-- ? requestAnimationFrame(f) : ok(); f(); });
const style = document.createElement('style'); document.head.append(style); const s = document.createElement('div'); s.id = 's'; document.body.append(s);
const page = (css, item, n = 6) => { style.textContent = `#s{width:300px;height:300px;overflow:auto;${css}}#s>div{${item}}`; s.innerHTML = '<div></div>'.repeat(n); s.scrollTo({ top: 0, left: 0, behavior: 'instant' }); };
const at = () => [s.scrollLeft, s.scrollTop].map(Math.round).join(), go = async (...l) => { const o = []; for (const y of l) { s.scrollTo({ top: y, left: y, behavior: 'instant' }); await nap(); o.push(`${y}: ${at()}`); } return o; };
check('mandatory', () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start'); return go(0, 40, 100, 149, 151, 300, 480, 1300); });
check('proximity', () => { page('scroll-snap-type: y proximity', 'height: 300px; scroll-snap-align: start'); return go(0, 40, 90, 99, 101, 120, 151, 199, 201, 260, 300); });
check('center', () => { page('scroll-snap-type: y mandatory', 'height: 200px; scroll-snap-align: center'); return go(0, 40, 100, 160, 260, 900); });
check('end', () => { page('scroll-snap-type: y mandatory', 'height: 200px; scroll-snap-align: end'); return go(0, 40, 60, 160, 260); });
check('padding', () => { page('scroll-snap-type: y mandatory; scroll-padding: 20px', 'height: 200px; margin: 10px 0; scroll-snap-align: start; scroll-margin: 5px'); return go(0, 100, 120, 200, 330, 900); });
check('larger than the box', () => { page('scroll-snap-type: y mandatory', 'height: 700px; scroll-snap-align: start', 4); return go(0, 100, 200, 390, 410, 500, 560, 700, 1000); });
check('sideways', () => { page('scroll-snap-type: x mandatory; display: flex', 'flex: 0 0 200px; height: 100px; scroll-snap-align: start'); return go(0, 40, 120, 250, 800); });
check('both', () => { page('scroll-snap-type: both mandatory', 'width: 900px; height: 200px; scroll-snap-align: start end'); return go(0, 60, 140, 290); });
check('nothing to rest on', () => { page('scroll-snap-type: y mandatory', 'height: 100px', 20); return go(0, 440); });
check('steps', async () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start'); const l = []; s.scrollTop = 600; await nap(); l.push(at()); s.scrollBy(0, 40); await nap(); l.push(at()); s.scrollBy(0, -20); await nap(); l.push(at()); s.scrollBy(0, 0); await nap(); l.push(at()); s.scrollTop += 200; await nap(); l.push(at()); return l; });
check('a new layout', async () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start'); s.scrollTop = 600; await nap(); s.children[0].style.height = '100px'; await nap(); const l = [at()]; s.children[0].remove(); await nap(); l.push(at()); return l; });
check('boxes inside', async () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start'); s.children[1].innerHTML = '<div style="overflow: auto; height: 100px"><p style="scroll-snap-align: start; margin: 50px 0 500px"></p></div><section style="scroll-snap-align: start; margin-top: 50px"></section>'; return go(320, 380, 440); });
check('done', () => { s.remove(); style.remove(); });
}
