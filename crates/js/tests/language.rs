//! Small programs with the value of their last expression.

use fastshark_js::heap::Flags;
use fastshark_js::object::Kind;
use fastshark_js::value::Value;
use fastshark_js::vm::Vm;

/// Runs a program; its result is shown as `String` would, errors as text.
fn run(src: &str) -> String {
    let result = run_with(src, fastshark_js::parser::LAZY_FROM);
    // It must not matter when a function is compiled.
    assert_eq!(run_with(src, 0), result, "compiled lazily: {src}");
    result
}

fn run_with(src: &str, lazy_from: u32) -> String {
    let src = src.to_string();
    let work = move || {
        let mut vm = Vm::new();
        vm.limits.lazy_from = lazy_from;
        // The value may be an object, which the next call could throw away.
        let r: Result<Value, String> = vm.enter(|vm| {
            let r = vm.run_script("test", &src).map_err(|e| vm.display(&e))?;
            vm.set_global_value("result of the test", r.clone());
            Ok(r)
        });
        // Programs with promises leave their result in `out`.
        let out = vm.enter(|vm| {
            let key = vm.heap.key("out");
            vm.get(vm.global, key)
        });
        let v = match (r, out) {
            (Err(e), _) => return format!("!{e}"),
            (_, Ok(v)) if !v.is_undefined() => v,
            (Ok(v), _) => v,
        };
        vm.enter(|vm| {
            let s = if let Value::Sym(_) = v { Ok(vm.display(&v).into()) } else { vm.to_str(&v).map(Value::Str) };
            match s {
                Ok(s) => vm.display(&s),
                Err(e) => format!("!{}", vm.display(&e)),
            }
        })
    };
    let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(work).expect("thread");
    thread.join().unwrap_or_else(|_| "crash".into())
}

fn check(all: &[(&str, &str)]) {
    if let Ok(path) = std::env::var("JS_DUMP") {
        // For comparing the expectations with another engine.
        use std::io::Write;
        let mut f = std::fs::File::options().append(true).create(true).open(path).expect("file");
        all.iter().for_each(|(src, want)| write!(f, "{src}\u{1}{want}\u{2}").expect("write"));
        return;
    }
    let wrong: Vec<String> = all
        .iter()
        .filter_map(|(src, want)| {
            let got = run(src);
            (got != *want).then(|| format!("{src}\n     got {got}\n    want {want}\n"))
        })
        .collect();
    assert!(wrong.is_empty(), "{} of {} wrong:\n{}", wrong.len(), all.len(), wrong.join("\n"));
}

#[test]
fn operators() {
    check(&[
        ("1 + 2 * 3 - 4 / 2", "5"),
        ("{ let of = 3; var r = of } r", "3"),
        ("'a' + 1 + 2", "a12"),
        ("1 + 2 + 'a'", "3a"),
        ("7 % 3 + ',' + (-7 % 3) + ',' + 5.5 % 2", "1,-1,1.5"),
        ("2 ** 10 + 2 ** 3 ** 0", "1026"),
        (
            "(5 & 3) + ',' + (5 | 3) + ',' + (5 ^ 3) + ',' + ~5 + ',' + (1 << 31) + ',' + (-1 >>> 28) + ',' + (-8 >> 1)",
            "1,7,6,-6,-2147483648,15,-4",
        ),
        (
            "[1 < 2, '10' < '9', '10' < 9, null >= 0, undefined == null, undefined === null, NaN != NaN].join()",
            "true,true,false,true,true,false,true",
        ),
        ("[1 == '1', 0 == '', null == 0, [] == '', [1] == 1, true == '1'].join()", "true,true,false,true,true,true"),
        (
            "typeof 1 + typeof 'a' + typeof undefined + typeof null + typeof {} + typeof (() => 1) + typeof Symbol() + typeof 1n + typeof nope",
            "numberstringundefinedobjectobjectfunctionsymbolbigintundefined",
        ),
        ("let a = 5; a += 2; a *= 3; a -= 1; a /= 4; a **= 2; a %= 7; a", "4"),
        ("let i = 1; i++ + ++i + i-- - --i", "6"),
        ("let x; x ??= 3; x ||= 4; x &&= 5; x", "5"),
        ("null ?? 'd'", "d"),
        ("0 || null || 'z'", "z"),
        ("1 && 0 && 2", "0"),
        ("(1, 2, 3)", "3"),
        ("true ? 1 : 2", "1"),
        ("+'0x10' + +'' + +' 12 ' + +true", "29"),
        ("-'3' + -null", "-3"),
        ("void 0", "undefined"),
        ("'b' in {b: 1} && !('c' in {b: 1}) && 1 in [5, 6]", "true"),
        ("[] instanceof Array && [] instanceof Object && !({} instanceof Array)", "true"),
        ("0.1 + 0.2", "0.30000000000000004"),
        ("1 / -0", "-Infinity"),
        ("2n ** 64n + 1n - 5n / 2n", "18446744073709551615"),
        ("5n > 4 && 2n == 2 && 1n < 1.5 && !(2n === 2)", "true"),
        ("1n + 1", "!TypeError: Cannot mix BigInt and other types, use explicit conversions"),
        ("({valueOf() { return 4 }}) * 2", "8"),
        ("`a${1 + 1}b${'c'}`", "a2bc"),
        ("({toString() { return 'obj' }}) + '!'", "obj!"),
        ("let o = {a: 1}; delete o.a; 'a' in o", "false"),
        ("var s = 'x'; s += s += 'y'; s", "xxy"),
    ]);
}

#[test]
fn control_flow() {
    check(&[
        ("let s = 0; for (let i = 0; i < 10; i++) { if (i == 3) continue; if (i == 6) break; s += i } s", "12"),
        ("let s = ''; for (const k in {a: 1, b: 2, 1: 3}) s += k; s", "1ab"),
        ("let s = ''; for (const c of 'héj😀') s += c + '.'; s", "h.é.j.😀."),
        ("let s = 0; for (const [a, b] of [[1, 2], [3, 4]]) s += a * b; s", "14"),
        ("let n = 0; while (true) { if (++n > 5) break } n", "6"),
        ("let n = 0; do n++; while (n < 3); n", "3"),
        (
            "let r = ''; a: for (let i = 0; i < 3; i++) for (let j = 0; j < 3; j++) { if (j == 1) continue a; if (i == 2) break a; r += i + '' + j + ' ' } r",
            "00 10 ",
        ),
        (
            "function f(x) { switch (x) { case 1: return 'one'; case 2: case 3: return 'few'; default: return 'many' } } f(1) + f(3) + f(9)",
            "onefewmany",
        ),
        ("let r = ''; switch (2) { case 1: r += 1; case 2: r += 2; case 3: r += 3; break; case 4: r += 4 } r", "23"),
        ("switch (5) { default: 'd'; break; case 1: 'x' }", "d"),
        ("let r = []; for (let i = 0; i < 3; i++) r.push(() => i); r.map(f => f()).join()", "0,1,2"),
        ("var r = []; for (var i = 0; i < 3; i++) r.push(() => i); r.map(f => f()).join()", "3,3,3"),
        ("let r = []; for (let i = 0; i < 3; i++) { r.push(() => i); i++ } r.map(f => f()).join()", "1,3"),
        ("function f() { try { return 1 } finally { return 2 } } f()", "2"),
        ("function f() { let r = 1; try { return r } finally { r = 2 } } f()", "1"),
        (
            "let l = ''; function f() { for (const x of [1, 2]) { try { l += x; continue } finally { l += 'f' } } return l } f()",
            "1f2f",
        ),
        ("let l = ''; a: try { l += 1; break a } finally { l += 2 } l", "12"),
        ("let l = ''; try { try { throw 1 } finally { l += 'f' } } catch (e) { l += e } l", "f1"),
        ("try { null.x } catch (e) { e.message }", "Cannot read properties of null (reading 'x')"),
        ("try { nope } catch ({name, message}) { name + ': ' + message }", "ReferenceError: nope is not defined"),
        ("try { throw 5 } catch { 'caught' }", "caught"),
        (
            "function f() { while (true) { try { try { return 'a' } finally { break } } finally { } } return 'b' } f()",
            "b",
        ),
        ("let r = ''; for (const x of [1, 2, 3]) { switch (x) { case 2: continue } r += x } r", "13"),
        (
            "var closed = 0; const it = {[Symbol.iterator]() { return {next: () => ({value: 1, done: false}), return() { closed++; return {} }} }}; for (const x of it) break; try { for (const x of it) throw 1 } catch {} function f() { for (const x of it) return 1 } f(); const [q] = it; closed",
            "4",
        ),
        ("if (0) ; else if (1) 'yes'", "yes"),
        ("l1: l2: for (;;) { break l1 } 'ok'", "ok"),
        ("let r = ''; for (const k in 'ab') r += k; for (var q in null) r += 'x'; r", "01"),
        (
            "var o = {a: 1, f() { return this.a }}, b = 5; with (o) { a = 2; b = 6; var c = a + b + f() } c + o.a + typeof o.b",
            "12undefined",
        ),
        ("(function (x) { with ({x: 2, y: 3}) { return (() => x + y + (typeof z))() } })(1)", "5undefined"),
        ("eval('var ev = 3; ev + 1') + ev", "7"),
    ]);
}

