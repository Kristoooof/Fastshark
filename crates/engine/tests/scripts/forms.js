document.body.innerHTML = `<form id=f action="/go"><input id=t name=t value=start><input type=checkbox id=c name=c checked><input type=radio name=r value=1 id=r1><input type=radio name=r value=2 id=r2 checked>
<select id=s name=s><option value=a>A<option value=b selected>B<option>C</select><textarea id=x name=x>
area</textarea><button id=b name=b value=go>Go</button><input type=hidden name=h value=hid><input disabled name=d value=no><label for=c id=lab>L</label></form>`;
const $ = id => document.getElementById(id);
check('values', () => [$('t').value, $('c').checked, $('c').value, $('s').value, $('s').selectedIndex, $('x').value, $('s').options.length, $('s').options[2].value, $('s').type, $('b').type]);
check('data', () => [...new FormData($('f'))]);
check('set value', () => { $('t').value = 'new'; return [$('t').value, $('t').getAttribute('value'), $('t').defaultValue]; });
check('attribute after value', () => { $('t').setAttribute('value', 'attr'); return [$('t').value, $('t').defaultValue]; });
check('checkbox', () => { $('c').click(); const a = $('c').checked; $('lab').click(); return [a, $('c').checked, $('c').hasAttribute('checked')]; });
check('checkbox prevented', () => { const f = e => e.preventDefault(); $('c').addEventListener('click', f); $('c').click(); $('c').removeEventListener('click', f); return $('c').checked; });
check('radio', () => { $('r1').click(); return [$('r1').checked, $('r2').checked]; });
check('events', () => { const r = []; for (const t of ['click', 'input', 'change']) $('c').addEventListener(t, e => r.push(e.type + $('c').checked)); $('c').click(); return r; });
check('select', () => { const s = $('s'); s.value = 'a'; const r = [s.selectedIndex, s.options[0].selected, s.options[1].selected]; s.selectedIndex = 2; r.push(s.value); s.value = 'none'; r.push(s.selectedIndex, s.value); s.options[1].selected = true; r.push(s.value, s.selectedOptions.length); s.add(new Option('D', 'd')); r.push(s.length, s.options[3].text); return r; });
check('form', () => { const f = $('f'); return [f.elements.length, f.t === $('t'), f.elements.x === $('x'), f.elements['r'].value, f.method, f.action, f.length, $('t').form === f, f.r.length]; });
check('submit event', () => { const r = []; $('f').onsubmit = e => { e.preventDefault(); r.push(e.submitter && e.submitter.id, e.cancelable); }; $('b').click(); $('f').requestSubmit(); return r; });
check('reset', () => { $('t').value = 'z'; $('f').reset(); return [$('t').value, $('c').checked, $('r2').checked, $('s').value]; });
check('validity', () => { const i = document.createElement('input'); i.required = true; const r = [i.checkValidity(), i.validity.valueMissing]; i.value = 'x'; r.push(i.checkValidity()); i.type = 'email'; r.push(i.validity.typeMismatch); i.setCustomValidity('bad'); r.push(i.validity.customError, i.validationMessage); return r; });
check('textarea', () => { const x = $('x'); x.value = 'a\nb'; return [x.value, x.textContent, x.textLength]; });
check('selection', () => { const t = $('t'); t.value = 'hello'; t.focus(); t.setSelectionRange(2, 2); const a = [t.selectionStart, t.selectionEnd]; t.select(); return [a, t.selectionStart, t.selectionEnd]; });
check('number', () => { const i = document.createElement('input'); i.type = 'number'; i.value = '3'; i.stepUp(2); return [i.value, i.valueAsNumber]; });
check('disabled', () => { let n = 0; const b = document.createElement('button'); b.onclick = () => n++; b.disabled = true; document.body.append(b); b.click(); b.disabled = false; b.click(); return n; });
check('params', () => new URLSearchParams(new FormData($('f'))).toString());
