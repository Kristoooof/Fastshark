// Who has the focus while it goes from one element to another one.
{
document.body.innerHTML = '<input id=a><input id=b><p id=p tabindex=0>x</p><iframe id=f></iframe>';
const at = id => document.getElementById(id), name = e => e === window ? 'window' : e.id || e.localName, log = [];
for (const t of ['focus', 'blur', 'focusin', 'focusout']) window.addEventListener(t, e => log.push(`${t} ${name(e.target)} ${e.relatedTarget ? name(e.relatedTarget) : '-'} ${name(document.activeElement)}`), true);
const step = (what, f) => check(what, () => { f(); return [...log.splice(0), name(document.activeElement)]; });
check('has', () => document.hasFocus());
step('first', () => at('a').focus());
step('second', () => at('b').focus());
step('same', () => at('b').focus());
step('text', () => at('p').focus());
at('p').addEventListener('blur', () => at('a').focus(), { once: true });
step('back while it leaves', () => at('b').focus());
step('blur', () => document.activeElement.blur());
at('a').focus(); log.length = 0;
step('gone', () => at('a').remove());
check('match', () => [...document.querySelectorAll(':focus')].map(name));
}