#[test]
fn functions() {
    check(&[
        ("'use strict'; function n(e) { return (n = () => 7 + e)(1) } n(1) + n(2) + n.name", "16n"),
        ("(function () { 'use strict'; { function a() { return a = 3, a } return a() + typeof a } })()", "3number"),
        ("var g = function q() { q = 1; return typeof q }; g()", "function"),
        ("function f(a, b = a + 1, ...c) { return a + b + c.length } f(1) + f(1, 1, 1, 1)", "7"),
        ("(function () { return arguments.length + arguments[1] })(1, 2, 3)", "5"),
        // The object is only made where somebody can tell the difference.
        (
            "function f(a) { var b = arguments.length > 1 && void 0 !== arguments[1] ? arguments[1] : 'x'; return a + b + arguments[7] + arguments['length'] + arguments[-1] } [f(1), f(1, 2), f(1, void 0, 3), f()].join()",
            "1xundefined1undefined,NaN,1xundefined3undefined,undefinedxundefined0undefined",
        ),
        ("function f(a) { a = 5; return arguments[0] + arguments.length } f(1, 2)", "7"),
        ("function f(a) { const g = () => arguments[0]; a = 5; return g() + arguments.length } f(1)", "6"),
        ("function f() { return arguments[Symbol.iterator] === [].values } f()", "true"),
        (
            "Object.prototype[3] = 'p'; function f() { return arguments[3] } var r = f(1); delete Object.prototype[3]; r",
            "p",
        ),
        (
            "function f() { try { return arguments[0].x } finally { if (arguments.length > 1) return arguments[1] } } f({x: 1}, 2)",
            "2",
        ),
        (
            "class A { constructor() { this.n = arguments.length; this.a = arguments[1] } } class B extends A { constructor() { super(...arguments, 9) } } var b = new B(4, 5); [b.n, b.a].join()",
            "3,5",
        ),
        (
            "function f() { return this + [].join.call(arguments) } [f.apply('t', [1, 2]), f.apply('u'), f.apply('v', {length: 2, 0: 7}), f.apply('w', [, 3]), Math.max.apply(null, [1, 9, 3])].join(';')",
            "t1,2;u;v7,;w,3;9",
        ),
        (
            "function f(...l) { return l.length + this.x } const o = {x: 'y', f}; const b = f.bind(o, 1, 2); [b(), b(3), o.f(...[1, 2, 3]), f.apply(o, [1]), b.name, b.length, new (function (a) { this.a = a }.bind(null, 7))().a].join()",
            "2y,3y,3y,1y,bound f,0,7",
        ),
        ("const f = (a, b) => a * b; f(3, 4)", "12"),
        // Global variables of all kinds, again and again from the same place.
        (
            "var g = 0; let h = 0; k = 0; function f() { g = g + 1; h = h + 1; k = k + 1; undefined = 5; NaN = 1 } for (var i = 0; i < 99; i++) f(); Object.defineProperty(this, 'k', {writable: false}); f(); var r = [g, h, k]; Object.defineProperty(this, 'k', {get() { return 'q' }, set(v) { g = v }, configurable: true}); f(); r.push(g, k); delete this.k; try { f(); r.push(k) } catch (e) { r.push(e.name) } r.join() + undefined",
            "100,100,99,q1,q,ReferenceErrorundefined",
        ),
        (
            "'use strict'; var c = 1; const d = 2; function f(x) { c = x; if (x > 40) d = x } var r = ''; for (var i = 0; i < 50; i++) try { f(i) } catch (e) { r = e.name + c } r",
            "TypeError49",
        ),
        // Prototypes that lose something, or have already.
        (
            "Object.defineProperty(Array.prototype, '0', {value: 11, configurable: true}); var a = [], r = a[0]; delete Array.prototype[0]; r + '' + a[0]",
            "11undefined",
        ),
        (
            "function A() {} A.prototype.x = 1; A.prototype.y = 2; A.prototype.z = 3; const a = new A; var r = ''; for (var i = 0; i < 9; i++) { r += a.x + '' + a.y + a.z + ';'; if (i == 3) delete A.prototype.y; if (i == 5) A.prototype.y = 7; if (i == 7) Object.prototype.y = 0, delete A.prototype.y } delete Object.prototype.y; r + Object.keys(A.prototype)",
            "123;123;123;123;1undefined3;1undefined3;173;173;103;x,z",
        ),
        (
            "const p = {a: 1, b: 2, get c() { return this.d }}; delete p.a; const o = Object.create(p); o.d = 5; var r = []; for (var i = 0; i < 5; i++) { r.push(o.a, o.b, o.c); p.a = i } r.join() + Object.keys(p) + JSON.stringify(Object.getOwnPropertyDescriptor(p, 'b')) + (Object.getPrototypeOf(p) === Object.prototype)",
            ",2,5,0,2,5,1,2,5,2,2,5,3,2,5b,c,a{\"value\":2,\"writable\":true,\"enumerable\":true,\"configurable\":true}true",
        ),
        (
            "class P { #a = 1; b = this.#a + 1; get v() { return this.#a } set v(x) { this.#a = x } m() { return 'P' + this.b } static #s = 3; static t(o) { return #a in o ? o.#a : P.#s } #p() { return this.#a } q() { return this.#p() } } class Q extends P { c = super.m(); constructor(x) { super(); this.v = x; this.d = this.c + this.v } m() { return 'Q' + super.m() } } class R extends Q {} var r = []; for (var i = 0; i < 300; i++) { var o = new R(i); r = [o.b, o.c, o.d, o.m(), o.q(), P.t(o), P.t({}), Object.keys(o)] } r.join('|')",
            "2|P2|P2299|QP2|299|299|3|b,c,d",
        ),
        (
            "class A { x = (() => { throw 'no' })() } class B extends A { constructor() { try { super() } catch (e) { return {e} } } } var r = ''; for (var i = 0; i < 200; i++) r = new B().e; try { new A } catch (e) { r += e } class C extends A { constructor() {} } try { new C } catch (e) { r += e.name } r",
            "nonoReferenceError",
        ),
        ("const o = {x: 5, f() { return (() => this.x)() }}; o.f()", "5"),
        ("function F(x) { this.x = x } F.prototype.get = function () { return this.x }; new F(7).get()", "7"),
        ("function f({a, b: {c = 3} = {}}, [d, , e = 5] = [1]) { return [a, c, d, e].join() } f({a: 1})", "1,3,1,5"),
        (
            "let [a, ...b] = [1, 2, 3], {c, ...d} = {c: 4, e: 5, f: 6}; a + b.join('') + c + JSON.stringify(d)",
            "1234{\"e\":5,\"f\":6}",
        ),
        ("let a = 1, b = 2; [a, b] = [b, a]; a + ',' + b", "2,1"),
        ("let o = {}; [o.a, o['b']] = [1, 2]; ({x: o.c} = {x: 3}); JSON.stringify(o)", "{\"a\":1,\"b\":2,\"c\":3}"),
        ("function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2) } fib(20)", "6765"),
        ("(function f(n) { return n ? n + f(n - 1) : 0 })(100)", "5050"),
        ("h(); function h() { return 'hoisted' } h()", "hoisted"),
        ("const c = (() => { let n = 0; return {inc: () => ++n, get: () => n} })(); c.inc(); c.inc(); c.get()", "2"),
        ("Math.max(...[1, 5, 3], ...new Set([9]))", "9"),
        (
            "function f() {} f.name + (() => {}).name + ({m() {}}).m.name + f.length + ((a, b, c = 1) => 1).length",
            "fm02",
        ),
        ("const g = () => {}; let {x = () => {}} = {}; g.name + x.name", "gx"),
        (
            "function f() { return this } typeof f() + typeof (function () { 'use strict'; return this })()",
            "objectundefined",
        ),
        ("f.call({v: 1}, 2) + f.apply({v: 3}, [4]) + f.bind({v: 5}, 6)(); function f(a) { return this.v + a }", "21"),
        ("new (class { constructor() { return {a: 5} } })().a", "5"),
        ("function f() { return new.target === f } new f() instanceof f && !f()", "true"),
        ("(function () { return typeof arguments })() + String((x => x).toString())", "objectx => x"),
        ("let f = function g() { return typeof g }; f() + typeof g", "functionundefined"),
        ("x; let x = 1", "!ReferenceError: Cannot access 'x' before initialization"),
        ("(() => { y; const y = 1 })()", "!ReferenceError: Cannot access 'y' before initialization"),
        ("const c = 1; c = 2", "!TypeError: Assignment to constant variable 'c'."),
        ("(() => { const c = 1; c++ })()", "!TypeError: Assignment to constant variable 'c'."),
        ("a.b.c; var a = {}", "!TypeError: Cannot read properties of undefined (reading 'b')"),
        ("var a = {}; a.b.c()", "!TypeError: Cannot read properties of undefined (reading 'c')"),
        ("var a = {}; a.foo()", "!TypeError: a.foo is not a function"),
        (
            "function r() { r() } try { r() } catch (e) { e.name + e.message }",
            "RangeErrorMaximum call stack size exceeded",
        ),
        ("function r() { [1].forEach(r) } try { r() } catch (e) { e.name }", "RangeError"),
        ("new Function('a', 'b', 'return a + b')(1, 2)", "3"),
        ("{ function inner() { return 1 } } inner()", "1"),
        ("(function () { if (true) { function k() { return 7 } } return k() })()", "7"),
        ("let o = {get a() { return this._a * 2 }, set a(v) { this._a = v }}; o.a = 4; o.a", "8"),
        ("let n = 0; const o = {get x() { n++; return {y: 1} }}; o.x.y += 5; n", "1"),
    ]);
}

#[test]
fn classes() {
    check(&[
        (
            "class A { constructor(x) { this.x = x } get d() { return this.x * 2 } static s() { return 's' } } new A(4).d + A.s()",
            "8s",
        ),
        ("class A { hi() { return 'A' } } class B extends A { hi() { return super.hi() + 'B' } } new B().hi()", "AB"),
        (
            "class A { constructor(a) { this.a = a } } class B extends A { constructor() { super(3); this.b = 4 } } const b = new B; b.a + b.b",
            "7",
        ),
        (
            "class A { x = 1; y = this.x + 1; #z = 5; static q = 9; getZ() { return this.#z++ } } const a = new A; a.getZ() + a.getZ() + a.y + A.q",
            "22",
        ),
        (
            "class A { #p() { return 'priv' } static #n = 3; static n() { return A.#n } r() { return this.#p() } has(o) { return #p in o } } new A().r() + A.n() + new A().has({})",
            "priv3false",
        ),
        (
            "class A { get #x() { return 1 } set #x(v) { this.v = v } t() { this.#x = 5; return this.#x + this.v } } new A().t()",
            "6",
        ),
        ("class A { static { this.z = 'block' } } A.z", "block"),
        ("class A { ['a' + 'b']() { return 1 } static ['c' + 1] = 2 } new A().ab() + A.c1", "3"),
        (
            "class E2 extends Error { constructor(m) { super(m); this.name = 'E2' } } const e = new E2('boo'); e + (e instanceof Error) + (e instanceof E2)",
            "E2: bootruetrue",
        ),
        (
            "class A extends Array { sum() { return this.reduce((a, b) => a + b, 0) } } const a = new A; a.push(1, 2, 3); a.sum() + a.length + a.map(x => x * 2).sum()",
            "21",
        ),
        ("class A {} A()", "!TypeError: Class constructor cannot be invoked without 'new'"),
        (
            "class A extends Object { constructor() { this.x } } new A",
            "!ReferenceError: Must call super constructor in derived class before accessing 'this' or returning from it",
        ),
        ("class A { constructor() { this.k = new.target.name } } class B extends A {} new B().k", "B"),
        ("class A { static x = this.name; f = () => this.v; v = 3 } A.x + new A().f()", "A3"),
        ("class B { m() { return 1 } } class A extends B { m() { return (() => super.m() + 1)() } } new A().m()", "2"),
        (
            "class A extends (class { b() { return 'x' } }) { constructor() { const f = () => super(); f() } } new A().b()",
            "x",
        ),
        ("var o = {__proto__: {f() { return 'p' }}, f() { return super.f() + 'o' }}; o.f()", "po"),
        ("(class {}).name + (class X {}).name + typeof class {}", "Xfunction"),
        (
            "class A { static async *g() {} static get [Symbol.species]() { return 1 } } A[Symbol.species] + typeof A.g",
            "1function",
        ),
        (
            "class A { a() {} } Object.keys(A.prototype).length + Object.getOwnPropertyNames(A.prototype).join()",
            "0constructor,a",
        ),
        (
            "class A { #a; static t(o) { return o.#a } } A.t({})",
            "!TypeError: Cannot read private member #a from an object whose class did not declare it",
        ),
        ("class C { static #count = 0; static inc() { return ++C.#count } } C.inc(); C.inc()", "2"),
    ]);
}

