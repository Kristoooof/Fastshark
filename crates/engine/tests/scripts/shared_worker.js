// A worker that several users share.
{
const text = `let n = 0; onconnect = e => { n++; const p = e.ports[0]; p.onmessage = m => p.postMessage([m.data, n, name, e.data, e.source === p, e.ports.length, typeof postMessage, Object.prototype.toString.call(self)]); p.postMessage('hello ' + n); };`;
const url = URL.createObjectURL(new Blob([text], { type: 'text/javascript' })), next = p => new Promise(ok => { p.onmessage = e => ok(e.data); }), kind = o => Object.prototype.toString.call(o).slice(8, -1);
const fails = f => { try { return String(f()); } catch (e) { return e.name; } };
check('two users of one worker', async () => { const a = new SharedWorker(url, 'one'), l = [kind(a), kind(a.port), await next(a.port)]; a.port.postMessage(1); l.push(await next(a.port)); const b = new SharedWorker(url, { name: 'one' }); l.push(await next(b.port), a.port === b.port); a.port.postMessage(2); l.push((await next(a.port))[1]); return l; });
check('another name', async () => { const c = new SharedWorker(url, 'two'); return next(c.port); });
check('another type', async () => { const m = new SharedWorker(url, { name: 'one', type: 'module' }); return new Promise(ok => { m.onerror = e => ok([e.type, kind(e)]); }); });
check('bad addresses', () => [fails(() => new SharedWorker()), fails(() => new SharedWorker('http://[/')), fails(() => new SharedWorker('http://other.example/x.js')), fails(() => SharedWorker('x'))]);
check('members', () => [Object.getOwnPropertyNames(SharedWorker.prototype).sort().join(), fails(() => SharedWorker.prototype.port)]);
}
