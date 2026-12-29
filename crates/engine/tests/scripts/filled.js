// Classes that tell how fields are filled in, and what the address points to.
const say = (k, v) => console.log(`${k} = ${v}`);
document.body.innerHTML = `<form id=f><fieldset id=s><input id=a required><input id=b type=email value=nem><input id=c type=number min=2 max=8 value=9>
<input id=d type=number value=1.5><input id=e pattern="[a-z]+" value=A1><input id=g type=checkbox required><input id=h type=checkbox checked>
<select id=i required><option value="">-</option><option id=o selected value=x>x</option></select><textarea id=j required>z</textarea><input id=k disabled required>
<input id=l type=url value="http://x.hu"><input id=m type=date min=2020-01-01 value=2019-05-05><input id=n type=radio name=r required><input id=p type=radio name=r><button id=q>ok</button><button id=t>2</button></fieldset></form>
<progress id=u></progress><progress id=v value=.5></progress><video id=w muted></video><div id=x></div>`;
const all = [...document.querySelectorAll('[id]')];
const which = c => all.filter(e => e.matches(c)).map(e => e.id).join(' ');
const classes = ['invalid', 'valid', 'in-range', 'out-of-range', 'indeterminate', 'default', 'user-invalid', 'user-valid', 'target', 'required', 'optional'];
for (const c of classes.filter(c => c !== 'indeterminate')) say(c, which(':' + c));
say('indeterminate', which('progress:indeterminate, input[type=checkbox]:indeterminate'));
a.value = 'x'; b.value = 'a@b.hu'; c.value = 5; d.value = 2; e.value = 'abc'; g.checked = true; m.value = '2021-01-01'; n.checked = true; h.indeterminate = true;
say('filled invalid', which(':invalid')); say('filled range', which(':in-range') + ' | ' + which(':out-of-range')); say('undecided', which('input[type=checkbox]:indeterminate'));
a.setCustomValidity('rossz'); say('custom', which(':invalid')); a.setCustomValidity(''); say('custom off', which(':invalid'));
for (const p of ['playing', 'paused', 'muted', 'seeking']) say('supports ' + p, CSS.supports(`selector(:${p})`));
say('form', f.matches(':valid') + ' ' + s.matches(':valid') + ' ' + document.querySelector('form:has(:invalid)'));
location.hash = '#x'; say('aimed at', document.querySelector(':target')?.id);
location.hash = '#none'; say('no target', document.querySelector(':target'));