/// Constructors have several short cuts. The answers are those of another
/// engine.
#[test]
fn all_kinds_of_constructors() {
    check(&[
        (
            "class A { x = 1; constructor(a) { this.a = a; this.nt = new.target.name } } class B extends A { y = this.x + 1 } class C extends B { constructor(...l) { super(...l, 9); this.z = l.length } } for (var i = 0; i < 60; i++) var c = new C(i, 2); [Object.keys(c).join(), c.a, c.nt, c.x, c.y, c.z, c instanceof A].join('|')",
            "x,a,nt,y,z|59|C|1|2|2|true",
        ),
        (
            "class A { constructor(a) { if (a) return { own: a } } } class B extends A { f = 5; constructor(a) { super(a); this.g = 1 } } for (var i = 0; i < 60; i++) var c = new B(i % 2 ? 7 : 0), d = new B(0); JSON.stringify([c, d])",
            "[{\"own\":7,\"f\":5,\"g\":1},{\"f\":5,\"g\":1}]",
        ),
        (
            "class A {} class B extends A { constructor(m) { if (m == 1) return; super(); if (m == 2) return 1; if (m == 3) super(); if (m == 4) return { q: 1 } } } var r = []; for (var i = 0; i < 60; i++) for (var m = 0; m < 5; m++) { let v; try { v = JSON.stringify(new B(m)) } catch (e) { v = e.name } r[m] = v } r.join()",
            "{},ReferenceError,TypeError,ReferenceError,{\"q\":1}",
        ),
        (
            "class A { constructor(f) { this.v = f } } class B extends A { constructor() { var go = () => super(4); go(); this.w = (() => this.v)() } } for (var i = 0; i < 60; i++) var b = new B; b.v + ',' + b.w",
            "4,4",
        ),
        (
            "class A extends Array { n = 3 } for (var i = 0; i < 60; i++) { var a = new A(1, 2, 3); a.push(4) } [a.length, a.n, a instanceof A, Array.isArray(a), a.map(x => x * 2) instanceof A].join()",
            "4,3,true,true,true",
        ),
        (
            "class A extends Error { constructor(m) { super(m); this.name = 'Mine' } } class B extends A {} for (var i = 0; i < 60; i++) var e = new B('no'); String(e) + (e instanceof Error)",
            "Mine: notrue",
        ),
        (
            "class Base { constructor(o) { return o } } class S extends Base { #p = 4; static has(o) { return #p in o } static get(o) { return o.#p } } for (var i = 0; i < 60; i++) { var o = Object.freeze({}); var r = [S.has(o)]; try { new S(o); r.push(S.has(o), S.get(o)) } catch (e) { r.push(e.name) } } r.join()",
            "false,true,4",
        ),
        (
            "class Base { constructor(o) { return o } } class F extends Base { a = 1 } var r = []; for (var i = 0; i < 60; i++) { r = []; for (const o of [{}, { a: 5 }, [], Object.freeze({}), Object.defineProperty({}, 'a', { value: 2 }), new Proxy({}, { defineProperty(t, k, d) { r.push('trap' + k + d.enumerable); return Reflect.defineProperty(t, k, d) } })]) try { r.push(new F(o).a) } catch (e) { r.push(e.name) } } r.join()",
            "1,1,1,TypeError,TypeError,trapatrue,1",
        ),
        (
            "class A { a = 1; 'b c' = 2; 3 = 4; ['d' + 1] = 5; static s = 6; static #t = 7; static u() { return this.#t } e; f = () => this.a } for (var i = 0; i < 60; i++) var x = new A; JSON.stringify(x) + ('e' in x) + x.f() + A.s + A.u() + x.f.name",
            "{\"3\":4,\"a\":1,\"b c\":2,\"d1\":5}true167f",
        ),
        (
            "class A { set a(v) { throw 1 } } class B extends A { a = 3 } for (var i = 0; i < 60; i++) var b = new B; b.a",
            "3",
        ),
        (
            "function f() { return arguments.length + [].slice.call(arguments).join('') } function g(a) { 'use strict'; arguments[0] = 9; return a + typeof Object.getOwnPropertyDescriptor(arguments, 'callee').get + Object.keys(arguments) } function h(a) { var s = 0; for (var x of arguments) s += x; return s + (() => arguments.length)() + arguments.callee.name } for (var i = 0; i < 60; i++) var r = [f(1, 2), f(), g(1, 2), h(1, 2, 3)]; r.join('|')",
            "212|0|1function0,1|9h",
        ),
        (
            "function f(...l) { return l.length + ':' + l } var it = { *[Symbol.iterator]() { yield 1; yield 2 } }; for (var i = 0; i < 60; i++) { var l = [1, , 3]; var r = [f(...l), f(...it), f(...'ab'), f(...new Set([4, 4, 5])), Math.max(...l.filter(x => x)), new Date(...[2020, 1, 1]).getMonth()]; } r.join('|')",
            "3:1,,3|2:1,2|2:a,b|2:4,5|3|1",
        ),
        (
            "var l = [1, 2]; l[Symbol.iterator] = function* () { yield 7 }; function f(...l) { return l.join() } for (var i = 0; i < 60; i++) var r = f(...l) + f(...[1, 2]); r",
            "71,2",
        ),
        (
            "function f(...l) { l.push(1); return l.length } var a = [1, 2]; for (var i = 0; i < 60; i++) f(...a); a.length",
            "2",
        ),
        (
            "class A { constructor() { this.t = new.target === B } } class B extends A {} for (var i = 0; i < 60; i++) var r = [new B().t, new A().t, Reflect.construct(A, [], B) instanceof B, Reflect.construct(B, [], A).t]; r.join()",
            "true,false,true,false",
        ),
        (
            "class A {} class B extends A {} var r = []; for (var i = 0; i < 60; i++) { new B } Object.setPrototypeOf(B, class { constructor() { this.other = 1 } }); r.push(new B().other); Object.setPrototypeOf(B, Math.max); try { new B } catch (e) { r.push(e.name) } B.prototype.z = 3; r.join()",
            "1,TypeError",
        ),
        (
            "const S = Symbol('s'), T = Symbol('t'); class P { get [T]() { return this.k } } class A extends P { constructor(k) { super(); this.k = k; this[S] = { k } } } var o = Object.create(new A(4)); for (var i = 0; i < 60; i++) { var a = new A(i); var r = [a[S].k == i, a[T] == i, o[S].k, o[T], {}[S], 'x'[S], [1][T], ['k'].map(n => o[n])[0], a['none'], [5]['0'], [5]['length']] } r.join('|')",
            "true|true|4|4||||4||5|1",
        ),
        (
            "const S = Symbol(); var a = {}, b = { [S]: 1 }, r = 0; for (var i = 0; i < 60 * 9; i++) { if (i == 60 * 5) a[S] = 2; if (i == 60 * 7) delete b[S]; r += (a[S] || 0) + (b[S] || 0) } r / 60",
            "15",
        ),
        (
            "var n = 0; class A { constructor(d) { if (d > 0) this.n = new B(d - 1); n++ } } class B extends A {} for (var i = 0; i < 60; i++) new B(20); n / 60",
            "21",
        ),
        (
            "class A { constructor() { new B } } class B extends A {} var r; for (var i = 0; i < 3; i++) try { new B } catch (e) { r = e.name } r",
            "RangeError",
        ),
    ]);
}

#[test]
fn generators_and_iterators() {
    check(&[
        (
            "function* g() { const x = yield 1; yield x * 2; return 3 } const i = g(); [i.next().value, i.next(5).value, i.next().value, i.next().done].join()",
            "1,10,3,true",
        ),
        (
            "function* g() { yield* [1, 2]; const r = yield* h(); yield r } function* h() { yield 3; return 4 } [...g()].join()",
            "1,2,3,4",
        ),
        (
            "function* g() { try { yield 1; yield 2 } finally { log = 'f' } } var log = ''; for (const x of g()) break; log",
            "f",
        ),
        (
            "function* g() { try { yield 1 } catch (e) { yield 'c' + e } } const i = g(); i.next(); i.throw(5).value",
            "c5",
        ),
        (
            "function* g() { try { yield 1 } finally { yield 2 } } const i = g(); i.next(); JSON.stringify([i.return(9), i.next()])",
            "[{\"value\":2,\"done\":false},{\"value\":9,\"done\":true}]",
        ),
        ("function* n() { let i = 0; while (true) yield i++ } const [a, b, c] = n(); a + b + c", "3"),
        ("const o = {*[Symbol.iterator]() { yield 'a'; yield 'b' }}; [...o].join('') + Array.from(o).length", "ab2"),
        ("function* g(a = 1) { yield a + arguments.length } g().next().value + g(2, 3).next().value", "5"),
        ("[...[1, 2, 3].entries()].join('|') + [...'ab'].length + [...new Map([[1, 2]]).keys()]", "0,1|1,2|2,321"),
        (
            "function* g() { yield 1; yield 2; yield 3; yield 4 } g().filter(x => x % 2).map(x => x * 10).toArray().join() + [...g().take(2)].join() + [...g().drop(3)]",
            "10,301,24",
        ),
        (
            "function* d() { try { yield* inner() } catch (e) { yield 'o' + e } } function* inner() { yield 1; throw 2 } [...d()].join()",
            "1,o2",
        ),
        ("Object.prototype.toString.call((function* () {})())", "[object Generator]"),
    ]);
}

#[test]
fn promises_and_async() {
    check(&[
        ("var out = []; (async () => { out.push(1); await null; out.push(3) })(); out.push(2); 0", "1,2,3"),
        (
            "var out; (async () => { try { await Promise.reject(5) } catch (e) { return e + 1 } })().then(v => out = v); 0",
            "6",
        ),
        (
            "var out; Promise.resolve(1).then(v => v + 1).then(v => { throw v }).catch(v => v * 10).finally(() => 99).then(v => out = v); 0",
            "20",
        ),
        ("var out; Promise.all([1, Promise.resolve(2), (async () => 3)()]).then(v => out = v.join('-')); 0", "1-2-3"),
        (
            "var out; Promise.allSettled([Promise.reject(1), 2]).then(v => out = JSON.stringify(v)); 0",
            "[{\"status\":\"rejected\",\"reason\":1},{\"status\":\"fulfilled\",\"value\":2}]",
        ),
        ("var out; Promise.any([Promise.reject(1), Promise.resolve(7)]).then(v => out = v); 0", "7"),
        ("var out; Promise.any([]).catch(e => out = e.name + e.errors.length); 0", "AggregateError0"),
        ("var out; Promise.race([new Promise(() => {}), Promise.resolve('r')]).then(v => out = v); 0", "r"),
        (
            "var out = ''; (async () => { for await (const x of [Promise.resolve(1), 2]) out += x; for await (const x of g()) out += x; async function* g() { yield 3; await 0; yield 4 } })(); 0",
            "1234",
        ),
        (
            "var out = ''; Promise.resolve().then(() => out += 1).then(() => out += 2); Promise.resolve().then(() => out += 'a').then(() => out += 'b'); 0",
            "1a2b",
        ),
        ("var out; new Promise((_, r) => r(new Error('x'))).catch(e => out = e.message); 0", "x"),
        (
            "var out; (async () => { const [a, b] = await Promise.all([f(1), f(2)]); return a + b })().then(v => out = v); async function f(x) { await 0; return x * 2 }",
            "6",
        ),
        (
            "var out = ''; async function* g() { try { yield 1; yield 2 } finally { out += 'f' } } (async () => { for await (const x of g()) { out += x; break } })(); 0",
            "1f",
        ),
        ("var out; const t = {then(r) { r(8) }}; (async () => out = await t)(); 0", "8"),
        ("var out; class A { async m() { return this.v } v = 4 } new A().m().then(v => out = v); 0", "4"),
        ("var out; const p = Promise.withResolvers(); p.promise.then(v => out = v); p.resolve(3); 0", "3"),
        (
            "var out = ''; (async () => { try { await (async () => { throw 1 })() } finally { out += 'f' } })().catch(e => out += e); 0",
            "f1",
        ),
        ("(async () => {})() instanceof Promise", "true"),
        ("var out; class P extends Promise {} out = P.resolve(1).then(x => x) instanceof P", "true"),
    ]);
}

