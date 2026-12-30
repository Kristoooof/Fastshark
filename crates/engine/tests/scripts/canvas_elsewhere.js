// A canvas that another thread draws on.
{
const fails = f => { try { return f(); } catch (e) { return [e.name, e.message]; } }, wait = ms => new Promise(ok => setTimeout(ok, ms));
const canvas = (w, h) => { const c = document.createElement('canvas'); c.width = w; c.height = h; document.body.append(c); return c; };
const seen = (c, ...at) => { const g = document.createElement('canvas').getContext('2d'); g.canvas.width = c.width; g.canvas.height = c.height; if (c.width && c.height) g.drawImage(c, 0, 0); return at.map(([x, y]) => [...g.getImageData(x, y, 1, 1).data]); };
const until = async f => { for (let i = 0; i < 100 && !f(); i++) await wait(20); };
const a = canvas(20, 10);
check('given away', () => { const o = a.transferControlToOffscreen(); window.oa = o; return [String(o), o.width, o.height, a.width]; });
check('only once', () => [fails(() => a.transferControlToOffscreen()), fails(() => a.getContext('2d')), fails(() => { a.width = 5; }), fails(() => { a.height = 5; }), a.width]);
check('not after drawing', () => { const c = canvas(5, 5); c.getContext('2d'); return fails(() => c.transferControlToOffscreen()); });
check('drawn here', async () => { const g = oa.getContext('2d'); g.fillStyle = 'red'; g.fillRect(0, 0, 10, 10); await until(() => seen(a, [2, 2])[0][0]); return seen(a, [2, 2], [15, 5]); });
check('another size', async () => { oa.width = 30; oa.height = 40; const g = oa.getContext('2d'); g.fillStyle = 'lime'; g.fillRect(20, 30, 10, 10); await until(() => a.width === 30); const r = a.getBoundingClientRect(); return [a.width, a.height, r.width, r.height, seen(a, [25, 35], [2, 2])]; });
const b = canvas(8, 8), ob = b.transferControlToOffscreen();
const code = `let c, g, n = 0; onmessage = e => { if (e.data.c) { c = e.data.c; g = c.getContext('2d'); postMessage([String(c), c.width, typeof requestAnimationFrame, typeof cancelAnimationFrame]); const step = t => { n++; g.fillStyle = 'rgb(0,0,' + Math.min(255, n * 60) + ')'; g.fillRect(0, 0, 8, 8); if (n < 5) requestAnimationFrame(step); else postMessage(typeof t); }; requestAnimationFrame(step); } else { c.width = 4; g.fillStyle = 'white'; g.fillRect(0, 0, 2, 2); postMessage('small'); } };`;
const w = new Worker(URL.createObjectURL(new Blob([code]))), said = () => new Promise(ok => { w.onmessage = e => ok(e.data); });
check('without giving it', () => [fails(() => w.postMessage({ c: ob })), fails(() => structuredClone(new OffscreenCanvas(1, 1)))].map(l => [l[0], l[1].split(': ').pop()]));
check('with a context', () => { const o = new OffscreenCanvas(3, 3); o.getContext('2d'); return fails(() => w.postMessage({ x: o }, [o]))[0]; });
check('to a worker', async () => { const p = said(); w.postMessage({ c: ob }, [ob]); const r = await p; return [r, ob.width, ob.height, fails(() => ob.getContext('2d'))[0]]; });
check('drawn there', async () => { await until(() => seen(b, [4, 4])[0][2] === 255); return seen(b, [4, 4]); });
check('smaller there', async () => { const p = said(); w.postMessage({}); await p; await until(() => b.width === 4); await wait(50); return [b.width, b.height, seen(b, [1, 1], [3, 3])]; });
check('no page behind it', () => { const o = new OffscreenCanvas(3, 4), c = structuredClone(o, { transfer: [o] }); return [c.width, c.height, o.width, !!c.getContext('2d')]; });
}
