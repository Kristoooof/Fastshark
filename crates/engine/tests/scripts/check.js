// Prints the result of every check, one after the other. What a real browser
// prints is in the text file next to each script.
let chain = Promise.resolve();
const print = (name, v) => console.log(name + ' = ' + JSON.stringify(v, (k, x) => x === undefined ? 'undefined' : typeof x === 'object' && x && x.nodeType ? '<' + x.nodeName + '>' : x));
function check(name, f) {
  chain = chain.then(async () => {
    let v;
    try { v = await f(); } catch (e) { v = 'threw ' + e; }
    print(name, v);
  });
}
function finish() { chain.then(() => { window.finished = true; console.log('finished'); }); }