#[test]
fn objects() {
    check(&[
        (
            "const a = 1, o = {a, ['b' + 1]: 2, 'c d': 3, 5: 4, ...{e: 6}}; JSON.stringify(o)",
            "{\"5\":4,\"a\":1,\"b1\":2,\"c d\":3,\"e\":6}",
        ),
        ("Object.keys({b: 1, a: 2, 1: 3}).join() + Object.values({x: 1}) + Object.entries({y: 2})", "1,b,a1y,2"),
        ("Object.assign({a: 1}, null, {b: 2}).b + Object.fromEntries([['k', 5]]).k", "7"),
        ("const o = Object.freeze({a: 1, b: [1]}); o.a = 2; o.b.push(2); o.a + o.b.length + Object.isFrozen(o)", "4"),
        ("'use strict'; Object.freeze({a: 1}).a = 2", "!TypeError: Cannot assign to read only property 'a' of object"),
        (
            "const o = {}; Object.defineProperty(o, 'x', {value: 1}); o.x = 2; delete o.x; o.x + Object.keys(o).length",
            "1",
        ),
        (
            "const o = Object.create({inherited: 1}, {own: {value: 2, enumerable: true}}); o.inherited + o.own + Object.keys(o).join()",
            "3own",
        ),
        ("const o = {a: 1}; o.hasOwnProperty('a') + '' + Object.hasOwn(o, 'b') + ('toString' in o)", "truefalsetrue"),
        ("let o = {a: {b: null}}; [o?.a?.b?.c, o.x?.y.z.w, o.f?.(), o?.['a'] === o.a].join()", ",,,true"),
        ("const o = {f() { return this === o }}; o?.f() && (o?.f)() && o.f?.()", "true"),
        ("Object.getOwnPropertyDescriptor({get x() { return 1 }}, 'x').set === undefined", "true"),
        (
            "const p = new Proxy({}, {get: (t, k) => k + '!', has: () => true, ownKeys: () => ['q'], getOwnPropertyDescriptor: () => ({value: 1, enumerable: true, configurable: true})}); p.foo + ('z' in p) + Object.keys(p)",
            "foo!trueq",
        ),
        (
            "const t = {}; const p = new Proxy(t, {set(t, k, v) { t[k] = v * 2; return true }}); p.a = 4; t.a + p.a",
            "16",
        ),
        (
            "const p = new Proxy(function () {}, {apply: (t, th, a) => a.length, construct: () => ({c: 1})}); p(1, 2) + new p().c",
            "3",
        ),
        (
            "Reflect.ownKeys({a: 1, [Symbol('s')]: 2, 0: 3}).length + Reflect.get({get a() { return this.b }}, 'a', {b: 5}) + Reflect.construct(Array, [3]).length",
            "11",
        ),
        (
            "const m = new Map([['a', 1]]); m.set('b', 2).delete('a'); m.size + [...m].join() + m.get('b') + m.has('a')",
            "1b,22false",
        ),
        ("const m = new Map; m.set(NaN, 1).set(0, 2); m.get(NaN) + m.get(-0)", "3"),
        (
            "const s = new Set([1, 1, 2]); s.add(3); let r = 0; s.forEach(v => { r += v; if (v < 5) s.add(v + 3) }); r + ',' + s.size",
            "28,7",
        ),
        (
            "[...new Set([1, 2, 3]).intersection(new Set([2, 3, 4]))].join() + new Set([1]).isSubsetOf(new Set([1, 2]))",
            "2,3true",
        ),
        (
            "const w = new WeakMap, k = {}; w.set(k, 5); w.get(k) + '' + w.has({}) + new WeakRef(k).deref().constructor.name",
            "5falseObject",
        ),
        (
            "const s = Symbol('d'); const o = {[s]: 1}; s.toString() + s.description + o[s] + JSON.stringify(o) + (Symbol.for('a') === Symbol.for('a'))",
            "Symbol(d)d1{}true",
        ),
        ("String({}) + [1, [2, 3]] + String(null) + [null, undefined, 1]", "[object Object]1,2,3null,,1"),
        ("var o = {a: 1, b: 2, c: 3}; delete o.b; o.d = 4; o.b = 5; Object.keys(o).join()", "a,c,d,b"),
        (
            "const o = {}; for (let i = 0; i < 2000; i++) o['k' + i] = i; delete o.k5; o.k1999 + Object.keys(o).length",
            "3998",
        ),
        ("class T { get [Symbol.toStringTag]() { return 'TT' } } String(new T)", "[object TT]"),
        ("const a = {}; a.self = a; JSON.stringify(a)", "!TypeError: Converting circular structure to JSON"),
        (
            "JSON.stringify({a: [1, 'x', null, undefined, () => 1], b: undefined, c: new Date(0), d: NaN, e: {}, f: []})",
            "{\"a\":[1,\"x\",null,null,null],\"c\":\"1970-01-01T00:00:00.000Z\",\"d\":null,\"e\":{},\"f\":[]}",
        ),
        ("JSON.stringify({a: 1, b: [1, 2]}, null, 2)", "{\n  \"a\": 1,\n  \"b\": [\n    1,\n    2\n  ]\n}"),
        (
            "JSON.stringify({a: 1, b: 2, c: 3}, ['a', 'c']) + JSON.stringify({a: 1}, (k, v) => typeof v == 'number' ? v + 1 : v)",
            "{\"a\":1,\"c\":3}{\"a\":2}",
        ),
        (
            "const o = JSON.parse('{\"a\":[1,2,{\"b\":\"\\\\u00e1\\\\n\"}],\"c\":-1.5e2}'); o.a[2].b.length + o.c",
            "-148",
        ),
        ("JSON.parse('[1,2]', (k, v) => Array.isArray(v) ? v : v * 2).join()", "2,4"),
        (
            "try { JSON.parse('{a:1}') } catch (e) { e.name + ': ' + e.message }",
            "SyntaxError: Unexpected token 'a' in JSON at position 1",
        ),
        ("JSON.parse('{\"__proto__\": 1}').__proto__ + JSON.stringify('\\u2028\\ud800')", "1\"\u{2028}\\ud800\""),
        ("globalThis.zz = 5; zz + this.zz + (globalThis === this)", "11"),
    ]);
}

#[test]
fn arrays() {
    check(&[
        ("const a = [3, 1, 2]; a.sort(); a.push(4); a.unshift(0); a.pop(); a.shift(); a.join()", "1,2,3"),
        (
            "[10, 9, 1].sort().join() + [10, 9, 1].sort((a, b) => a - b).join() + [3, , 1].sort().length",
            "1,10,91,9,103",
        ),
        ("[1, 2, 3, 4].filter(x => x % 2).map(x => x * x).reduce((a, b) => a + b)", "10"),
        ("[1, 2, 3].indexOf(2) + [1, 2, 3].lastIndexOf(9) + [NaN].indexOf(NaN) + '' + [NaN].includes(NaN)", "-1true"),
        (
            "const a = [1, 2, 3, 4, 5]; a.splice(1, 2, 'x', 'y', 'z').join() + '|' + a.join() + '|' + a.slice(-2).join()",
            "2,3|1,x,y,z,4,5|4,5",
        ),
        (
            "[1, [2, [3, [4]]]].flat(Infinity).length + [1, 2].flatMap(x => [x, x]).length + [[1], 2].concat([3], 4).length",
            "12",
        ),
        (
            "Array.from({length: 3}, (_, i) => i * 2).join() + Array.of(7).length + new Array(5).length + new Array(5, 6).length",
            "0,2,4152",
        ),
        (
            "[1, 2, 3].find(x => x > 1) + [1, 2, 3].findIndex(x => x > 5) + [1, 2, 3].findLast(x => x < 3) + [5, 6].at(-1)",
            "9",
        ),
        (
            "[3, 1].toSorted().join() + [1, 2].toReversed().join() + [1, 2].with(0, 9).join() + [1, 2, 3].toSpliced(1, 1).join()",
            "1,32,19,21,3",
        ),
        (
            "const a = []; a[5] = 1; a.length + ',' + (3 in a) + a.findIndex(x => x === undefined) + JSON.stringify(a)",
            "6,false0[null,null,null,null,null,1]",
        ),
        ("const a = [1, 2, 3]; a.length = 1; a.length = 3; a.join('-') + a.length", "1--3"),
        ("const a = []; a[4294967290] = 1; a.length + ',' + Object.keys(a)", "4294967291,4294967290"),
        ("new Array(1e9).length", "1000000000"),
        ("new Array(-1)", "!RangeError: Invalid array length"),
        (
            "[1, 2, 3].fill(0, 1).join() + [1, 2, 3, 4].copyWithin(0, 2).join() + [1, 2, 3].reverse().join()",
            "1,0,03,4,3,43,2,1",
        ),
        (
            "[1, 2, 3].some(x => x > 2) + '' + [1, 2].every(x => x > 1) + [, 1].some(x => x === undefined)",
            "truefalsefalse",
        ),
        ("[].reduce((a, b) => a)", "!TypeError: Reduce of empty array with no initial value"),
        (
            "Array.isArray([]) + '' + Array.isArray({length: 0}) + Array.prototype.concat.call(1, 2).length",
            "truefalse2",
        ),
        ("Array.prototype.map.call('abc', x => x + x).join() + Array.prototype.push.call({length: 2}, 5)", "aa,bb,cc3"),
        ("const a = [5, 1, 4]; a.sort(() => { throw 1 })", "!1"),
        ("const a = [1]; a.push(a); String(a)", "1,"),
        ("const words = ['b', 'a', 'C', undefined, 'á']; words.sort().join()", "C,a,b,á,"),
        (
            "let n = 0; const big = Array.from({length: 1000}, (_, i) => (i * 7919) % 1000).sort((a, b) => a - b); big.every((x, i) => x === i)",
            "true",
        ),
        (
            "Object.groupBy([1, 2, 3], x => x % 2 ? 'odd' : 'even').odd.join() + Map.groupBy([1, 2], x => x).size",
            "1,32",
        ),
        ("const a = [1, 2, 3]; let s = 0; for (const x of a) { s += x; if (x == 1) a.push(10) } s", "16"),
        ("const a = Object.defineProperty([1, 2, 3], 1, {get: () => 'g'}); a.join() + a.length", "1,g,33"),
    ]);
}

