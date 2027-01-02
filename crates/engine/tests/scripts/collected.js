// What somebody waits for comes, although nothing else knows it any more, and
// elements that are gone leave nothing behind for those that come after them.
const junk = () => { let l = []; for (let i = 0; i < 20000; i++) l.push({ i, a: [i] }); return l.length; };
const nap = ms => new Promise(ok => setTimeout(ok, ms));
const waits = async make => { let n = 0; for (let i = 0; i < 20; i++) make(() => n++, i); for (let i = 0; i < 40 && n < 20; i++) { junk(); await nap(10); } return n; };
const picture = i => `data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" width="${i + 1}" height="1"/>`;
check('pictures', () => waits((ok, i) => { const p = new Image(); p.onload = ok; p.src = picture(i); }));
check('pictures that fail', () => waits((ok, i) => { const p = document.createElement('img'); p.addEventListener('error', ok); p.src = 'data:image/png,' + i; }));
check('pictures to draw', () => waits((ok, i) => { const p = new Image(); p.src = picture(i + 50); p.decode().then(ok); }));
check('films that fail', () => waits((ok, i) => { const p = document.createElement('video'); p.onerror = ok; p.src = 'data:video/mp4,' + i; }));
check('content that changes all the time', async () => {
  const box = document.createElement('div'); document.body.append(box); const seen = new Set();
  for (let i = 0; i < 400; i++) { box.innerHTML = `<p>a<b id=k${i}>${i}</b></p><i>x</i>`; box.querySelector('b').onclick = () => i; if (i % 20 === 0) { junk(); await nap(0); } if (box.querySelectorAll('*').length === 3) seen.add(box.textContent); }
  box.remove(); return seen.size;
});
check('where a box was scrolled', async () => {
  const make = () => { const d = document.createElement('div'); d.style.cssText = 'width:50px;height:50px;overflow:auto'; d.innerHTML = '<div style="height:500px"></div>'; document.body.append(d); return d; };
  const all = new Set(); for (let i = 0; i < 60; i++) { let d = make(); all.add(d.scrollTop); d.scrollTop = 100; d.remove(); d = null; junk(); await nap(0); } return [...all].join();
});
