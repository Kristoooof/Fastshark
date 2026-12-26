// How wide things are that ask for a part of a box which asks them.
const wide = (html, css = '') => { document.body.innerHTML = `<style>*{box-sizing:border-box;margin:0;padding:0}</style><div style="display:flex;width:110px"><div id=x style="${css}">${html}</div></div>`; const r = [document.getElementById('x').offsetWidth, document.getElementById('x').firstElementChild.offsetWidth]; document.body.innerHTML = ''; return r; };
const free = (html) => { document.body.innerHTML = `<style>*{box-sizing:border-box;margin:0;padding:0}</style><div style="float:left" id=x>${html}</div>`; const r = [document.getElementById('x').offsetWidth, document.getElementById('x').firstElementChild.offsetWidth]; document.body.innerHTML = ''; return r; };
const plain = 'appearance:none;border:none;width:100%;';
for (const type of ['range', 'checkbox', 'radio']) {
  check(type, () => [wide(`<input type=${type} style="${plain}height:9px">`), free(`<input type=${type} style="${plain}height:9px">`)]);
  check(type + ' in a flex box', () => wide(`<div style="display:flex"><input type=${type} style="${plain}height:9px"></div>`));
}
check('range as it is', () => [wide('<input type=range>'), free('<input type=range>')]);
check('half', () => [wide('<input type=range style="width:50%">'), free('<input type=range style="width:50%">')]);
check('with a limit', () => [wide('<input type=range style="max-width:100%">'), free('<input type=range style="max-width:50%">')]);
check('calc', () => free('<input type=range style="width:calc(100% - 20px)">'));
check('inside of columns', () => wide('<div style="display:flex;flex-direction:column"><div style="display:flex;position:relative;width:100%"><input type=range style="width:100%"></div></div>', 'display:flex;flex-direction:column'));
for (const t of ['<input STYLE>', '<input size=30 STYLE>', '<textarea cols=30 STYLE></textarea>', '<input type=file STYLE>']) {
  const own = free(t.replace('STYLE', 'style="border:none"')), part = t.replace('STYLE', 'style="border:none;width:100%"');
  check(t, () => [free(part)[0] === own[0], free(part)[1] === own[1], wide(part), wide(part, 'min-width:0')]);
}