#[test]
fn strings() {
    check(&[
        (r"'x1F-g'.match(/\p{AHex}+/gu).join()", "1F"),
        ("'Árvíztűrő'.toUpperCase() + 'ŐSZ'.toLowerCase() + 'ß'.toUpperCase()", "ÁRVÍZTŰRŐőszSS"),
        (
            "'abc'.charAt(1) + 'abc'.charCodeAt(1) + 'abc'[2] + 'abc'.at(-1) + '😀'.codePointAt(0) + '😀'.length",
            "b98cc1285122",
        ),
        (
            "'a-b-c'.split('-').join() + 'abc'.split('').length + 'abc'.split().length + 'a1b2'.split(/\\d/).join() + 'a1b'.split(/(\\d)/).join()",
            "a,b,c31a,b,a,1,b",
        ),
        (
            "' x '.trim() + '|' + ' x '.trimStart() + '|' + 'x'.padStart(3, 'ab') + 'x'.padEnd(3) + '|' + 'ab'.repeat(3)",
            "x|x |abxx  |ababab",
        ),
        (
            "'abcabc'.replace('b', 'X') + 'abcabc'.replaceAll('b', '[$&]') + 'abc'.replace(/(a)(b)/, '$2$1') + 'aXbX'.replace(/x/gi, m => m + '!')",
            "aXcabca[b]ca[b]cbacaX!bX!",
        ),
        (
            "'abc'.includes('bc') + '' + 'abc'.startsWith('b', 1) + 'abc'.endsWith('b', 2) + 'abcb'.indexOf('b', 2) + 'abcb'.lastIndexOf('b')",
            "truetruetrue33",
        ),
        ("'abcdef'.slice(-3, -1) + 'abcdef'.substring(4, 1) + 'abcdef'.substr(-2, 1)", "debcde"),
        (
            "'2020-01-02'.match(/(\\d+)-(\\d+)/).slice(1).join() + 'aaa'.match(/a/g).length + 'x'.match(/y/)",
            "2020,013null",
        ),
        ("[...'a1b22'.matchAll(/[a-z](\\d+)/g)].map(m => m[1] + '@' + m.index).join()", "1@0,22@2"),
        ("/(?<y>\\d{4})/.exec('in 1999').groups.y + 'x1999'.replace(/(?<y>\\d+)/, '<$<y>>')", "1999x<1999>"),
        (
            "const r = /a/g; r.test('aa') + '' + r.lastIndex + r.test('aa') + r.test('aa') + r.lastIndex",
            "true1truefalse0",
        ),
        (
            "/[/]\\/(.)/.source + /x/gi.flags + String(new RegExp('a/b', 'm')) + 'abc'.search(/c/)",
            "[/]\\/(.)gi/a\\/b/m2",
        ),
        ("String.raw`a\\n${1}` + ((s, ...v) => s.raw[0] + s.length + v[0])`x\\t${5}y`", "a\\n1x\\t25"),
        (
            "encodeURIComponent('á b&/') + encodeURI('á b&/') + decodeURIComponent('%C3%A1%20') + escape('á') + unescape('%u0151%E1')",
            "%C3%A1%20b%26%2F%C3%A1%20b&/á %E1őá",
        ),
        ("decodeURIComponent('%')", "!URIError: URI malformed"),
        (
            "['b', 'á', 'a', 'C', 'c'].sort((x, y) => x.localeCompare(y)).join() + 'é'.normalize('NFD').length",
            "a,á,b,c,C2",
        ),
        ("'abc' < 'abd' && 'a' < 'b' && 'Z' < 'a'", "true"),
        ("String.fromCharCode(65, 0x151) + String.fromCodePoint(0x1F600) + 'x'.concat(1, null)", "Aő😀x1null"),
        (
            "'camelCaseText'.replace(/([A-Z])/g, (m, c) => '-' + c.toLowerCase()) + 'a.b'.split('.', 1)",
            "camel-case-texta",
        ),
        ("'\\u{41}\\x42\\103' + 'a\\\nb'", "ABCab"),
        ("new RegExp('(')", "!SyntaxError: Invalid regular expression: /(/: unterminated group"),
        ("'aaaa'.replace(/a{2}/g, 'b') + 'x'.replace('x', '$$') + 'abc'.replace('b', '$`$\\'')", "bb$aacc"),
        ("const re = /b/y; re.lastIndex = 1; re.test('ab') + '' + re.test('ab')", "truefalse"),
        (
            "new String('ab').length + typeof new String('a') + typeof String(1) + Object.keys(new String('ab'))",
            "2objectstring0,1",
        ),
        ("'İ'.toLowerCase().length + 'ab'.isWellFormed()", "3"),
    ]);
}

#[test]
fn numbers_and_dates() {
    check(&[
        (
            "[parseInt('42px'), parseInt('0x1f'), parseInt('101', 2), parseInt('z'), parseFloat('3.14abc'), parseFloat('.5e1x'), Number('12a')].join()",
            "42,31,5,NaN,3.14,5,NaN",
        ),
        (
            "(1.005).toFixed(2) + ',' + (1.45).toFixed(1) + ',' + (0.5).toFixed(0) + ',' + (1234.5678).toFixed(2) + ',' + (-1.5).toFixed(0) + ',' + (0).toFixed(2)",
            "1.00,1.4,1,1234.57,-2,0.00",
        ),
        (
            "(123.456).toPrecision(4) + ',' + (0.00001).toPrecision(1) + ',' + (1e21).toPrecision(3) + ',' + (12345).toExponential(2)",
            "123.5,0.00001,1.00e+21,1.23e+4",
        ),
        ("(255).toString(16) + (255).toString(2) + (0.5).toString(2) + (-255).toString(36)", "ff111111110.1-73"),
        (
            "Math.round(2.5) + ',' + Math.round(-2.5) + ',' + Math.round(0.49999999999999994) + ',' + Math.max() + ',' + Math.min(1, '0') + ',' + Math.sign(-3) + ',' + Math.trunc(-4.7) + ',' + Math.hypot(3, 4)",
            "3,-2,0,-Infinity,0,-1,-4,5",
        ),
        (
            "Number.isInteger(5.0) && Number.isSafeInteger(2 ** 53 - 1) && !Number.isSafeInteger(2 ** 53) && isNaN('x') && !Number.isNaN('x')",
            "true",
        ),
        (
            "Math.imul(0xffffffff, 5) + ',' + Math.clz32(1) + ',' + Math.fround(5.5) + ',' + Math.cbrt(27) + ',' + (Math.random() < 1)",
            "-5,31,5.5,3,true",
        ),
        (
            "const d = new Date(Date.UTC(2024, 1, 29, 12, 30, 15, 5)); d.toISOString() + d.getUTCDay() + d.getTime()",
            "2024-02-29T12:30:15.005Z41709209815005",
        ),
        (
            "new Date(2024, 0, 31).getMonth() + new Date('2024-05-01').getDate() + new Date('2024-05-01T10:00:00+02:00').getUTCHours()",
            "9",
        ),
        (
            "const d = new Date(2024, 0, 31); d.setMonth(1); d.getDate() + ',' + d.getMonth() + ',' + new Date(NaN).getTime() + ',' + new Date('x')",
            "2,2,NaN,Invalid Date",
        ),
        (
            "new Date('Wed, 01 May 2024 12:30:00 GMT').getTime() - new Date('May 1, 2024 12:30:00') + Date.parse('2024') / 1e5",
            "17040672",
        ),
        (
            "String(new Date(0)) + '|' + new Date(0).toUTCString() + '|' + JSON.stringify(new Date(0))",
            "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)|Thu, 01 Jan 1970 00:00:00 GMT|\"1970-01-01T00:00:00.000Z\"",
        ),
        (
            "(1234567.891).toLocaleString('en-US') + '|' + (1234567.891).toLocaleString('hu-HU') + '|' + (1234).toLocaleString('hu') + '|' + (5).toLocaleString('hu', {style: 'currency', currency: 'HUF'})",
            "1,234,567.891|1\u{a0}234\u{a0}567,891|1234|5\u{a0}Ft",
        ),
        (
            "const d = new Date(Date.UTC(2024, 4, 1, 9, 5)); d.toLocaleDateString('hu-HU') + '|' + d.toLocaleDateString('hu', {year: 'numeric', month: 'long', day: 'numeric', weekday: 'long'}) + '|' + d.toLocaleString('en-US') + '|' + d.toLocaleTimeString('hu')",
            "2024. 05. 01.|2024. május 1., szerda|5/1/2024, 9:05:00 AM|9:05:00",
        ),
        ("BigInt(10) * 3n + BigInt('0xff') + BigInt.asIntN(8, 255n)", "284"),
        ("BigInt(1.5)", "!RangeError: The number 1.5 cannot be converted to a BigInt because it is not an integer"),
        (
            "[0.1 * 3, 1e21, 1e-7, 123456789012345680000, 5e-324, -1e-7].join()",
            "0.30000000000000004,1e+21,1e-7,123456789012345680000,5e-324,-1e-7",
        ),
        ("0xffffffff | 0", "-1"),
    ]);
}

#[test]
fn binary_data() {
    check(&[
        ("const a = new Uint8Array([1, 2, 300]); a[1] = -1; a.join() + a.length + a.byteLength", "1,255,4433"),
        (
            "const b = new ArrayBuffer(8); new DataView(b).setFloat32(0, 1.5); new Uint8Array(b).slice(0, 4).join() + new DataView(b).getFloat32(0)",
            "63,192,0,01.5",
        ),
        ("const f = Float64Array.from([3, 1, 2]); f.sort(); f.map(x => x * 2).join() + f.subarray(1).length", "2,4,62"),
        (
            "new Uint8ClampedArray([300, -5, 1.5, 2.5]).join() + new Uint16Array(new Uint8Array([1, 2])).join()",
            "255,0,2,21,2",
        ),
        (
            "const a = new Uint8Array(4); a.set([1, 2], 2); a.reverse().join() + a.indexOf(1) + a[9] + (9 in a) + Object.prototype.toString.call(a)",
            "2,1,0,01undefinedfalse[object Uint8Array]",
        ),
        ("new BigInt64Array([5n, -1n]).join() + new Int32Array(2).fill(7).reduce((a, b) => a + b)", "5,-114"),
        ("[...new Uint8Array([1, 2])].length + ArrayBuffer.isView(new Uint8Array) + Uint8Array.BYTES_PER_ELEMENT", "4"),
        ("new Uint32Array(new ArrayBuffer(5))", "!RangeError: byte length should be a multiple of 4"),
    ]);
}

#[test]
fn eval_and_old_habits() {
    check(&[
        ("function f() { var a = 1; eval('var b = a + 1; a = 5'); return a + ',' + b } f()", "5,2"),
        ("function f() { 'use strict'; eval('var b = 1'); return typeof b } f()", "undefined"),
        ("function f(a = eval('var x = 2; x'), b = x) { return a + b } f()", "4"),
        ("function f() { let a = 1; { let a = 2; return eval('() => a++')() + eval('a') } } f()", "5"),
        ("(0, eval)('var made = 3'); delete globalThis.made + ',' + typeof made", "true,undefined"),
        ("class A { #x = 4; get(s) { return eval(s) } } new A().get('this.#x')", "4"),
        ("typeof f + (() => { { function f() {} } return typeof f })() + typeof f", "undefinedfunctionundefined"),
        ("{ function g() { return 1 } } g()", "1"),
        (
            "function f(a, b) { arguments[0] = 7; b = 8; return [a, arguments[1], arguments.length].join() } f(1, 2)",
            "7,8,2",
        ),
        ("function f(a) { a = 2; delete arguments[0]; a = 3; return arguments[0] } f(1)", "undefined"),
        ("function f(a) { 'use strict'; a = 2; return arguments[0] } f(1)", "1"),
        ("var o = {x: 1}; with (o) { x = (delete o.x, 2) } o.x + ',' + typeof x", "2,undefined"),
        ("var o = {m() { return this === o }}; with (o) { m() }", "true"),
        ("try { (function () { 'use strict'; missing = 1 })() } catch (e) { e.name }", "ReferenceError"),
        ("try { f() = 1; function f() {} } catch (e) { e.name }", "ReferenceError"),
        ("eval('1; do { 2; break } while (0)')", "2"),
        ("eval('1; if (0) 2')", "undefined"),
        (
            "function* g() { try { [{}[yield]] = i } finally { log.push('f') } } var log = [], i = {[Symbol.iterator]: () => ({return() { log.push('r'); return {} }})}; var x = g(); x.next(); x.return(3).value + log.join()",
            "3r,f",
        ),
        (
            "var log = [], o = {get [(log.push('k'), 'a')]() { log.push('g'); return 1 }}; ({[(log.push('n'), 'a')]: (log.push('t'), o).b} = o); log.join() + o.b",
            "k,n,t,g1",
        ),
        ("new Function('a', 'b', 'return a * b')(3, 4)", "12"),
        ("try { new Function('/*', '*/){') } catch (e) { e.name }", "SyntaxError"),
        ("(function f(a) {}).toString() + new Function('x', 'y')", "function f(a) {}function anonymous(x\n) {\ny\n}"),
    ]);
}

