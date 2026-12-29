// Rare properties of texts and boxes, and what they do to the layout.
const d = document.createElement('div');
document.body.append(d);
const show = (name, v) => console.log(name + ' = ' + JSON.stringify(v));
const reads = (css, ...names) => {
  d.style.cssText = css;
  show(css, names.map(n => getComputedStyle(d)[n]));
};
reads('text-decoration-inset: 3px', 'textDecorationInset');
reads('text-decoration-inset: 3px 1em', 'textDecorationInset');
reads('text-decoration-inset: auto', 'textDecorationInset');
reads('text-box: trim-both cap alphabetic', 'textBox', 'textBoxTrim', 'textBoxEdge');
reads('text-box: normal', 'textBox');
reads('text-box: trim-start', 'textBox', 'textBoxTrim', 'textBoxEdge');
reads('text-box: none cap alphabetic', 'textBox');
reads('text-box: text text', 'textBox');
reads('font-size-adjust: ex-height .5', 'fontSizeAdjust');
reads('shape-outside: url(http://a.test/a.png)', 'shapeOutside');
reads('shape-image-threshold: 50%', 'shapeImageThreshold');
reads('text-autospace: normal', 'textAutospace');
reads('math-depth: add(2)', 'mathDepth');
reads('math-depth: auto-add; math-style: compact', 'mathDepth', 'mathStyle');
reads('ruby-align: center', 'rubyAlign');
reads('font-size: math', 'fontSize');
reads('font-palette: dark', 'fontPalette');
reads('font-palette: --x', 'fontPalette');
reads('text-combine-upright: all', 'textCombineUpright');
for (const [p, v] of [['text-box-edge', 'cap'], ['text-box-edge', 'ex text'], ['text-box-trim', 'trim-end'], ['text-box', 'cap'],
  ['text-decoration-inset', '1px 2px 3px'], ['text-decoration-inset', '10%'], ['font-size-adjust', '-1'], ['font-size-adjust', 'ch-width .5'],
  ['math-depth', '1.5'], ['math-depth', 'add(1.5)'], ['math-style', 'small'], ['ruby-align', 'end'], ['shape-image-threshold', 'none'],
  ['font-palette', 'x'], ['text-combine-upright', 'digits 2'], ['text-autospace', 'auto']])
  show(p + ': ' + v, CSS.supports(p, v));
d.style.cssText = 'font: 20px "Liberation Sans"; width: 300px';
const high = (css, html) => { d.innerHTML = `<p style="margin: 0; ${css}">${html}</p>`; return Math.round(d.firstChild.getBoundingClientRect().height * 10) / 10; };
show('trimmed', [high('', 'Hx'), high('text-box: trim-both cap alphabetic', 'Hx'), high('text-box: trim-end ex text; line-height: 2', 'Hx<br>y'), high('text-box: trim-both cap alphabetic; padding: 5px', 'Hx')]);
show('sizes', ['1', '2', 'add(3)', '-1'].map(v => { d.innerHTML = `<i style="font-size: math; math-depth: ${v}"></i>`; return Math.round(parseFloat(getComputedStyle(d.firstChild).fontSize) * 100) / 100; }));
show('depth', (d.innerHTML = '<b style="math-style: compact"><i style="font-size: math; math-depth: auto-add"></i></b>', getComputedStyle(d.querySelector('i')).mathDepth));
const wide = css => { d.innerHTML = `<span style="${css}">漢字abc漢字123</span>`; return Math.round(d.firstChild.getBoundingClientRect().width * 10) / 10; };
show('autospace', wide('text-autospace: normal') - wide('text-autospace: no-autospace'));
show('ruby', high('', '<ruby>a<rt>b</rt></ruby>') === high('', 'a'));
d.remove();
