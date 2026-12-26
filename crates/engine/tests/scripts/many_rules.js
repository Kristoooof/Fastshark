const el = document.head.appendChild(document.createElement('style')), sheet = el.sheet, box = document.body.appendChild(document.createElement('div'));
const add = (i, text, at = sheet.cssRules.length) => sheet.insertRule(text || `.r${i} { left: ${i}px; top: ${i}px }`, at);
for (let i = 0; i < 400; i++) { add(i); box.appendChild(document.createElement('p')).className = 'r' + i + ' all'; }
const left = i => getComputedStyle(box.children[i]).left, sum = () => [...box.children].reduce((n, e) => n + parseInt(getComputedStyle(e).left), 0);
check('many rules', () => [sheet.cssRules.length, sum(), left(0), left(399)]);
check('one more at the end', () => { add(0, '.r7 { left: 1000px }'); return [left(7), left(8), sum()]; });
check('one in the middle loses', () => { add(0, '.r300 { left: 5px }', 100); return [left(300), left(299)]; });
check('one in the middle wins', () => { add(0, '.r10 { left: 5px }', 200); return [left(10), left(11)]; });
check('one at the start loses to all', () => { add(0, '.all { left: 3px }', 0); return [sum(), left(50)]; });
check('and wins at the end', () => { add(0, '.all { left: 3px }'); return [sum(), left(50)]; });
check('without it', () => { sheet.deleteRule(sheet.cssRules.length - 1); return [sum(), left(50)]; });
check('the same rule many times', () => { for (let i = 0; i < 100; i++) add(0, '.r1 { left: 9px }'); const a = left(1); add(0, '.r1 { left: 8px }'); add(0, '.r1 { left: 9px }'); return [a, left(1)]; });
check('changed in place', () => { sheet.cssRules[150].style.left = '77px'; return [sheet.cssRules[150].selectorText, left(+sheet.cssRules[150].selectorText.slice(2))]; });
check('layers', () => { add(0, '@layer a, b;', 0); add(0, '@layer b { .r20 { width: 7px } }'); add(0, '@layer a { .r20 { width: 6px } }'); return getComputedStyle(box.children[20]).width; });
check('media', () => { add(0, '@media (min-width: 10px) { .r21 { left: 21em; font-size: 1px } }'); return left(21); });
check('while it grows', () => { const out = []; for (let i = 0; i < 300; i++) { add(0, `.r${i % 400} { left: ${i % 7}px }`, sheet.cssRules.length - i % 3); if (i % 50 === 0) out.push(sum()); } return [...out, sum()]; });