#[test]
fn giving_things_back() {
    check(&[
        (
            "var log = []; const r = n => ({[Symbol.dispose]() { log.push(n) }}); { using a = r(1), b = r(2), c = null; log.push(0) } log.join()",
            "0,2,1",
        ),
        (
            "var log = []; const r = n => ({[Symbol.dispose]() { log.push(n) }}); function f() { using a = r(1); return log.push('b') } f() + log.join()",
            "1b,1",
        ),
        (
            "var log = []; const r = n => ({[Symbol.dispose]() { log.push(n) }}); for (using x of [r(1), r(2)]) { if (log.length) break; log.push('b') } log.join()",
            "b,1,2",
        ),
        (
            "const r = n => ({[Symbol.dispose]() { throw n }}); try { using a = r(1), b = r(2); throw 3 } catch (e) { [e.name, e.error, e.suppressed.error, e.suppressed.suppressed].join() }",
            "SuppressedError,1,2,3",
        ),
        ("try { using a = {} } catch (e) { e.name }", "TypeError"),
        ("var using = 1, of = [5]; for (using of of) ; using", "5"),
        (
            "var log = [], out; const r = n => ({async [Symbol.asyncDispose]() { await 0; log.push(n) }}); (async () => { { await using a = r(1), b = {[Symbol.dispose]() { log.push(2) }}; log.push(0) } out = log.join() })()",
            "0,2,1",
        ),
        (
            "var log = [], s = new DisposableStack(); s.defer(() => log.push('d')); s.adopt(4, v => log.push(v)); var t = s.move(); t.dispose(); s.disposed + ',' + t.disposed + log.join()",
            "true,true4,d",
        ),
        (
            "var out, s = new AsyncDisposableStack(); s.defer(async () => { throw 1 }); s.defer(() => { throw 2 }); s.disposeAsync().catch(e => out = e.error + ',' + e.suppressed)",
            "1,2",
        ),
    ]);
}

/// Machine code hands over results in a place that belongs to nobody.
#[test]
fn engines_that_end() {
    for _ in 0..20 {
        assert_eq!(
            run("function f() { return 'constant text' } for (var i = 0; i < 5000; i++) f(); f()"),
            "constant text"
        );
    }
}

#[test]
fn details_of_the_library() {
    check(&[
        ("function f() { return globalThis.later } [f(), f(), globalThis.later = 4, f()].join()", ",,4,4"),
        (
            "var a = [1, , 3]; Array.prototype[1] = 2; var s = a.map(x => x).join(); delete Array.prototype[1]; s",
            "1,2,3",
        ),
        (
            "var a = [1, 2]; Object.defineProperty(a, 'length', {writable: false}); try { a.push(3) } catch (e) { e.name + a.length }",
            "TypeError2",
        ),
        ("var a = Object.defineProperty([1, 2, 3], 1, {configurable: false}); a.length = 0; a.length", "2"),
        (
            "var b = new ArrayBuffer(4, {maxByteLength: 8}), v = new Uint8Array(b), w = new Uint8Array(b, 0, 4); var s = [v.length]; b.resize(8); s.push(v.length, w.length); b.resize(2); s.push(v.length, w.length); s.join()",
            "4,8,4,2,0",
        ),
        (
            "function f(v) { var n = 0; for (var i = 0; i < v.length; i++) n += v[i]; return n } var v = new Uint8Array([1, 2, 3]); for (var i = 0; i < 3000; i++) f(v); var b = v.buffer.transfer(); f(v) + ',' + v.length + ',' + b.byteLength",
            "0,0,3",
        ),
        (
            "var v = new Int32Array(new SharedArrayBuffer(8)); Atomics.add(v, 1, 5); Atomics.sub(v, 1, 2) + Atomics.load(v, 1) + Atomics.wait(v, 0, 1)",
            "8not-equal",
        ),
        ("new Uint8Array([255, 0, 16]).toHex() + Uint8Array.fromBase64('aGk=').join()", "ff0010104,105"),
        ("new Float16Array([1.1, 65520, 1e-8]).join()", "1.099609375,Infinity,0"),
        (
            "Iterator.from([1, 2, 3, 4]).filter(x => x % 2).map(x => x * 2).toArray().join() + [...Iterator.zip([[1, 2], 'ab'.split('')])].join('|')",
            "2,61,a|2,b",
        ),
        (
            "function* g() { yield 1; yield 2 } g().flatMap(x => [x, x]).take(3).toArray().join() + [...Iterator.concat([1], [2])]",
            "1,1,21,2",
        ),
        ("[...new Set([1, 2, 3]).intersection(new Set([3, 2]))].join() + new Map([[1, 2]]).getOrInsert(3, 4)", "3,24"),
        (
            "JSON.parse('[1.0, {\"a\": -0}]', function (k, v, c) { return c.source ?? v }).flat().map(x => x.a ?? x).join()",
            "1.0,-0",
        ),
        ("JSON.stringify({a: JSON.rawJSON('1e1000')})", "{\"a\":1e1000}"),
        (
            "Math.sumPrecise([1e20, 0.1, -1e20]) + ',' + (2.5).toExponential(0) + ',' + Error.isError(new TypeError)",
            "0.1,3e+0,true",
        ),
        ("var p = new Proxy(Object.freeze({a: 1}), {get: () => 2}); try { p.a } catch (e) { e.name }", "TypeError"),
        (
            "var out; Array.fromAsync((async function* () { yield 1; yield 2 })(), x => x * 2).then(a => out = a.join())",
            "2,4",
        ),
        (
            "var w = new WeakMap, s = Symbol(); w.set(s, 5); w.get(s) + String(new WeakRef(s).deref() === s) + s.description",
            "5trueundefined",
        ),
        ("'a\"b'.link('x\"y')", "<a href=\"x&quot;y\">a\"b</a>"),
        ("/(?:(?=(abc)))?a/.exec('abc')[1] + ''", "undefined"),
    ]);
}

#[test]
fn garbage_is_collected() {
    check(&[
        (
            "let keep = []; for (let i = 0; i < 300000; i++) { const o = {i, s: 'x' + i, f: () => o}; if (i % 1000 == 0) keep.push(o) } keep.length + keep[299].f().s",
            "300x299000",
        ),
        (
            "const m = new WeakMap; let live = {}; m.set(live, 'l'); for (let i = 0; i < 100000; i++) m.set({}, [i]); m.get(live)",
            "l",
        ),
        ("let s = ''; for (let i = 0; i < 200000; i++) s += i % 10; s.length + s.slice(-3)", "200000789"),
        (
            "const a = Array.from({length: 50000}, (_, i) => ({v: 50000 - i})); a.sort((x, y) => ({d: x.v - y.v}).d); a.map(x => ({w: x.v})).filter(x => x.w < 4).map(x => x.w).join()",
            "1,2,3",
        ),
        (
            "function* g() { for (let i = 0; i < 100000; i++) yield {i} } let n = 0; for (const {i} of g()) n += i; n",
            "4999950000",
        ),
        (
            "const o = {}; for (let i = 0; i < 100000; i++) { o['k' + i] = i; delete o['k' + (i - 10)] } Object.keys(o).length",
            "10",
        ),
    ]);
}

/// Lists taken apart and objects made at once. The answers are those of
/// another engine.
#[test]
fn taking_lists_apart() {
    check(&[
        (
            "var r = []; for (var i = 0; i < 60; i++) { let a = 1, b = 2, c = 3; [a, b] = [b, a]; [a, b, c] = [c, a, b]; var l = [1, 2, 3]; var j = 0, k = 2; [l[j], l[k]] = [l[k], l[j]]; [j, l[j]] = [1, 'x']; r = [a, b, c, l, j] } r.join('|')",
            "3|2|1|3,x,1|1",
        ),
        (
            "var r; for (var i = 0; i < 60; i++) { const [a, b = 5, , c = 'z', d] = [1, undefined, 3, , 4]; const [e, f] = 'hé'; const [g] = []; const [h, k] = new Map([[1, 2], [3, 4]]); r = [a, b, c, d, e, f, g, h, k].join() } r",
            "1,5,z,4,h,é,,1,2,3,4",
        ),
        (
            "var r = []; for (var i = 0; i < 60; i++) { r = []; let o = { set p(v) { r.push('p' + v) }, set q(v) { r.push('q' + v); throw 1 } }; try { [o.p, o.q, o.p] = [1, 2, 3] } catch (e) { r.push(e) } let x = 0; try { [x, y] = [7, 8]; const y = 1 } catch (e) { r.push(e.name, x) } } r.join()",
            "p1,q2,1,ReferenceError,7",
        ),
        (
            "var log = []; function* g() { try { yield 1; yield 2; yield 3 } finally { log.push('end') } } for (var i = 0; i < 60; i++) { log = []; let [a, b] = g(); let c, d; [c, d] = g(); [c] = g(); log.push(a, b, c, d) } log.join()",
            "end,end,end,1,2,1,2",
        ),
        (
            "var log = [], it = { [Symbol.iterator]() { let n = 0; return { next() { log.push('n' + n); return { value: n++, done: n > 2 } }, return() { log.push('r'); return {} } } } }; for (var i = 0; i < 60; i++) { log = []; let [a] = it; let [b, c, d] = it; log.push(a, b, c, d) } log.join()",
            "n0,r,n0,n1,n2,0,0,1,",
        ),
        (
            "var r = []; for (var i = 0; i < 60; i++) { r = []; for (const v of [null, undefined, 5, {}]) try { const [a] = v; r.push(a) } catch (e) { r.push(e.name) } } r.join()",
            "TypeError,TypeError,TypeError,TypeError",
        ),
        (
            "class L extends Array { *[Symbol.iterator]() { yield 'own' } } var r; for (var i = 0; i < 60; i++) { let [a, b] = L.of(1, 2); let l = [1, 2]; l[Symbol.iterator] = function* () { yield 9 }; let [c, d] = l; let [e] = new Proxy([4], {}); let s = [1]; s[5] = 2; let [f, g] = s; r = [a, b, c, d, e, f, g].join() } r",
            "own,,9,,4,1,",
        ),
        (
            "var old = Array.prototype[Symbol.iterator], r = []; function f() { let [a, b] = [1, 2]; let l = [3, 4]; let [c, d] = l; [a, b] = [b, a]; return [a, b, c, d].join() } for (var i = 0; i < 60; i++) f(); r.push(f()); Array.prototype[Symbol.iterator] = function* () { yield 'x' }; r.push(f()); Array.prototype[Symbol.iterator] = old; r.push(f()); var P = Object.getPrototypeOf([][Symbol.iterator]()), n = P.next; P.next = function () { var s = n.call(this); if (!s.done) s.value += 10; return s }; r.push(f()); P.next = n; r.push(f()); r.join('|')",
            "2,1,3,4|x,,x,|2,1,3,4|22,21,13,14|2,1,3,4",
        ),
        (
            "var n = 0; Object.defineProperty(globalThis, 'gl', { set(v) { n += v }, get() { return 'g' }, configurable: true }); var r; for (var i = 0; i < 60; i++) { [gl, gl] = [1, 2]; [gl] = [3]; var [q, q] = [1, 2]; function f([a, b], { c, d: [e] }) { return a + b + c + e } r = f([1, 2], { c: 3, d: [4] }) + q } n + ',' + r",
            "360,12",
        ),
        (
            "var r; for (var i = 0; i < 60; i++) { var o = { a: 1, b: i, a: 3, c: { d: [i] }, f() { return 1 } }, p = { x: 1, x: 2, 1: 'n', 'y z': 3 }, q = { __proto__: { h: 5 }, k: 1 }, a = 7, s = { a, o, u: undefined, fn: function () {}, ar: () => 1, k: class {} }; r = [JSON.stringify(o), JSON.stringify(p), q.h, Object.keys(s).join(), s.fn.name, s.ar.name, s.k.name] } r.join('|')",
            "{\"a\":3,\"b\":59,\"c\":{\"d\":[59]}}|{\"1\":\"n\",\"x\":2,\"y z\":3}|5|a,o,u,fn,ar,k|fn|ar|k",
        ),
        (
            "var r = []; for (var i = 0; i < 60; i++) { let o = { a: i, b: 2 }; o.c = 3; delete o.a; Object.freeze(o); let e = { a: 1 }; Object.defineProperty(e, 'a', { enumerable: false }); r = [JSON.stringify(o), JSON.stringify(e), Object.isFrozen({ a: 1 }), JSON.stringify({ ...o, z: 1 })] } r.join('|')",
            "{\"b\":2,\"c\":3}|{}|false|{\"b\":2,\"c\":3,\"z\":1}",
        ),
    ]);
}

