// How animations add to what is there.
const box = document.createElement('div');
document.body.append(box);
const style = document.createElement('style');
style.textContent = `
  @keyframes wide { from { width: 10px } to { width: 30px } }
  @keyframes own { from { width: 10px; animation-composition: replace } to { width: 30px } }
  @keyframes half { to { margin-left: 40px; opacity: .3 } }
  .c { width: 100px; animation: 1s linear -500ms paused }
`;
document.head.append(style);
const show = (name, v) => console.log(name + ' = ' + v);
const look = (css, name, prop) => {
  box.className = 'c'; box.style.cssText = css;
  show(name, getComputedStyle(box)[prop]);
};
for (const how of ['replace', 'add', 'accumulate']) {
  look(`animation-name: wide; animation-composition: ${how}`, 'width ' + how, 'width');
  look(`animation-name: own; animation-composition: ${how}`, 'own ' + how, 'width');
  look(`animation-name: half; margin-left: 10px; animation-composition: ${how}`, 'margin ' + how, 'marginLeft');
}
look('animation-name: wide, half; animation-composition: add, replace; margin-left: 10px', 'two', 'width');
look('animation-name: wide, half; animation-composition: add, replace; margin-left: 10px', 'two computed', 'animationComposition');
box.className = ''; box.style.cssText = '';
const run = (name, base, frames, options, prop) => {
  box.style.cssText = base;
  const a = box.animate(frames, { duration: 1000, ...options });
  a.pause(); a.currentTime = 500;
  show(name, getComputedStyle(box)[prop]);
  a.cancel();
};
const cases = [
  ['translate', 'transform: translateX(10px)', { transform: ['translateX(20px)', 'translateX(40px)'] }, 'transform'],
  ['scale list', 'transform: scale(2)', { transform: ['translateX(20px)', 'translateX(40px)'] }, 'transform'],
  ['scales', 'transform: scale(2)', { transform: ['scale(2)', 'scale(3)'] }, 'transform'],
  ['own scale', 'scale: 2', { scale: ['2', '3'] }, 'scale'],
  ['own turn', 'rotate: 10deg', { rotate: ['20deg', '40deg'] }, 'rotate'],
  ['own move', 'translate: 10px 5px', { translate: ['20px', '40px'] }, 'translate'],
  ['color', 'color: rgb(100, 0, 50)', { color: ['rgb(50, 10, 0)', 'rgb(100, 20, 250)'] }, 'color'],
  ['filter', 'filter: blur(2px)', { filter: ['blur(4px)', 'blur(6px)'] }, 'filter'],
  ['bright', 'filter: brightness(2)', { filter: ['brightness(2)', 'brightness(3)'] }, 'filter'],
  ['opacity', 'opacity: .5', { opacity: [0.1, 0.3] }, 'opacity'],
  ['font', 'font-size: 20px', { fontSize: ['10px', '20px'] }, 'fontSize'],
  ['z', 'position: relative; z-index: 3', { zIndex: [2, 4] }, 'zIndex'],
  ['weight', 'font-weight: 300', { fontWeight: [100, 300] }, 'fontWeight'],
  ['line', 'line-height: 20px', { lineHeight: ['10px', '20px'] }, 'lineHeight'],
];
for (const how of ['replace', 'add', 'accumulate'])
  for (const [name, base, frames, prop] of cases) run(name + ' ' + how, base, frames, { composite: how }, prop);
run('each', 'width: 100px', [{ width: '10px', composite: 'add' }, { width: '30px' }], {}, 'width');
run('lists', 'width: 100px', { width: ['10px', '30px'], composite: ['replace', 'add'] }, {}, 'width');
box.style.cssText = 'width: 100px';
const one = box.animate({ width: ['10px', '10px'] }, { duration: 1000, composite: 'add' });
const two = box.animate({ width: ['5px', '5px'] }, { duration: 1000, composite: 'add' });
show('stack', getComputedStyle(box).width);
show('effect', one.effect.composite + ' ' + two.effect.getKeyframes().map(f => f.composite));
one.cancel(); two.cancel();
try { box.animate([{ width: '1px', composite: 'more' }], 1); show('bad', 'accepted'); } catch (e) { show('bad', e.name); }
for (const v of ['add', 'add, replace', 'more', 'none', 'accumulate']) show('knows ' + v, CSS.supports('animation-composition', v));
for (const v of ['none', 'all', '--a', '--a, --b', 'a', 'none, --a']) show('scope ' + v, CSS.supports('timeline-scope', v));
