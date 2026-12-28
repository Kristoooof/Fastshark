// Sizes that change bit by bit to `auto`, and fields as large as their text.
{
const box = document.createElement('div'); box.style.cssText = 'position: absolute; left: 0; top: 0; width: 300px; font: 20px/20px monospace'; document.body.append(box);
const part = (css, html = '<div style="height: 100px"></div>') => { box.innerHTML = `<div style="${css}">${html}</div><div>below</div>`; return box.firstChild; };
const at = (e, frames, times) => { const a = e.animate(frames, { duration: 100, fill: 'both' }); a.pause(); const l = times.map(t => { a.currentTime = t; const r = e.getBoundingClientRect(); return [r.width, r.height, e.nextSibling.getBoundingClientRect().top].map(v => Math.round(v * 10) / 10).join(' '); }); a.cancel(); return l; };
check('height', () => at(part('interpolate-size: allow-keywords'), { height: ['0px', 'auto'] }, [0, 25, 50, 99, 100]));
check('not allowed', () => at(part(''), { height: ['0px', 'auto'] }, [0, 25, 75, 100]));
check('with padding', () => [...at(part('interpolate-size: allow-keywords; padding: 10px; border: 1px solid'), { height: ['0px', 'auto'] }, [0, 50, 100]), ...at(part('interpolate-size: allow-keywords; padding: 10px; box-sizing: border-box'), { height: ['40px', 'auto'] }, [0, 50, 100])]);
check('back', () => at(part('interpolate-size: allow-keywords; overflow: hidden'), { height: ['auto', '20px'] }, [0, 50, 100]));
check('width', () => [...at(part('interpolate-size: allow-keywords'), { width: ['0px', 'auto'] }, [0, 50, 100]), ...at(part('interpolate-size: allow-keywords; float: left', '<div style="width: 80px; height: 10px"></div>'), { width: ['20px', 'auto'] }, [0, 50, 100]).map(x => x.split(' ').slice(0, 2).join())]);
check('inherited', () => { box.style.interpolateSize = 'allow-keywords'; const l = at(part(''), { height: ['0px', 'auto'] }, [50]); box.style.interpolateSize = ''; return l; });
check('a transition', () => { const e = part('interpolate-size: allow-keywords; height: 0; overflow: hidden; transition: height 100s linear'); e.getBoundingClientRect(); e.style.height = 'auto'; e.getBoundingClientRect(); const [t] = e.getAnimations(); if (!t) return 'none'; t.pause(); t.currentTime = 30000; return [t.transitionProperty, Math.round(e.getBoundingClientRect().height)]; });
check('fields', () => { const l = []; for (const h of ['<textarea style="field-sizing: content; font: 20px/20px monospace; padding: 0; border: 0"></textarea>', '<input style="field-sizing: content; font: 20px/20px monospace; padding: 0; border: 0">']) { box.innerHTML = h; const e = box.firstChild; const size = () => { const r = e.getBoundingClientRect(); return [Math.round(r.width / 12.04), Math.round(r.height)]; }; e.value = 'abc'; l.push(size()[0]); e.value = 'abcdefgh'; l.push(size()[0]); if (e.localName === 'textarea') { e.value = 'a\nb\nccccc'; l.push(size()); e.style.width = '100px'; e.value = 'aaaa bbbb cccc'; l.push(size()[1]); } else { e.style.minWidth = '200px'; l.push(size()[0]); } } return l; });
check('valid', () => [['field-sizing', 'content'], ['field-sizing', 'auto'], ['interpolate-size', 'allow-keywords'], ['interpolate-size', 'x']].map(([p, v]) => CSS.supports(p, v)));
check('done', () => box.remove());
}