/// Built-in functions that call back, and iterators that take short cuts.
#[test]
fn calling_back() {
    check(&[
        (
            "var r = []; for (var i = 0; i < 60; i++) { r = []; try { [1, 2, 3].forEach((x, k) => { if (x == 2) throw k; r.push(x) }) } catch (e) { r.push('e' + e) } r.push([1, 2, 3].map(function (x) { return this.m * x }, { m: 3 }).join('')); r.push([3, 1, 2].sort((a, b) => { if (a == 9) throw 1; return a - b }).join('')) } r.join()",
            "1,e1,369,123",
        ),
        (
            "var log; for (var i = 0; i < 60; i++) { log = []; var a = [1, 2, 3, 4]; a.forEach((x, k, l) => { log.push(x); if (k == 1) l.length = 3; if (k == 0) l.push(9) }); var s = [1, , 3]; s.forEach(x => log.push(x)); log.push(s.map(x => x * 2).length, 1 in s.map(x => x)) } log.join()",
            "1,2,3,1,3,3,false",
        ),
        (
            "var r; for (var i = 0; i < 60; i++) { r = [[1, 2], [3]].map(x => x.map(y => [y].map(z => z + 1)[0]).reduce((a, b) => a + b)).join() + [5, 6].find(x => x > 5) + [5, 6].findIndex(x => x > 9) + [1, 2].some(x => { try { throw x } catch (e) { return e == 2 } }) + [1, 2].every((...l) => l.length == 3) } r",
            "5,46-1truetrue",
        ),
        (
            "var o = { get 1() { return [7].map(x => x * 2)[0] }, length: 3, 0: 1, 2: 3 }, r; for (var i = 0; i < 60; i++) r = Array.prototype.map.call(o, x => x + 1).join() + Array.prototype.reduce.call(o, (a, b) => a + b); r",
            "2,15,418",
        ),
        (
            "function* g() { yield* [1, 2].map(x => x * 3) } async function h() { return 1 } class K { constructor() { this.l = [1, 2].map(x => [x, new.target === K]) } } var r; for (var i = 0; i < 60; i++) r = [...g()].join() + new K().l.join() + [1].map(h).length + [4].map(g)[0].next().value; r",
            "3,61,true,2,true13",
        ),
        (
            "function deep(n) { return n ? [n].map(x => deep(x - 1))[0] + 1 : 0 } var r; for (var i = 0; i < 20; i++) r = deep(100); function bad() { return [1].map(bad) } try { bad() } catch (e) { r += e.name } r",
            "100RangeError",
        ),
        (
            "var r = []; for (var i = 0; i < 60; i++) { var m = [...'a1b22'.matchAll(/([a-z])(\\d+)/g)]; var it = 'xx'.matchAll(/x/g); r = [m.map(x => x[0] + x.index + x.length + Object.keys(x)).join(), it.next().value.index, it.next().done, it.next().done, [...'ab'.matchAll(/(?:)/g)].length, JSON.stringify([...'a1'.matchAll(/(?<q>\\d)/g)][0].groups)] } r.join('|')",
            "a1030,1,2,index,input,groups,b22230,1,2,index,input,groups|0|false|true|3|{\"q\":\"1\"}",
        ),
        (
            "var r = []; for (var i = 0; i < 60; i++) { var x = /a/g; r = [x.test('aa'), x.lastIndex, x.test('aa'), x.lastIndex, x.test('aa'), x.lastIndex]; x.lastIndex = '1'; r.push(x.exec('aa').index); x.lastIndex = -5; r.push(x.exec('ba').index); var f = Object.freeze(/a/g); try { f.exec('a') } catch (e) { r.push(e.name) } var n = 0, y = /a/; y.lastIndex = { valueOf() { n++; return 0 } }; y.exec('a'); r.push(n) } r.join()",
            "true,1,true,2,false,0,1,1,TypeError,1",
        ),
        (
            "function* f() { try { var a = yield 1; var b = yield a + 1; return a + b } finally { yield 'f' } } var r; for (var i = 0; i < 60; i++) { var g = f(), h = f(); r = [g.next().value, g.next(5).value, h.next().value, g.next(6).value, g.next().value, h.return(9).value, h.next().value, h.next().done].join() } r",
            "1,6,1,f,11,f,9,true",
        ),
        (
            "var t = 'x', r = 0; for (var i = 0; i < 300; i++) { var u = i % 100 < 90 ? 'abc' : [1, 2]; r += u.length; if (i % 50 == 0) t += 'y'; r += t.length } r",
            "2220",
        ),
    ]);
}

/// New things that only old ones know, in every way there is to tell them.
#[test]
fn old_objects_know_new_ones() {
    let (rounds, churn) =
        if std::env::var_os("FASTSHARK_GC_ALWAYS").is_some() { ("60", "500") } else { ("3000", "20000") };
    let src = include_str!("generations.js").replace("ROUNDS", rounds).replace("CHURN", churn);
    check(&[(&src, "0 wrong")]);
}

#[test]
fn endless_scripts_stop() {
    let mut vm = Vm::new();
    vm.limits.time = std::time::Duration::from_millis(200);
    let all = [
        "for (;;);",
        "for (;;) try { for (;;); } catch {}",
        "(function f() { try { f() } finally { f() } })()",
        "new Array(4e9).fill(0)",
        "Array.prototype.indexOf.call({ length: 2 ** 53 - 1 }, 1)",
    ];
    for src in all {
        let r = vm.enter(|vm| vm.run_script("test", src));
        assert!(r.is_err(), "{src}");
    }
    assert!(vm.enter(|vm| vm.run_script("test", "1 + 1")).is_ok());
}

/// Broken sources must give errors, never a crash. Those that still work run
/// for a moment, too.
#[test]
fn damaged_sources() {
    // As much stack as the browser gives.
    let thread = std::thread::Builder::new().stack_size(64 << 20).spawn(damage).expect("thread");
    thread.join().expect("no crash");
}

fn damage() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/scripts/");
    let read = |n: &str| std::fs::read_to_string(format!("{folder}{n}.js")).expect("source");
    let own = include_str!("language.rs");
    let mut pieces: Vec<String> = own.split('"').filter(|p| p.len() > 12).map(str::to_string).collect();
    pieces
        .extend(["dom", "events", "web"].iter().flat_map(|n| read(n).lines().map(str::to_string).collect::<Vec<_>>()));
    let mut seed = std::env::var("SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1u64);
    let rounds = std::env::var("ROUNDS").ok().and_then(|s| s.parse().ok()).unwrap_or(4000);
    let mut random = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) as usize % n.max(1)
    };
    let tokens = [
        "(", ")", "{", "}", "[", "]", "`", "${", "/", "=>", "...", "async ", "await ", "yield ", "class ", "#x", "?.",
        "??=", "'", "\\u{", "0x", "1n", "**", "in ", "of ", "let ", "static ", "super", "get ", "/(?<=a", "/u",
        "\u{2028}", "😀", ";", ",",
    ];
    let mut vm = Vm::new();
    vm.limits.time = std::time::Duration::from_millis(30);
    for i in 0..rounds {
        let mut s: Vec<char> = pieces[random(pieces.len())].chars().collect();
        for _ in 0..=random(4) {
            let at = random(s.len() + 1);
            match random(4) {
                0 => drop(s.drain(at..(at + random(9)).min(s.len()))),
                1 => drop(s.splice(at..at, tokens[random(tokens.len())].chars())),
                2 => s.truncate(at),
                _ => {
                    let other: Vec<char> = pieces[random(pieces.len())].chars().collect();
                    let from = random(other.len());
                    s.splice(at..at, other[from..(from + random(20)).min(other.len())].iter().copied());
                }
            }
        }
        let text: String = s.into_iter().collect();
        if i % 500 == 0 {
            vm = Vm::new();
            vm.limits.time = std::time::Duration::from_millis(30);
        }
        if let Ok(p) = std::env::var("JS_TRACE") {
            let _ = std::fs::write(p, &text);
        }
        let _ = vm.enter(|vm| vm.run_script("damaged", &text));
        let _ = vm.enter(|vm| {
            let v = Value::str(&text);
            vm.set_global_value("damaged", v);
            vm.run_script("regex", "try { new RegExp(damaged, 'u').test(damaged) } catch {} try { new RegExp(damaged).test(damaged) } catch {}")
        });
    }
}

#[test]
fn dates_of_temporal() {
    check(&[
        ("Temporal.PlainDate.from('2026-12-25').add({months: 2, days: 4}).toString()", "2027-03-01"),
        ("Temporal.PlainDate.from('2024-02-29').add({years: 1}).toString()", "2025-02-28"),
        (
            "Temporal.ZonedDateTime.from('2026-03-29T01:30[Europe/Budapest]').add({hours: 1}).toString()",
            "2026-03-29T03:30:00+02:00[Europe/Budapest]",
        ),
        ("Temporal.PlainDate.from('2026-01-01').until('2026-12-25', {largestUnit: 'month'}).toString()", "P11M24D"),
        ("Temporal.Duration.from('PT90M').round({largestUnit: 'hour'}).toString()", "PT1H30M"),
        ("[Temporal.PlainTime.from('1200'), Temporal.PlainTime.from('T1212')].join()", "12:00:00,12:12:00"),
        ("new Date(0).toTemporalInstant().toString()", "1970-01-01T00:00:00Z"),
        ("try { Temporal.PlainDate.from('2026-02-30') } catch (e) { e.name }", "RangeError"),
        ("try { +Temporal.Now.instant() } catch (e) { e.name }", "TypeError"),
    ]);
}

#[test]
fn hostile_temporal() {
    let long = "9".repeat(400);
    let texts = [
        "",
        "P",
        "-",
        "[",
        "]",
        "[[",
        "T",
        "TT",
        "2026-",
        "+000000-01-01",
        "-000000-01-01",
        "2026-01-01[",
        "2026-01-01[!u-ca=",
        "2026-01-01[u-ca=hebrew][u-ca=x]",
        "áé-őű",
        "\u{1F600}",
        "PT0.0000000001S",
        "+275760-09-13T00:00Z",
        "-271821-04-20T00:00Z",
        "+999999-12-31",
        &long,
    ];
    let mut vm = Vm::new();
    for t in texts {
        for class in [
            "Duration",
            "Instant",
            "PlainDate",
            "PlainTime",
            "PlainDateTime",
            "PlainYearMonth",
            "PlainMonthDay",
            "ZonedDateTime",
        ] {
            // No matter what comes out, nothing may break.
            let source = format!("Temporal.{class}.from({t:?}.replace(/\\\\u/g, ''))");
            let _ = vm.enter(|vm| vm.run_script("t", &source).map(drop));
        }
    }
    let source = "
        const wild = [0, -1, 1e300, NaN, 275760, -271821, 2 ** 53, 'x', null, {}];
        for (const y of wild) for (const m of wild) for (const c of ['iso8601', 'hebrew', 'chinese', 'islamic-civil', 'japanese']) {
            try { Temporal.PlainDate.from({year: y, month: m, day: 1, calendar: c}).add({months: 1e6}) } catch {}
            try { new Temporal.PlainDate(y, m, 1, c).with({day: 40}).toString() } catch {}
            try { Temporal.Duration.from({years: y, hours: m}).total({unit: 'day', relativeTo: '2026-01-01'}) } catch {}
        }
        'done'";
    let v = vm.enter(|vm| vm.run_script("t", source).map(|v| vm.display(&v)).map_err(|e| vm.display(&e)));
    assert_eq!(v.as_deref(), Ok("done"));
}

