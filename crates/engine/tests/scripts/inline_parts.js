// Longhands of what was written as one.
{
const of = (k, v, ...l) => { const e = document.createElement('i'); e.style[k] = v; return l.map(n => e.style[n]); };
check('font', () => [of('font', 'italic bold 12px/2 "A B", serif', 'fontStyle', 'fontWeight', 'fontSize', 'lineHeight', 'fontFamily', 'fontStretch'), of('font', '1em Small', 'fontStyle', 'fontWeight', 'fontSize', 'lineHeight', 'fontFamily'), of('font', '300 large x', 'fontWeight', 'fontSize')]);
check('overflow', () => [of('overflow', 'hidden', 'overflowX', 'overflowY'), of('overflow', 'scroll auto', 'overflowX', 'overflowY')]);
check('margin', () => of('margin', '1px 2px', 'marginTop', 'marginLeft'));
}
