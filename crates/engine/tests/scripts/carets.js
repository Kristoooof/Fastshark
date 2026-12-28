// Places in the text under a point, and whole records of a database.
{
const fails = f => { try { return String(f()); } catch (e) { return e.name; } }, kind = o => Object.prototype.toString.call(o).slice(8, -1);
const box = document.createElement('div'); box.style.cssText = 'position:absolute;left:0;top:0;width:400px;font:20px monospace;background:#fff'; box.innerHTML = '<p id=one style="margin:0">hello world</p><p id=two style="margin:0">second <b>bold</b> line</p><div id=empty style="height:40px"></div><input id=field value="abcdef" style="font:20px monospace;border:0;padding:0;display:block">'; document.body.append(box);
const at = (e, part) => { const r = document.createRange(); r.setStart(e, 0); r.setEnd(e, e.length); const b = r.getBoundingClientRect(); return [b.left + b.width * part, b.top + b.height / 2]; };
const one = document.getElementById('one').firstChild, bold = box.querySelector('b').firstChild;
const show = p => p && [p.offsetNode.data || p.offsetNode.localName, p.offset];
check('positions', () => [show(document.caretPositionFromPoint(...at(one, 0.01))), show(document.caretPositionFromPoint(...at(one, 0.56))), show(document.caretPositionFromPoint(...at(one, 0.99))), show(document.caretPositionFromPoint(...at(bold, 0.52)))]);
check('beside the text', () => { const [, y] = at(one, 0); return [show(document.caretPositionFromPoint(390, y)), document.caretPositionFromPoint(-5, 5)]; });
check('fields', () => { const b = document.getElementById('field').getBoundingClientRect(); return [show(document.caretPositionFromPoint(b.left + 1, b.top + 10)), show(document.caretPositionFromPoint(b.left + 200, b.top + 10))]; });
check('ranges', () => { const r = document.caretRangeFromPoint(...at(one, 0.56)); return [r.startContainer === one, r.startOffset, r.collapsed, document.caretRangeFromPoint(-1, -1)]; });
check('the class', () => { const p = document.caretPositionFromPoint(...at(one, 0.56)), r = p.getClientRect(); return [kind(p), kind(r), r.width, Object.getOwnPropertyNames(CaretPosition.prototype).sort().join(), fails(() => new CaretPosition()), fails(() => document.caretPositionFromPoint(1))]; });
const wait = r => new Promise((ok, no) => { r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
check('records', async () => {
  const q = indexedDB.open('records', 1); q.onupgradeneeded = () => { const s = q.result.createObjectStore('s'); s.createIndex('by', 'k'); for (const [k, v] of [[1, 'b'], [2, 'a'], [3, 'b']]) s.put({ k: v, n: k }, k); };
  const db = await wait(q), s = db.transaction('s').objectStore('s'), l = [], plain = a => a.map(r => [r.key, r.primaryKey, r.value.n]);
  const all = await wait(s.getAllRecords()); l.push(kind(all[0]), plain(all)); l.push(plain(await wait(s.getAllRecords({ direction: 'prev', count: 2 })))); l.push(plain(await wait(s.index('by').getAllRecords()))); l.push(plain(await wait(s.index('by').getAllRecords({ direction: 'nextunique' })))); l.push(plain(await wait(s.index('by').getAllRecords({ query: 'b' }))), fails(() => s.getAllRecords({ direction: 'x' }))); db.close(); return l;
});
check('done', () => box.remove());
}
