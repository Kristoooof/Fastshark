const make = (style, inside = '<div style="width:300px;height:300px"></div>') => {
  const e = document.body.appendChild(document.createElement('div'));
  e.style.cssText = 'width:100px;height:100px;' + style; e.innerHTML = inside; return e;
};
const frame = () => new Promise(f => requestAnimationFrame(() => setTimeout(f)));
for (const s of ['overflow-y:auto;overflow-x:hidden', 'overflow-x:hidden;overflow-y:auto', 'overflow:hidden', 'overflow:clip', 'overflow:hidden auto',
  'overflow-x:hidden', 'overflow:clip auto', 'overflow-x:clip', 'overflow:unset', '']) check('overflow ' + s, () => {
  const e = make(s), c = getComputedStyle(e); e.scrollTop = 50; e.scrollLeft = 20;
  const a = e.getBoundingClientRect(), b = e.firstChild.getBoundingClientRect();
  return [c.overflowX, c.overflowY, c.overflow, e.scrollLeft, e.scrollTop, b.left - a.left, b.top - a.top];
});
check('sticky in a hidden box', () => {
  const e = make('overflow:hidden', '<div style="position:sticky;top:0;height:10px"></div><div style="height:300px"></div>'); e.scrollTop = 40;
  return e.firstChild.getBoundingClientRect().top - e.getBoundingClientRect().top;
});
check('shorter contents pull back', async () => {
  const e = make('overflow:auto', '<p style="height:200px;margin:0"></p>'.repeat(5)), out = []; e.scrollTop = 1e6; out.push(e.scrollTop);
  await frame(); e.firstChild.remove(); e.firstChild.remove(); out.push(e.scrollTop, e.lastChild.getBoundingClientRect().bottom - e.getBoundingClientRect().top);
  await frame(); e.innerHTML = '<p>1</p>'; out.push(e.scrollTop); return out;
});
check('chat', async () => {
  const e = make('overflow:hidden auto', '<div></div>'), l = e.firstChild, out = [];
  for (let i = 0; i < 40; i++) {
    l.insertAdjacentHTML('beforeend', `<p style="height:${20 + i % 3 * 10}px;margin:0">${i}</p>`); if (i > 15) l.firstChild.remove();
    e.scrollTop = e.scrollHeight; await frame();
    if (i % 10 === 9) out.push(e.scrollTop, l.lastChild.getBoundingClientRect().bottom - e.getBoundingClientRect().top);
  }
  return out;
});
for (const s of ['selector(:hover)', 'selector(::-webkit-scrollbar)', 'selector(:nincs)', 'not (foo:bar)', 'display:grid', '((display:grid) or (foo:1)) and (color:red)',
  '(border-image:none)', '(width:round(up,100%,1px))', '(top:env(safe-area-inset-top))', '(scroll-snap-type:x mandatory)', '(background-blend-mode:screen,normal)',
  '(border-image:linear-gradient(red,blue) 1 / 2px round)', '(border-image:none 1 space / 1)']) check('supports ' + s, () => CSS.supports(s));
