// Text made from an attribute follows it.
document.head.insertAdjacentHTML('beforeend', `<style>.a::before{content:attr(data-n)}.b::after{content:"[" attr(title) "]"}.c::before{content:attr(data-none)}</style>`);
const wide = e => e.getBoundingClientRect().width, text = (e, p) => getComputedStyle(e, p).content;
const make = c => { const e = document.createElement('span'); e.className = c; document.body.append(e); return e; };
check('set later', () => { const e = make('a'), l = [wide(e) > 0]; e.setAttribute('data-n', 'abcdef'); l.push(text(e, '::before'), wide(e) > 9); const w = wide(e); e.dataset.n = 'abcdefabcdef'; l.push(wide(e) > w * 1.5); e.removeAttribute('data-n'); l.push(text(e, '::before'), wide(e)); e.remove(); return l; });
check('before it is seen', () => { const e = document.createElement('span'); e.className = 'a'; e.setAttribute('data-n', 'abc'); document.body.append(e); const l = [wide(e) > 0]; e.remove(); return l; });
check('between other text', () => { const e = make('b'), w = wide(e); e.title = 'abcdef'; const l = [w > 0, wide(e) > w, text(e, '::after')]; e.remove(); return l; });
check('others do not matter', () => { const e = make('a'); wide(e); e.setAttribute('data-m', 'abc'); const l = [wide(e)]; e.remove(); return l; });
check('in a clone', () => { const e = make('a'); e.setAttribute('data-n', 'abc'); wide(e); const c = e.cloneNode(); document.body.append(c); const l = [wide(c) === wide(e)]; c.setAttribute('data-n', 'abcabc'); l.push(wide(c) > wide(e)); c.remove(); e.remove(); return l; });
check('class later', () => { const e = make('x'); e.setAttribute('data-n', 'abc'); wide(e); e.className = 'a'; const l = [wide(e) > 0]; e.setAttribute('data-n', ''); l.push(wide(e)); e.remove(); return l; });
check('capital letters', () => { document.head.insertAdjacentHTML('beforeend', '<style>.d[fontIcon]::before{content:attr(fontIcon)}</style>'); const e = make('d'), l = [wide(e)]; e.setAttribute('fontIcon', 'abc'); l.push(wide(e) > 0, text(e, '::before')); e.remove(); return l; });
check('what is not there', () => { const e = make('x'); e.style.color = 'red'; const l = [text(e), text(e, '::before'), text(e, '::after'), getComputedStyle(e, '::before').color]; e.remove(); return l; });
check('quotes', () => { document.head.insertAdjacentHTML('beforeend', '<style>.q::after{content:"a\\"b\\\\c"}</style>'); const e = make('q'), l = [text(e, '::after'), text(e, ':after')]; e.remove(); return l; });
