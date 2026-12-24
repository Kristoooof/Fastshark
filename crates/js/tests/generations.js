var log = [], churn = n => { var g; for (var i = 0; i < n; i++) g = { i, l: [i, { j: i }], f: () => i, s: 'x' + i }; return g.l[1].j };
class Node { #p = null; constructor(v) { this.v = v; this.next = null } set p(x) { this.#p = x } get p() { return this.#p } }
var S = Symbol('s'), old = { list: [null, null, null], node: new Node(0), map: new Map, set: new Set, weak: new WeakMap, args: null, acc: {}, big: {} };
for (var i = 0; i < 40; i++) old.big['k' + i] = null;
var shared = null, setShared = v => { shared = v }, getShared = () => shared;
var counter = (() => { let held = { n: 0 }; return { put(n) { held = { n, more: [n] } }, get: () => held } })();
function* gen() { let last = { n: -1 }; while (true) { const x = yield last; last = { n: x, l: [x] } } }
var g = gen(); g.next();
var ref = null, keyOld = {}, frozen = Object.freeze([{}]), bound = null, proto = { base: 1 }, child = Object.create(proto);
churn(CHURN);
var bad = 0, check = (a, b) => { if (a !== b) bad++ };
for (var r = 0; r < ROUNDS; r++) {
  old.list[r % 3] = { r }; old.node.next = new Node({ r }); old.node.p = [r]; old[S] = { r };
  old.map.set('a', { r }); old.map.set({ r }, r); if (old.map.size > 5) old.map = new Map([['a', { r }]]);
  old.set.add({ r }); if (old.set.size > 5) old.set.clear();
  old.weak.set(keyOld, { r }); var k = { r }; old.weak.set(k, [r]); ref = new WeakRef(k);
  old.big['k' + r % 40] = [r]; setShared({ r }); counter.put(r); var y = g.next(r).value;
  Object.defineProperty(old.acc, 'x', { get: (n => () => n.r)({ r }), configurable: true });
  bound = function () { return [this.r, ...arguments] }.bind({ r }, { q: r });
  proto.late = { r }; Object.setPrototypeOf(child, r % 7 ? proto : { base: 1, late: { r } });
  old.list.push({ r }); if (old.list.length > 50) old.list.length = 3;
  churn(300);
  check(old.list[r % 3].r, r); check(old.node.next.v.r, r); check(old.node.p[0], r); check(old[S].r, r); check(old.map.get('a').r, r);
  check(old.weak.get(keyOld).r, r); check(old.weak.get(k)[0], r); check(ref.deref(), k); check(old.big['k' + r % 40][0], r);
  check(getShared().r, r); check(counter.get().more[0], r); check(y.l[0], r); check(old.acc.x, r); check(bound()[0], r); check(bound()[1].q, r);
  check(child.late.r, r); check(old.list[old.list.length - 1].r, old.list.length > 3 ? r : old.list[2].r);
}
var out, t = s => s, tag = () => t`a${1}b`, first = tag();
churn(CHURN); check(first, tag()); check(first[1], 'b');
(async () => { var l = []; for (var i = 0; i < 200; i++) { var o = { i }; await null; churn(50); l.push(await new Promise(y => { var p = { i }; Promise.resolve().then(() => { churn(50); y([o, p]) }) })) } l.forEach(([a, b], i) => { check(a.i, i); check(b.i, i) }); out = bad + ' wrong' })();
0
