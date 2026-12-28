// Files that belong to a site.
{
const kind = o => Object.prototype.toString.call(o).slice(8, -1), names = async d => { const l = []; for await (const n of d.keys()) l.push(n); return l.sort(); }, text = async h => (await h.getFile()).text();
const fails = p => Promise.resolve().then(p).then(v => 'ok ' + v, e => e.name), put = async (h, v, o) => { const w = await h.createWritable(o); await w.write(v); await w.close(); };
let root;
check('an empty folder', async () => { root = await navigator.storage.getDirectory(); for (const n of await names(root)) await root.removeEntry(n, { recursive: true }); return [kind(root), root.kind, root.name, await names(root), await root.isSameEntry(await navigator.storage.getDirectory())]; });
check('writing and reading', async () => {
  const h = await root.getFileHandle('a.txt', { create: true }), l = [kind(h), h.kind, h.name, (await h.getFile()).size]; await put(h, 'hello'); const f = await h.getFile(); l.push(f.name, f.type, f.size, await f.text(), Date.now() - f.lastModified < 60000);
  const w = await h.createWritable({ keepExistingData: true }); l.push(kind(w), w instanceof WritableStream, w.locked); await w.seek(5); await w.write(' world'); await w.write({ type: 'write', position: 0, data: new Uint8Array([72]) }); l.push(await text(h)); await w.close(); l.push(await text(h));
  await put(h, new Blob(['xy'])); l.push(await text(h)); const t = await h.createWritable({ keepExistingData: true }); await t.truncate(1); await t.write('Z'); await t.write({ type: 'truncate', size: 4 }); await t.close(); l.push([...new Uint8Array(await (await h.getFile()).arrayBuffer())]);
  const x = await h.createWritable(); await x.write('lost'); await x.abort(); l.push((await h.getFile()).size); return l;
});
check('folders', async () => {
  const d = await root.getDirectoryHandle('dir', { create: true }), e = await d.getDirectoryHandle('deep', { create: true }), h = await e.getFileHandle('b.json', { create: true }), l = [kind(d), await names(root), await root.resolve(h), await d.resolve(root), await e.resolve(e)];
  const all = []; for await (const [n, x] of root) all.push([n, x.kind]); l.push(all.sort()); const some = []; for await (const x of root.values()) some.push(x.name); l.push(some.sort(), await h.isSameEntry(await e.getFileHandle('b.json')), await h.isSameEntry(d)); return l;
});
check('errors', async () => [await fails(() => root.getFileHandle('none')), await fails(() => root.getFileHandle('dir')), await fails(() => root.getDirectoryHandle('a.txt')), await fails(() => root.getFileHandle('')), await fails(() => root.getFileHandle('a/b')), await fails(() => root.getFileHandle('..')), await fails(() => root.removeEntry('dir')), await fails(() => root.removeEntry('none')), await fails(() => root.getFileHandle())]);
check('bad writing', async () => { const h = await root.getFileHandle('a.txt'), r = []; for (const v of [{ type: 'seek' }, { type: 'write' }, { type: 'x' }, { type: 'truncate' }]) { const w = await h.createWritable(); r.push(await fails(() => w.write(v))); await w.abort().catch(() => {}); } return r; });
check('moving', async () => { const h = await root.getFileHandle('m1', { create: true }), d = await root.getDirectoryHandle('dir'); await put(h, 'moved'); await h.move('m2'); const l = [h.name, (await names(root)).includes('m1')]; await h.move(d); l.push(await root.resolve(h)); await h.move(root, 'm3'); l.push(await text(await root.getFileHandle('m3')), await names(d)); return l; });
check('removing', async () => { const d = await root.getDirectoryHandle('dir'), e = await d.getDirectoryHandle('deep'), h = await e.getFileHandle('b.json'); await root.removeEntry('dir', { recursive: true }); const m = await root.getFileHandle('m3'); await m.remove(); return [await names(root), await fails(() => h.getFile()), await fails(() => names(e)), await fails(() => m.getFile())]; });
check('copies of handles', async () => { const h = structuredClone(await root.getFileHandle('a.txt')); return [kind(h), h.name, (await h.getFile()).size]; });
check('a worker', async () => {
  const text = `onmessage = async e => { const l = [], h = e.data; const fails = async f => { try { return 'ok ' + await f(); } catch (e) { return e.name; } }; try {
    const s = await h.createSyncAccessHandle(); l.push(Object.prototype.toString.call(s), s.getSize()); s.truncate(0); l.push(s.write(new TextEncoder().encode('abcdef')), s.write(new Uint8Array([33]), { at: 8 }), s.getSize()); const b = new Uint8Array(4); l.push(s.read(b, { at: 1 }), [...b], s.read(b), [...b], s.read(b, { at: 100 }));
    l.push(await fails(() => h.createSyncAccessHandle()), await fails(() => h.createWritable())); s.flush(); s.truncate(3); s.close(); l.push(await fails(() => s.getSize())); const t = await h.createSyncAccessHandle(); l.push(t.getSize()); t.close();
    const root = await navigator.storage.getDirectory(); l.push((await (await root.getFileHandle('a.txt')).getFile()).size); } catch (e) { l.push(String(e)); } postMessage(l); };`;
  const w = new Worker(URL.createObjectURL(new Blob([text]))); w.postMessage(await root.getFileHandle('a.txt')); const l = await new Promise((ok, no) => { w.onmessage = e => ok(e.data); w.onerror = e => no(e.message); }); w.terminate(); return [l, typeof FileSystemSyncAccessHandle, 'createSyncAccessHandle' in FileSystemFileHandle.prototype];
});
check('streams', async () => { const h = await root.getFileHandle('s', { create: true }); await new Blob(['from a stream']).stream().pipeTo(await h.createWritable()); const l = [await text(h)]; const w = await h.createWritable(), g = w.getWriter(); await g.write('one'); await g.write('two'); await g.close(); l.push(await text(h)); return l; });
check('the classes', async () => { const l = [await fails(() => new FileSystemHandle()), await fails(() => new FileSystemWritableFileStream())]; for (const c of [FileSystemHandle, FileSystemDirectoryHandle, FileSystemWritableFileStream]) l.push(Object.getOwnPropertyNames(c.prototype).sort().join()); return l; });
check('done', async () => { for (const n of await names(root)) await root.removeEntry(n, { recursive: true }); return names(root); });
}