#[test]
fn worlds_of_their_own() {
    let mut vm = Vm::new();
    let realm = vm.enter(|vm| vm.new_realm());
    vm.enter(|vm| {
        let global = vm.in_realm(realm, |vm| vm.global);
        vm.set_global_value("other", Value::Obj(global));
    });
    let mut run = |source: &str| {
        vm.enter(|vm| vm.run_script("t", source).map(|v| vm.display(&v)).map_err(|e| vm.display(&e))).unwrap()
    };
    assert_eq!(run("[other.Array === Array, other.eval('[]') instanceof Array].join()"), "false,false");
    assert_eq!(run("Array.isArray(other.eval('[1]'))"), "true");
    assert_eq!(run("other.eval('var mine = 5; mine') + typeof mine"), "5undefined");
    assert_eq!(
        run("try { other.eval('null.x') } catch (e) { [e instanceof TypeError, e instanceof other.TypeError].join() }"),
        "false,true"
    );
    // Many times, so that machine code calls across as well.
    assert_eq!(
        run("var f = other.eval('(function(a) { return [a, typeof f, this === globalThis] })');
            function g() { let l; for (let i = 0; i < 3000; i++) l = f(i); return l }
            var l = g(); l.join() + (l instanceof other.Array)"),
        "2999,undefined,truetrue"
    );
    assert_eq!(
        run("[...other.eval('(function*() { yield* [1, 2] })')()].join() + [1].concat(other.eval('[2]'))"),
        "1,21,2"
    );
    assert_eq!(
        run("class A extends other.Array {} var a = new A(); a.push(3); (a instanceof A) + ',' + a.length"),
        "true,1"
    );
}

#[test]
fn calls_at_the_end() {
    check(&[
        ("'use strict'; function f(n, s) { return n ? f(n - 1, s + 1) : s } f(300000, 0)", "300000"),
        (
            "'use strict'; const even = n => n === 0 || odd(n - 1), odd = n => n !== 0 && even(n - 1); even(200001)",
            "false",
        ),
        // Without the promise of strict code it ends, as everywhere.
        ("function f(n) { return n ? f(n - 1) : 'no' } try { f(1e6) } catch (e) { e.name }", "RangeError"),
        ("'use strict'; function f(n) { return 1 + f(n) } try { f(1) } catch (e) { e.name }", "RangeError"),
        // What the callers still have to do is done.
        (
            "'use strict'; let c = 0; function f(n) { try { if (n) return f(n - 1); return 1 } finally { c++ } } f(500) + c",
            "502",
        ),
    ]);
}

#[test]
fn temporal_comes_late() {
    // Whoever looks first finds it as if it had always been there.
    assert_eq!(run("Object.getOwnPropertyNames(Temporal).length"), "9");
    assert_eq!(run("'PlainDate' in Temporal && !('x' in Temporal) && 'Temporal' in globalThis"), "true");
    assert_eq!(run("new Date(5).toTemporalInstant().epochMilliseconds"), "5");
    assert_eq!(run("Temporal.x = 1; [Temporal.x, typeof Temporal.Now].join()"), "1,object");
    assert_eq!(
        run("function f(o) { return o.Now } for (var i = 0; i < 3000; i++) f({}); typeof f(Temporal)"),
        "object"
    );
    assert_eq!(run("Object.freeze(Temporal); typeof Temporal.Instant.from"), "function");
}

/// Runs a program in the world in use.
fn run_there(vm: &mut Vm, src: &str) -> Value {
    vm.enter(|vm| vm.run_script("test", src)).expect("runs")
}

#[test]
fn worlds_end_with_their_last_object() {
    static THING: fastshark_js::object::HostClass =
        fastshark_js::object::HostClass { name: "Thing", get: None, set: None, delete: None, keys: None, list: None };
    let mut vm = Vm::new();
    let old = vm.global;
    // Somebody holds the window of a frame, which then gets another page.
    let (first, second) = (vm.new_realm(), vm.new_realm());
    let window = vm.global_of(first).expect("global");
    let key = vm.heap.key("w");
    vm.heap.put(old, key, Value::Obj(window), Flags::ALL);
    let of_first = vm.in_realm(first, |vm| {
        vm.host = Some(Box::new(first));
        run_there(vm, "var a = 1; (function () { return a })")
    });
    let held = vm.hold(of_first.clone());
    vm.in_realm(second, |vm| run_there(vm, "var a = 2"));
    vm.move_into(second, window);
    assert_eq!(vm.global_of(second), Some(window));
    assert_ne!(vm.global_of(first), Some(window));
    let seen = run_there(&mut vm, "w.a");
    assert_eq!(vm.display(&seen), "2");
    // What was made before still finds its own.
    let seen = vm.call(&of_first, Value::Undefined, &[]).expect("runs");
    assert_eq!(vm.display(&seen), "1");
    vm.close_realm(first);
    vm.collect(&[]);
    assert!(vm.host_of(first).is_some());
    vm.release(held);
    vm.enter(|_| ());
    vm.collect(&[]);
    assert!(vm.host_of(first).is_none());
    // An object of the program keeps its world as well.
    let third = vm.new_realm();
    assert_eq!(third, first);
    let thing = vm.in_realm(third, |vm| {
        vm.host = Some(Box::new(third));
        vm.alloc(None, Kind::Host(&THING, u64::from(third) << 32 | 5))
    });
    let held = vm.hold(Value::Obj(thing));
    vm.close_realm(third);
    vm.collect(&[]);
    assert!(vm.host_of(third).is_some());
    assert_eq!(vm.at_home(thing, |vm| vm.realm()), third);
    vm.release(held);
    vm.enter(|_| ());
    vm.collect(&[]);
    assert!(vm.host_of(third).is_none());
    let seen = run_there(&mut vm, "w.a + 1");
    assert_eq!(vm.display(&seen), "3");
}

/// What was found in prototypes is remembered. Whatever makes it wrong has to
/// be noticed, and in loops also by machine code.
#[test]
fn inherited_properties_that_change() {
    let out = run(r#"
        const log = [];
        function look(o) { let n = 0; for (let i = 0; i < 9000; i++) n = o.what; return n; }
        class A {} class B extends A {} class C extends B {}
        const c = new C();
        log.push(look(c)); A.prototype.what = 1; log.push(look(c)); B.prototype.what = 2; log.push(look(c));
        c.what = 3; log.push(look(c)); delete c.what; log.push(look(c)); delete B.prototype.what; log.push(look(c));
        Object.setPrototypeOf(B.prototype, { what: 4 }); log.push(look(c));
        Object.defineProperty(C.prototype, 'what', { get() { return 5; }, configurable: true }); log.push(look(c));
        Object.setPrototypeOf(C.prototype, null); delete C.prototype.what; log.push(look(c));
        Object.prototype.what = 6; log.push(look({})); delete Object.prototype.what; log.push(look({}));
        // A setter that turns up above objects which got the property as a new one.
        class S {} let set = 0;
        const make = () => { const s = new S(); s.late = 1; return Object.hasOwn(s, 'late'); };
        for (let i = 0; i < 9000; i++) make();
        log.push(make()); Object.defineProperty(S.prototype, 'late', { set() { set++; } }); log.push(make(), set);
        // A variable that comes later, and one that hides an inherited one.
        const known = () => typeof later; log.push(known()); globalThis.later = 1; log.push(known());
        const own = () => { try { return toString.call([]); } catch (e) { return e.name; } };
        log.push(own()); globalThis.toString = { call: () => 'mine' }; log.push(own());
        // Methods with names that were already asked for in vain, between those that were not.
        class M {} const m = new M(); const asks = () => [m.a, m.b, m.z && 1].join();
        for (let i = 0; i < 300; i++) { asks(); M.prototype['x' + i] = i; }
        M.prototype.b = 2; log.push(asks()); M.prototype.z = () => 1; log.push(asks(), m.x299);
        const at = new M(), third = () => at[3];
        log.push(third()); M.prototype[3] = 'three'; log.push(third());
        log.join('|')
    "#);
    assert_eq!(out, "|1|2|3|2|1|4|5||6||true|false|1|undefined|number|[object Array]|mine|,2,|,2,1|299||three");
}

#[test]
fn many_cases() {
    check(&[
        (
            "function f(x) { switch (x) { case 1: return 'a'; case 2: case 3: return 'b'; default: return 'z'; case -4: return 'c';
             case 1e10: return 'd'; case 1.5: return 'e'; case 'x': return 'f'; case 'é': return 'g'; case 0: return 'h'; case 1: return 'never' } }
             [1, 2, 3, -4, 1e10, 1.5, 'x', 'é', 0, -0, NaN, '1', undefined, null, {}, 4, 2 ** 40, 1n, true].map(f).join('')",
            "abbcdefghhzzzzzzzzz",
        ),
        (
            "function f(x) { let s = ''; switch (x) { case 10: s += 1; case 11: s += 2; break; case 12: s += 3; default: s += 4; case 13: s += 5 } return s }
             [10, 11, 12, 13, 14, '10'].map(f).join()",
            "12,2,345,5,45,45",
        ),
        // Far apart, and nothing to fall back on.
        (
            "function f(x) { switch (x) { case 5103: return 1; case 5737: return 2; case 4201: return 3; case 9e8: return 4; case 2147483647: return 5; case -2147483648: return 6 } }
             [5103, 5737, 4201, 9e8, 2147483647, -2147483648, 5104, -1].map(f).join()",
            "1,2,3,4,5,6,,",
        ),
        // The cases have variables of their own, and `break` and `continue` mean different things.
        (
            "let out = []; for (let i = 0; i < 6; i++) { switch (i % 5) { case 0: let a = i; out.push(() => a); break; case 1: continue; case 2: { let a = 'in'; out.push(() => a) } case 3: out.push(() => 'x'); break; case 4: out.push(() => i) } out.push(() => '-') } out.map(f => f()).join('')",
            "0-inx-x-4-5-",
        ),
        ("try { (x => { switch (x) { case 1: y; let y; case 2: case 3: case 4: } })(1) } catch (e) { e.name }", "ReferenceError"),
        // Some that have to be worked out in between, in the order they are written.
        (
            "let log = ''; const t = (v, n) => (log += n, v); function f(x, o) { switch (x) { case 1: return 'a'; case 2: return 'b'; case 3: return 'c'; case t(4 + o, 'p'): return 'd';
             default: return 'z'; case 5: return 'e'; case 6: return 'f'; case 7: return 'g'; case t(8, 'q'): return 'h'; case 9: return 'i' } }
             [1, 3, 4, 5, 6, 7, 8, 9, 10].map(x => f(x, 0)).join('') + log + f(5, 1) + f(3, -1)",
            "acdefghizpppppqpqpqdc",
        ),
        // Machine code has to do the same with whatever comes.
        (
            "function f(x) { switch (x) { case 1: return 1; case 2: return 2; case 3: return 3; case 40: return 4; case 41: return 5 } return 0 }
             function g(x) { switch (x) { case 'a': return 1; case 'b': return 2; case 'c': return 3; case 7: return 4 } return 0 }
             let n = 0; for (let i = 0; i < 3000; i++) { n += f(i % 50) + f(i / 2) + g('abcd'[i % 4]) + g(i % 9); if (i % 100 === 0) n += f('1') + f(-0) + f(NaN) + g(undefined) + f(4294967297) } n",
            "6747",
        ),
    ]);
}
