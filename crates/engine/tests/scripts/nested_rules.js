// Rules inside of rules, and rules for things other than elements.
{
const flat = t => t.replace(/\s+/g, ' '), style = document.createElement('style'); style.textContent = `.a { color: red; .b { top: 1px } left: 2px; @media print { right: 3px } bottom: 4px; }
.c { @media screen { width: 7px; .d { height: 3px } height: 5px } }
@position-try --x { top: 5px; color: red; left: anchor(--a right) }
@font-feature-values One, "Two x" { @styleset { nice: 12 } @swash { a: 1 2 } }
@font-palette-values --p { font-family: "Bixa"; base-palette: 1; override-colors: 0 red }
@view-transition { navigation: auto; types: a b }`; document.head.append(style);
const rules = style.sheet.cssRules, own = c => Object.getOwnPropertyNames(c.prototype).sort().join();
const tell = r => [Object.prototype.toString.call(r).slice(8, -1), r.type, r.cssRules ? [...r.cssRules].map(tell) : r.style ? r.style.cssText : ''];
for (let i = 0; i < 6; i++) check('rule ' + i, () => [tell(rules[i]), flat(rules[i].cssText)]);
check('declarations after a rule', () => { const e = document.createElement('p'); e.className = 'a c'; document.body.append(e); const s = getComputedStyle(e), l = [s.color, s.left, s.bottom, s.width, s.height]; const n = rules[0].cssRules[1]; n.style.left = '9px'; l.push(s.left, n.parentRule === rules[0], n.style.length); rules[0].insertRule('right: 8px', 0); l.push(rules[0].cssRules.length, s.right); rules[0].insertRule('color: blue; top: 3px', rules[0].cssRules.length); l.push(s.color, s.top); rules[0].deleteRule(rules[0].cssRules.length - 1); l.push(s.color); e.remove(); return l; });
check('position try', () => { const r = rules[2], s = r.style; s.width = '9px'; s.color = 'red'; const l = [r.name, s.length, s.top, s.color === undefined, s.left, s.getPropertyValue('width'), flat(r.cssText), s instanceof CSSStyleDeclaration, s.parentRule === r]; return l; });
check('features', () => { const r = rules[3]; const l = [r.fontFamily, r.styleset.size, [...r.swash], r.styleset.get('nice'), r.stylistic.size]; r.stylistic.set('new', 3); r.swash.delete('a'); l.push(flat(r.cssText)); return l; });
check('palette', () => { const r = rules[4]; return [r.name, r.fontFamily, r.basePalette, r.overrideColors]; });
check('transition', () => { const r = rules[5]; return [r.navigation, r.types, Object.isFrozen(r.types)]; });
check('members', () => [CSSNestedDeclarations, CSSPositionTryRule, CSSFontFeatureValuesRule, CSSFontPaletteValuesRule, CSSViewTransitionRule].map(own));
check('descriptors', () => own(CSSPositionTryDescriptors));
check('done', () => style.remove());
}
