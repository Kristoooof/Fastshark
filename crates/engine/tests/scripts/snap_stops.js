// `scroll-snap-stop: always`: nothing is skipped on the way.
{
const nap = (n = 3) => new Promise(ok => { const f = () => n-- ? requestAnimationFrame(f) : ok(); f(); });
const style = document.createElement('style'); document.head.append(style); const s = document.createElement('div'); s.id = 's'; document.body.append(s);
const page = (css, item, n = 8) => { style.textContent = `#s{width:300px;height:300px;overflow:auto;${css}}#s>div{${item}}`; s.innerHTML = '<div></div>'.repeat(n); s.scrollTo({ top: 0, left: 0, behavior: 'instant' }); };
const at = () => [s.scrollLeft, s.scrollTop].map(Math.round).join();
const by = async (...l) => { const o = []; for (const y of l) { s.scrollBy({ top: y, left: y, behavior: 'instant' }); await nap(); o.push(`${y}: ${at()}`); } return o; };
const to = async (...l) => { const o = []; for (const y of l) { s.scrollTo({ top: y, left: y, behavior: 'instant' }); await nap(); o.push(`${y}: ${at()}`); } return o; };
check('one at a time', () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start; scroll-snap-stop: always'); return by(100, 1500, 300, 299, -1000, -20); });
check('a jump', () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start; scroll-snap-stop: always'); return to(1000, 100, 1500); });
check('without it', () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start'); return by(100, 900, -1000); });
check('only some', () => { page('scroll-snap-type: y mandatory', 'height: 300px; scroll-snap-align: start'); s.children[3].style.scrollSnapStop = 'always'; return by(400, 1500, 1500, -1500, -1500); });
check('proximity', () => { page('scroll-snap-type: y proximity', 'height: 200px; margin-bottom: 200px; scroll-snap-align: start; scroll-snap-stop: always'); return by(200, 700, 1000, -100, -900); });
check('padding', () => { page('scroll-snap-type: y mandatory; scroll-padding: 24px', 'height: 260px; margin: 16px 0; scroll-snap-align: start; scroll-snap-stop: always'); return by(900, 900, 900, -900); });
check('sideways', () => { page('scroll-snap-type: x mandatory; display: flex', 'flex: 0 0 200px; height: 100px; scroll-snap-align: center; scroll-snap-stop: always'); return by(900, 900, -30); });
check('done', () => { s.remove(); style.remove(); });
}
