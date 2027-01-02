//! Scripts in pages, compared with what Chromium printed for the same files.

use fastshark_engine::layout::changes::{difference, scrolled};
use fastshark_engine::paint::{self, Canvas, Ground, Painter, Rect};
use fastshark_engine::script::{self, Clip, Input, Output, Setup};
use fastshark_engine::session::{Key, Modifiers};
use fastshark_engine::{Engine, Url, Viewport, page};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

mod common;
use common::{compare, console, folder};

#[test]
fn usual() {
    compare("usual");
}

#[test]
fn policy() {
    compare("policy");
}

#[test]
fn filled() {
    compare("filled");
}

#[test]
fn space() {
    compare("space");
}

#[test]
fn computed() {
    compare("computed");
}

#[test]
fn sound() {
    compare("sound");
}

#[test]
fn wasm() {
    compare("modules_wasm");
}

#[test]
fn keys() {
    compare("keys");
}

#[test]
fn scrolling() {
    compare("scrolling");
}

#[test]
fn builtin() {
    compare("builtin");
}

#[test]
fn idl() {
    compare("idl");
}

#[test]
fn layers() {
    compare("layers");
}

#[test]
fn intrinsic() {
    compare("intrinsic");
}

#[test]
fn attr_content() {
    compare("attr_content");
}

#[test]
fn glow() {
    compare("glow");
}

#[test]
fn many_rules() {
    compare("many_rules");
}

#[test]
fn names() {
    compare("names");
}

#[test]
fn frames() {
    compare("frames");
}

#[test]
fn old_parts() {
    compare("regi");
}

#[test]
fn dom() {
    compare("dom");
}
#[test]
fn lists() {
    compare("lists");
}
#[test]
fn rules() {
    compare("rules");
}
#[test]
fn validity() {
    compare("validity");
}
#[test]
fn events() {
    compare("events");
}
#[test]
fn forms() {
    compare("forms");
}
#[test]
fn layout() {
    compare("layout");
}
#[test]
fn web() {
    compare("web");
}
#[test]
fn shadow() {
    compare("shadow");
}
#[test]
fn canvas() {
    compare("canvas");
}
#[test]
fn motion() {
    compare("motion");
}
#[test]
fn threads() {
    compare("threads");
}
#[test]
fn media() {
    compare("media");
}
#[test]
fn intl() {
    compare("intl");
}

/// Searching like on a site that is made of components.
#[test]
fn typing_into_components() {
    whole("typing");
}

/// The mouse and the keys in an open list are not for the page.
#[test]
fn choosing() {
    whole("choice");
}

#[test]
fn editing_fields() {
    whole("fields");
}

#[test]
fn using_controls() {
    whole("controls");
    whole("dates");
}

/// Sound has to wait for the user.
#[test]
fn no_sound_unasked() {
    let out = console(
        "<!doctype html><video src=media/clip.webm autoplay></video><video src=media/clip.webm autoplay muted></video>\
         <script>const [a, b] = document.querySelectorAll('video');
         b.onplaying = () => a.play().catch(e => { console.log(e.name, a.paused, b.paused); console.log('finished'); });</script>",
    );
    assert_eq!(out, ["NotAllowedError true false"]);
}

/// Films in posts begin without sound, and the page knows. Whoever turns it on
/// hears it.
#[test]
fn films_in_posts_are_muted() {
    let out = console(
        "<!doctype html><button style='position:fixed;left:0;top:0;width:50px;height:30px'></button><div id=o style='margin-top:40px'></div>
         <script>const wait = t => new Promise(r => setTimeout(r, t)), user = async w => { console.log('user ' + w); await wait(150); };
         const film = async (tag, how) => { const p = document.createElement(tag), s = p.attachShadow({ mode: 'open' }), v = document.createElement('video'); v.style = 'display:block;width:600px;height:400px'; v.loop = true;
           v.src = 'media/clip.webm'; let n = 0; v.onvolumechange = () => n++; s.append(v); o.append(p); if (how === 'auto') v.autoplay = true; else await v.play(); await wait(300); return [p, v, () => [v.muted, v.paused, n].join()]; };
         onload = async () => {
           await user('click 10 10');
           const [a, , sa] = await film('div'); console.log('main', sa()); a.remove(); await wait(1200);
           const [b, v, sb] = await film('article'); console.log('post', sb());
           v.muted = false; await wait(100); console.log('by itself', sb());
           v.onclick = () => v.muted = false; await user('click 300 200'); console.log('clicked', sb()); b.remove();
           const [c, , sc] = await film('article', 'auto'); console.log('the next', sc()); c.remove();
           const [, , sd] = await film('div'); console.log('without a post', sd()); console.log('finished'); };</script>",
    );
    let want = ["main false,false,0", "post true,false,1", "by itself true,false,3", "clicked false,false,4"];
    assert_eq!(out[..4], want);
    assert_eq!(out[4..], ["the next true,false,1", "without a post true,false,1"]);
}

/// A page that changes itself at random.
const CHANGES: &str = r#"<!doctype html><style>
        .a{display:flex;gap:5px}.b{float:left;width:30%}.c{position:absolute;left:5px}.d{display:none}
        .e{color:red;font-size:1.5em}.f::before{content:counter(x) "!";counter-increment:x}.g{position:relative;width:50%}
        .h{display:inline-block;padding:3px}.i{overflow:auto;height:50px}.j{display:grid;grid-template-columns:1fr 2fr}
        p + p{margin-top:9px}li:nth-child(odd){padding-left:7px}.m{box-shadow:3px 9px 5px red,0 8px 33px #0058;opacity:.5}.n{position:sticky;top:0;background:#ff08}
        .o{filter:blur(2px)}.p{position:fixed;top:30px;right:9px;z-index:2;background:#8888}.a > .e{flex:1}[data-q]{border:2px solid}.k:hover{margin:4px}
        div:empty{height:4px}.l{transform:scale(.5)}</style><body><div id=r></div><script>
        let seed = 7;
        const rnd = n => (seed = (seed * 1103515245 + 12345) % 2147483648, Math.floor(seed / 65536) % n);
        const root = document.getElementById('r'), tags = ['div', 'p', 'span', 'ul', 'li', 'b', 'table', 'tr', 'td', 'input', 'button', 'ol'];
        const pick = () => { const all = root.querySelectorAll('*'); return all.length ? all[rnd(all.length)] : root; };
        const steps = [
            () => { const e = document.createElement(tags[rnd(tags.length)]); e.textContent = 'word '.repeat(rnd(9)); const p = rnd(4) ? pick() : root; p.insertBefore(e, p.childNodes[rnd(p.childNodes.length + 1)] || null); },
            () => { pick().className = [...'abcdefghijklmnop'].filter(() => !rnd(5)).join(' '); },
            () => { pick().classList.toggle('abcdefghijklmnop'[rnd(16)]); },
            () => { pick().style.width = rnd(300) + 'px'; },
            () => { pick().style.cssText = ['', 'margin:3px', 'display:block', 'font-size:20px', 'padding:1em'][rnd(5)]; },
            () => { const e = pick(); if (e !== root && !rnd(3)) e.remove(); },
            () => { const e = pick(), p = pick(); if (e !== root && !e.contains(p)) p.appendChild(e); },
            () => { pick().toggleAttribute('data-q'); },
            () => { const t = pick().firstChild; if (t && t.nodeType === 3) t.data = 'other '.repeat(rnd(20)); },
            () => { const e = pick(); if ('value' in e) { e.value = 'typed ' + rnd(100); e.focus(); } },
            () => { pick().insertAdjacentHTML('beforeend', '<p>a<b>b</b><p class=e>c'); },
            () => {
                const l = document.querySelectorAll('style.x'), c = 'abcdefghijklmnop'[rnd(16)];
                if (l.length > 3) { l[rnd(l.length)].remove(); return; }
                const e = document.createElement('style'), at = ['head > style', 'style.x'][rnd(2)];
                e.className = 'x'; e.textContent = [`.${c}{padding-left:${rnd(9)}px}`, `.${c} > b{color:blue}`, `.${c}::after{content:"${c}"}`, '@media (min-width:9px){li{margin-top:2px}}'][rnd(4)];
                (document.querySelector(at) || document.querySelector('style')).after(e);
            },
        ];
        const step = i => {
            steps[rnd(steps.length)]();
            if (root.querySelectorAll('*').length > 120) root.children[rnd(root.children.length)].remove();
            if (!rnd(2)) root.offsetHeight;
        };
        const end = () => { console.log(root.querySelectorAll('*').length > 5); console.log('finished'); };
        PLAY</script>"#;

/// Thousands of random changes; `verify` compares every layout with one made
/// from the start.
#[test]
fn partial_layout() {
    let out = console(&CHANGES.replace("PLAY", "for (let i = 0; i < 1200; i++) step(i); end();"));
    assert_eq!(out, ["true"]);
}

/// Only what changed is drawn again. That must look the same as all of it.
#[test]
fn partial_painting() {
    draw_changes("<div id=r>", 9);
}

/// The same with boxes that show what is below in another way.
#[test]
fn partial_painting_with_glass() {
    let root =
        "<style>body{background:linear-gradient(45deg,red,blue)}.k,.b{backdrop-filter:blur(3px);background:#ffc3}
        .c{backdrop-filter:invert(1)}.j{backdrop-filter:blur(9px)}</style><div id=r>";
    draw_changes(root, 9);
    draw_changes(&root.replace("<div id=r>", "<div id=r style='backdrop-filter:blur(2px)'>"), 11);
}

fn draw_changes(root: &str, seed: u32) {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::from_file_path(folder().join("page.html")).expect("path");
    let play = "let i = 0; const go = () => { step(i); if (++i < 400) requestAnimationFrame(go); else end(); }; go();";
    let html = CHANGES.replace("PLAY", play).replace("<div id=r>", root);
    let html = html.replace("let seed = 7", &format!("let seed = {seed}"));
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let (width, height, scale) = (400u32, 300u32, 1.25);
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 320.0, height: 240.0 },
        scale,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let page = page::from_html(&engine, &url, &html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine.clone(), page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let scrolls = Default::default();
    let whole = Rect::new(0, 0, width as i32, height as i32);
    let mut stash = paint::Stash::default();
    stash.least = Duration::ZERO;
    let paint = |v: &fastshark_engine::View, pixels: &mut [u32], clip: Rect, scroll: f32, keep: bool| {
        let (fonts, images, layout) = (&engine.fonts, &engine.images, &v.layout);
        let painter = Painter { fonts, images, layout, scale, scrolls: &scrolls, stash: keep.then_some(&stash) };
        painter.page_at_once(pixels, (width as i32, height as i32), scroll, clip, Ground::White).glass
    };
    let mut pixels = vec![0; (width * height) as usize];
    let (mut last, mut partial): (Option<fastshark_engine::View>, _) = (None, 0);
    let (mut scroll, mut glass) = (11.0, Vec::new());
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("in time") {
            Output::Log { text, .. } if text == "finished" => break,
            Output::View(v, _) => {
                let part = last.as_ref().and_then(|l| difference(&l.layout, &v.layout, scroll, scale, &scrolls));
                partial += usize::from(part.is_some());
                let mut part = part.unwrap_or(whole.into());
                part.spread(&glass);
                part.iter()
                    .for_each(|p| paint::renew(&mut glass, paint(&v, &mut pixels, p.intersect(whole), scroll, true)));
                let mut fresh = vec![0; pixels.len()];
                paint(&v, &mut fresh, whole, scroll, false);
                let wrong = |a: &[u32], b: &[u32]| {
                    // Blurred edges are rounded, depending on how much of them is seen,
                    // and what is kept of a box is rounded once more.
                    let far = |a: u32, b: u32| (0..3).any(|i| (a >> (8 * i) & 255).abs_diff(b >> (8 * i) & 255) > 2);
                    let i = a.iter().zip(b).position(|(a, b)| far(*a, *b));
                    i.map(|i| (i as u32 % width, i as u32 / width))
                };
                assert_eq!(wrong(&pixels, &fresh), None, "{part:?} after {partial}");
                // After scrolling most of it only moves.
                let to = (partial * 37 % 90) as f32;
                let (by, mut parts) = scrolled(&v.layout, (scroll, to), scale, &scrolls);
                paint::slide(&mut glass, &parts.clone(), by, whole).into_iter().for_each(|r| parts.add(r));
                parts.spread(&glass);
                let n = pixels.len() - (by.unsigned_abs() * width) as usize;
                let (up, down) = (pixels.len() - n, 0);
                let (from, at) = if by < 0 { (up, down) } else { (down, up) };
                pixels.copy_within(from..from + n, at);
                parts
                    .iter()
                    .for_each(|p| paint::renew(&mut glass, paint(&v, &mut pixels, p.intersect(whole), to, true)));
                paint(&v, &mut fresh, whole, to, false);
                assert_eq!(wrong(&pixels, &fresh), None, "scrolled from {scroll} to {to}: {parts:?}");
                scroll = to;
                last = Some(v);
            }
            _ => {}
        }
    }
    assert!(partial > 50, "{partial}");
}

/// Scripts that want to break something only break themselves.
#[test]
fn hostile() {
    let out = console(
        r#"<!doctype html><body><script>
        const deep = document.createElement('div'); let d = deep;
        for (let i = 0; i < 20000; i++) d = d.appendChild(document.createElement('b'));
        d.textContent = 'x'; deep.cloneNode(true); deep.outerHTML; deep.querySelectorAll('b b').length;
        console.log(deep.textContent);
        </script><script>
        const many = document.createElement('div'); many.innerHTML = '<i>'.repeat(5000); document.body.append(many); many.offsetHeight;
        const big = '<p>' + 'x'.repeat(1e6); const p = document.createElement('p'); p.innerHTML = big; console.log(p.textContent.length);
        const own = document.createElement('div'); let r = [];
        for (const f of [() => own.appendChild(own), () => { const c = document.createElement('i'); own.append(c); c.append(own); },
            () => document.append(document.createTextNode('x')), () => document.documentElement.remove(), () => document.body,
            () => document.querySelector(':not('.repeat(2000)), () => 'x'.repeat(1e10),
            () => Node.prototype.appendChild.call({}, own), () => Object.getOwnPropertyDescriptor(Node.prototype, 'firstChild').get.call(window),
            () => localStorage.setItem('k', 'x'.repeat(1e7)), () => history.pushState(null, '', 'https://other.com/'),
            () => { own.addEventListener('e', function f() { own.dispatchEvent(new Event('e')); }); own.dispatchEvent(new Event('e')); }])
            try { r.push(String(f())); } catch (e) { r.push(e.name); }
        console.log(r.join());
        </script><script>
        document.write('<body><p id=back>back'); console.log(document.body === null || document.querySelector('#back') === null);
        for (let i = 0; i < 300; i++) setTimeout(() => { throw i }, 0);
        const o = new MutationObserver(() => { document.head && document.head.append('x'); }); o.observe(document, { childList: true, subtree: true });
        new Function('for(;;);').constructor; Object.prototype.get = 5; Array.prototype.push = null; window.dispatchEvent = 1; Event = null; Promise = 3;
        setTimeout(() => console.log('finished'), 50);
        </script>"#,
    );
    let out: Vec<_> = out.into_iter().filter(|l| !l.starts_with("Uncaught")).collect();
    assert_eq!(out[0], "x");
    assert_eq!(out[1], "1000000");
    let names = "HierarchyRequestError,HierarchyRequestError,HierarchyRequestError,undefined,null,SyntaxError,RangeError,TypeError,TypeError,QuotaExceededError,SecurityError";
    assert!(out[2].starts_with(names), "{}", out[2]);
}

/// Changes at random places, after each of which the styles must be the same
/// as if everything had been computed anew (`verify` compares them).
#[test]
fn restyling_finds_everything() {
    let html = r##"<!doctype html><title>t</title><style>
        .a .b { color: red } .a > .c { margin-left: 3px } .b + .c { padding: 2px } .c ~ .d { color: blue }
        .a + .b .d { font-size: 20px } p:first-child { font-weight: bold } p:last-child { width: 50px }
        div:nth-child(2n+1) > .b { border: 1px solid } .d:nth-of-type(2) .a { text-indent: 4px }
        div:empty { height: 7px } .e:empty + p { color: green } section:has(.b) { padding-left: 5px }
        section:has(> .c) .d { letter-spacing: 1px } .a:has(+ .b) { margin-top: 2px } p:has(~ .e) i { color: teal }
        div:not(.a):not(#x) { outline: 1px solid } .c:not(.a .c) { line-height: 2 } :is(.a, .b) + :is(.c, .d) { width: 70px }
        [data-k] { opacity: .5 } [data-k="2"] p { color: pink } [hidden] + p { color: gold } #x { color: navy } #x ~ p { width: 9px }
        .b::before { content: "<" attr(data-t) ">" } .e i::after { content: "e" } .n { display: none } .v { --w: 5px } p { width: var(--w) }
        .v > * { border: inherit; padding: inherit } .a :not(.b .c) { top: 1px } :is(.a .b, .c) i { left: 2px } :lang(hu) .e { right: 1px }
        .d:hover p { color: red } input:checked + p { color: lime } input:disabled ~ p { height: 3px } a[href] p { color: gray }
        </style><body><div id=r></div><script>
        let seed = 7;
        const rnd = n => (seed = seed * 1103515245 + 12345 & 0x7fffffff, (seed >> 8) % n);
        const pick = a => a[rnd(a.length)], names = ['a', 'b', 'c', 'd', 'e', 'n', 'v'];
        const make = depth => {
          const e = document.createElement(pick(['div', 'p', 'section', 'i', 'input', 'a', 'details', 'bdi']));
          for (let i = rnd(3); i > 0; i--) e.classList.add(pick(names));
          if (e.tagName == 'INPUT') { e.type = 'checkbox'; return e }
          if (rnd(3) == 0) e.append('text ' + rnd(9));
          if (depth < 4) for (let i = rnd(4); i > 0; i--) e.append(make(depth + 1));
          return e;
        };
        for (let i = 0; i < 6; i++) r.append(make(0));
        for (let i = 0; i < 700; i++) {
          const all = r.querySelectorAll('*'), e = pick(all), o = pick(all);
          if (!e) { r.append(make(0)); continue }
          switch (rnd(14)) {
            case 0: case 1: case 2: case 3: e.classList.toggle(pick(names)); break;
            case 4: e.className = pick(names) + ' ' + pick(names); break;
            case 5: if (all.length < 400) e.append(make(2)); break;
            case 6: if (all.length > 60) e.remove(); break;
            case 7: if (all.length < 400) e.before(make(3)); break;
            case 8: e.id = e.id ? '' : 'x'; break;
            case 9: e.toggleAttribute('hidden'); e.dataset.k = rnd(3); e.lang = pick(['hu', 'en', '']); break;
            case 10: e.dataset.t = rnd(9); delete e.dataset.k; break;
            case 11: if (!e.contains(o) && !o.contains(e) && o.tagName != 'INPUT') o.append(e); break;
            case 12: e.textContent = rnd(2) ? '' : 'new'; break;
            case 13: if (e.tagName == 'INPUT') { rnd(2) ? e.click() : e.disabled = !e.disabled }
              else rnd(2) ? e.toggleAttribute('href') : e.toggleAttribute('open'); break;
          }
          if (rnd(3)) r.offsetHeight;
        }
        console.log(r.offsetHeight > 0);
        finish();
        </script>"##;
    let html = html.replace("finish()", "console.log('finished')");
    assert_eq!(console(&html), ["true"]);
}

/// The same with trees of their own, the focus and what is around it.
#[test]
fn restyling_in_trees() {
    let html = r##"<!doctype html><title>t</title><style>
        :has(.a) > .b { color: red } section:has(p) i { color: blue } :has(> .c:not(.d)) .a { margin: 1px } div:has(.a .b) { padding: 1px }
        .a:focus-within .b { width: 40px } .c:focus + .d { height: 9px } :focus-within > p { color: green } .b:has(:focus) i { color: pink }
        :has([data-k]) .c { letter-spacing: 1px } :has(:is(.d, .e)) > i { color: teal } x-y:has(.a)::part(q) { width: 7px } .n { display: none }
        div:has(p:empty) { border: 1px solid } :not(:focus-within) > .e { width: 30px } section:has(.a, i) .d { top: 1px } :has(+ .e) { left: 1px }
        </style><body><div id=r></div><script>
        let seed = 11;
        const rnd = n => (seed = seed * 1103515245 + 12345 & 0x7fffffff, (seed >> 8) % n);
        const pick = a => a[rnd(a.length)], names = ['a', 'b', 'c', 'd', 'e', 'n'];
        const css = ':host(:focus-within) .a { color: red } :host(:has(.a)) i { width: 5px } :host(.b) ::slotted(.c) { color: lime } .a:has(.b) p { color: navy } :host(:focus) { height: 3px } slot:focus-within { color: gold } ::slotted(:focus) { width: 8px } :host { display: block } :host-context(.d) .e { top: 2px } :host(.c.d) > p { left: 3px } :host(.a) { padding: 2px } .b + slot { opacity: .5 }';
        const make = depth => {
          const e = document.createElement(pick(['div', 'p', 'section', 'i', 'button', 'x-y', 'x-y']));
          for (let i = rnd(3); i > 0; i--) e.classList.add(pick(names));
          if (rnd(3) == 0) e.tabIndex = 0;
          if (rnd(4) == 0) e.slot = pick(['s', 't']);
          if (depth < 4) for (let i = rnd(4); i > 0; i--) e.append(make(depth + 1));
          if (e.localName == 'x-y') {
            const t = e.attachShadow({ mode: 'open' });
            t.innerHTML = '<style>' + css + '</style><i part=q>1</i><slot name=s></slot>' + (rnd(2) ? '<slot></slot>' : '');
            if (depth < 3) t.append(make(depth + 2));
          }
          return e;
        };
        for (let i = 0; i < 6; i++) r.append(make(0));
        const every = (n = r, out = []) => { for (const e of n.children) { out.push(e); every(e, out); if (e.shadowRoot) every(e.shadowRoot, out); } return out; };
        for (let i = 0; i < 500; i++) {
          const all = every(), e = pick(all), o = pick(all);
          if (!e) { r.append(make(0)); continue }
          switch (rnd(12)) {
            case 0: case 1: e.classList.toggle(pick(names)); break;
            case 2: case 3: case 4: rnd(4) ? e.focus() : document.activeElement?.blur(); break;
            case 5: if (all.length < 300) e.append(make(2)); break;
            case 6: if (all.length > 60) e.remove(); break;
            case 7: e.slot = pick(['', 's', 't']); break;
            case 8: if (!e.contains(o) && !o.contains(e) && !every({ children: [e] }).includes(o)) o.append(e); break;
            case 9: rnd(2) ? e.dataset.k = 1 : delete e.dataset.k; break;
            case 10: if (all.length < 300) e.before(make(3)); break;
            case 11: e.shadowRoot && rnd(2) ? e.shadowRoot.lastChild?.remove() : e.append('t'); break;
          }
          if (rnd(3)) r.offsetHeight;
        }
        console.log(r.offsetHeight > 0);
        console.log('finished');
        </script>"##;
    assert_eq!(console(html), ["true"]);
}

/// Nodes that are new and not in the document yet, when somebody measures.
#[test]
fn loose_nodes_do_not_matter() {
    let html = "<!doctype html><title>t</title><style>:has(b) i { color: red }</style><body><p id=p>a</p><script>
        for (let i = 0; i < 600; i++) {
          const e = document.createElement('div');
          p.textContent = i;
          e.attachShadow({ mode: 'open' }).innerHTML = '<b>x</b><slot></slot>';
          if (p.offsetHeight < 1) console.log('no height');
          e.className = 'n' + i;
          if (i % 50 == 0) document.body.append(e);
          if (document.body.offsetHeight < 1) console.log('no height');
        }
        console.log(document.querySelectorAll('div').length);
        console.log('finished');
        </script>";
    assert_eq!(console(html), ["12"]);
}

/// Searching has short cuts, asking a single element has none.
#[test]
fn searching_agrees_with_asking() {
    let html = "<!doctype html><title>t</title><body class='a  b'><div id=x></div><script>
        let seed = 7;
        const random = n => (seed = seed * 48271 % 2147483647) % n;
        const tags = ['div', 'p', 'B', 'svg'], names = ['a', 'b', 'c', 'a b', ' b\\tc ', 'ab', ''];
        const queries = ['.a', '#x', 'p', 'b.a', '.a .b', '.c > p', '#x .a', ':not(.a)', 'p:first-child', '.b + p',
          '*', '.a, .b', '[title]', '.ab:empty', 'div p.c', '[class=\"a b\"]'];
        const all = [document.body];
        let wrong = 0, found = 0;
        for (let i = 0; i < 1500; i++) {
          const at = all[random(all.length)];
          switch (random(6)) {
            case 0: case 1: {
              const e = document.createElement(tags[random(4)]);
              at.append(e); all.push(e); break;
            }
            case 2: at.className = names[random(7)]; break;
            case 3: at.id = random(2) ? 'x' : ''; break;
            case 4: random(2) ? at.toggleAttribute('title') : at.removeAttribute('class'); break;
            case 5: if (at !== document.body && random(3) == 0) at.remove(); break;
          }
          const q = queries[random(queries.length)], root = random(3) ? document : at;
          const right = [...root.getElementsByTagName('*')].filter(e => e.matches(q));
          for (let twice = 0; twice < 2; twice++) {
            const l = [...root.querySelectorAll(q)];
            if (l.length != right.length || l.some((e, i) => e !== right[i])) wrong++;
            if (root.querySelector(q) !== (right[0] ?? null)) wrong++;
          }
          found += right.length;
        }
        console.log(wrong, found > 5000);
        console.log('finished');
        </script>";
    assert_eq!(console(html), ["0 true"]);
}

/// Several threads paint the same picture as one.
#[test]
fn painting_at_once() {
    let engine = Engine::new(1 << 26).shared();
    let read = |name: &str| {
        let path = format!("{}/../../tests/pages/{name}.html", env!("CARGO_MANIFEST_DIR"));
        std::fs::read_to_string(path).expect("page")
    };
    let mut pages: Vec<(String, String)> =
        ["basics", "effects", "rtl", "forms"].map(|n| (n.to_string(), read(n))).into();
    // Pictures that reach over the borders between the threads.
    let picture = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='90' height='90'>\
        <circle cx='45' cy='45' r='40' fill='red'/><path d='M0 0L90 90' stroke='blue'/></svg>";
    let picture = picture.replace('<', "%3C").replace('>', "%3E").replace('#', "%23");
    for (name, css) in [
        ("plain", ""),
        ("round", "border-radius:20px"),
        ("cover", "object-fit:cover;height:300px"),
        ("opacity", "opacity:.5"),
        ("raised", "position:relative;z-index:2"),
        ("turned", "transform:rotate(3deg)"),
        ("moved", "transform:translate(3px,40px)"),
        ("filter", "filter:blur(2px)"),
        ("clipped", "clip-path:circle(40%)"),
        ("shadow", "box-shadow:0 0 30px #0008;border:3px dashed green"),
        ("layer", "will-change:transform;mix-blend-mode:multiply"),
        ("mask", "mask-image:linear-gradient(#000,transparent)"),
    ] {
        let one = format!(
            "<div style='overflow:hidden;border-radius:12px;position:relative;width:240px;display:inline-block;margin:9px'>\
             <img src=\"{picture}\" style='width:240px;height:240px;display:block;{css}'>\
             <div style=\"position:absolute;left:0;top:0;width:90px;height:230px;background:url({picture})\"></div>\
             <b style='position:absolute;right:4px;bottom:4px;background:#0009;color:#fff'>12:34</b></div>",
            picture = picture.replace('\'', "%27"),
        );
        pages.push((name.into(), format!("<body>{}", one.repeat(30))));
    }
    for (name, html) in pages {
        let url = Url::parse("https://pelda.hu/").expect("url");
        let page = page::from_html(&engine, &url, &html);
        let (w, h) = (1100, 1501);
        let viewport = Viewport { width: w as f32, height: h as f32 };
        page.load_resources(&engine, viewport, &Default::default(), || {});
        let view = page.view(&engine, viewport, &Default::default());
        let painter = Painter {
            fonts: &engine.fonts,
            images: &engine.images,
            layout: &view.layout,
            scale: 1.0,
            scrolls: &Default::default(),
            stash: None,
        };
        let mut one = vec![0u32; w * h];
        painter.page(&mut Canvas::new(&mut one, w as u32, h as u32), 13.0, Rect::new(0, 0, w as i32, h as i32), true);
        if name == "plain" {
            assert!(one.contains(&0xFF_0000), "no picture");
        }
        for clip in [Rect::new(0, 0, w as i32, h as i32), Rect::new(70, 201, 900, 1177)] {
            let mut many = one.clone();
            for y in clip.y0..clip.y1 {
                many[y as usize * w..][clip.x0 as usize..clip.x1 as usize].fill(0x12_3456);
            }
            painter.page_at_once(&mut many, (w as i32, h as i32), 13.0, clip, Ground::White);
            let bad = one.iter().zip(&many).filter(|(a, b)| a != b).count();
            let first = one.iter().zip(&many).position(|(a, b)| a != b).map(|i| (i % w, i / w));
            assert_eq!((bad, first), (0, None), "{name} {clip:?}");
        }
    }
}

/// While a film is running only its own place is painted, and nothing that lies
/// below. Whatever is above must still be there.
#[test]
fn films_alone() {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::from_file_path(folder().join("page.html")).expect("path");
    let html = "<body style='background:linear-gradient(red,blue)'><div style='position:relative;backdrop-filter:blur(5px)'>
        <video src=media/clip.webm autoplay muted style='display:block;width:200px;height:150px;background:green'></video>
        <p style='position:absolute;left:20px;top:9px;background:#fff8'>above</p></div>
        <b style='position:absolute;left:90px;top:80px;width:200px;height:40px;backdrop-filter:invert(1)'>glass</b>
        <script>const v = document.querySelector('video');
        const look = setInterval(() => {
            if (v.currentTime > 0) { v.pause(); clearInterval(look); console.log('finished'); }
        }, 5);</script>";
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 400.0, height: 300.0 },
        scale: 1.0,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let page = page::from_html(&engine, &url, html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine.clone(), page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    fn has_film(f: &fastshark_engine::layout::Fragment) -> bool {
        matches!(&f.kind, fastshark_engine::layout::FragmentKind::Image(d, _) if d.surface().is_some())
            || f.children.iter().any(|c| has_film(&c.frag))
    }
    // The film may be over before there was time to show the page with it.
    let (mut last, mut finished) = (None, false);
    while !finished || last.is_none() {
        match rx.recv_timeout(Duration::from_secs(20)).expect("in time") {
            Output::Log { text, .. } if text == "finished" => finished = true,
            Output::View(v, _) if has_film(&v.layout.root) => last = Some(v),
            _ => {}
        }
    }
    let view = last.expect("a view");
    let (fonts, images, layout) = (&engine.fonts, &engine.images, &view.layout);
    let painter = Painter { fonts, images, layout, scale: 1.0, scrolls: &Default::default(), stash: None };
    let whole = Rect::new(0, 0, 400, 300);
    let paint = |pixels: &mut [u32], clip| painter.page_at_once(pixels, (400, 300), 0.0, clip, Ground::White);
    let mut one = vec![0; 400 * 300];
    let mut seen = paint(&mut one, whole);
    // The picture that was on its way when the film stopped may still come.
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(60));
        let before = std::mem::replace(&mut one, vec![0; 400 * 300]);
        seen = paint(&mut one, whole);
        if one == before {
            break;
        }
    }
    assert_eq!(seen.films.len(), 1, "{seen:?}");
    assert_eq!(seen.glass.iter().map(|g| g.over_film).collect::<Vec<_>>(), [false, true]);
    let mut parts = paint::Parts::default();
    parts.add_films(&seen.films, &seen.glass);
    let mut again = one.clone();
    for p in parts.iter() {
        (p.y0..p.y1).for_each(|y| again[(y * 400 + p.x0) as usize..(y * 400 + p.x1) as usize].fill(0x12_3456));
        paint(&mut again, p);
    }
    assert_eq!(one.iter().zip(&again).position(|(a, b)| a != b).map(|i| (i % 400, i / 400)), None, "{parts:?}");
}

/// A page that nobody looks at is slow, and quick again once somebody does.
#[test]
fn in_the_background() {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::parse("https://pelda.hu/").expect("url");
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: false,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let html = "<input id=a autofocus><script>let n = 0; setInterval(() => n++, 20); const l = [document.hasFocus()];
        for (const t of ['focus', 'blur']) addEventListener(t, e => l.push(t + (e.target === window ? '' : e.target.id) + document.hasFocus()), true);
        document.onvisibilitychange = () => { const was = n; setTimeout(() => console.log([was < 3, n > 15, ...l].join()), 1700); };
        a.focus(); console.log('ready')</script>";
    let page = page::from_html(&engine, &url, html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let mut said = Vec::new();
    while let Ok(o) = rx.recv_timeout(Duration::from_secs(5)) {
        let Output::Log { text, .. } = o else { continue };
        if text == "ready" {
            let all = [(true, true, false), (false, false, false), (true, true, false), (false, false, true)];
            all.into_iter().for_each(|(has, own, other)| script.send(Input::Focused(has, own, other)));
            script.send(Input::Visible(true));
        } else {
            said.push(text);
            break;
        }
    }
    let want = "true,true,false,focustrue,focusatrue,blurafalse,blurfalse,focustrue,focusatrue,bluratrue,blurfalse";
    assert_eq!(said, [want]);
}

/// Workers do not draw for a page that nobody sees, but go on with the rest.
#[test]
fn workers_rest_with_their_page() {
    let url = Url::parse("http://test.example/").expect("url");
    let engine = Arc::new(Engine::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let setup = script::Setup {
        tab: 0,
        viewport: Viewport { width: 400.0, height: 300.0 },
        scale: 1.0,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let html =
        "<script>const code = `let f = 0, t = 0; const step = () => { f++; requestAnimationFrame(step); }; step();
        setInterval(() => t++, 10); onmessage = () => { postMessage([f, t]); f = t = 0; }`;
        const w = new Worker(URL.createObjectURL(new Blob([code]))); w.onmessage = e => console.log(e.data.join());
        setInterval(() => w.postMessage(0), 1000)</script>";
    let page = page::from_html(&engine, &url, html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let mut all = Vec::new();
    while all.len() < 5 {
        let Ok(o) = rx.recv_timeout(Duration::from_secs(5)) else { break };
        let Output::Log { text, .. } = o else { continue };
        all.push(text.split(',').map(|n| n.parse::<u32>().expect("a number")).collect::<Vec<_>>());
        match all.len() {
            1 => script.send(Input::Visible(false)),
            3 => script.send(Input::Visible(true)),
            _ => {}
        }
    }
    let [_, _, hidden, _, seen] = &all[..] else { panic!("{all:?}") };
    assert!(hidden[0] == 0 && hidden[1] > 20 && seen[0] > 20 && seen[1] > 20, "{all:?}");
}

/// What pages hear about copying, pasting and the keys for that.
#[test]
fn clipboard() {
    let engine = Engine::new(1 << 20).shared();
    let url = Url::parse("https://pelda.hu/").expect("url");
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let html = "<p id=p>egy <b>két</b> há</p><input id=a><script>
        onpaste = async e => { const d = e.clipboardData, f = d.files[0]; if (d.getData('text') === 'nem') e.preventDefault();
            console.log([...d.types, d.getData('text'), d.getData('text/html'), f && f.name + f.type + (await createImageBitmap(f)).width].join('|')); };
        oncopy = e => { if (window.own) { e.clipboardData.setData('text/html', '<i>x</i>'); e.clipboardData.setData('text/plain', 'x'); e.preventDefault(); } };
        onkeydown = e => { console.log('key ' + e.key + e.ctrlKey); if (e.key === 'x') e.preventDefault(); window.own = true; };
        oninput = () => console.log('input ' + a.value); getSelection().selectAllChildren(p); console.log('ready')</script>";
    let page = page::from_html(&engine, &url, html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let key = |k: &str, ask| {
        let modifiers = Modifiers { ctrl: true, ..Default::default() };
        Input::Key(Key { key: k.into(), modifiers, ask, ..Default::default() })
    };
    let clip = |text: &str, html: Option<&str>| Clip { html: html.map(str::to_string), ..Clip::text(text.into()) };
    let picture = Some(((2, 1), vec![255, 0, 0, 255, 0, 0, 255, 128]));
    let mut said = Vec::new();
    while let Ok(o) = rx.recv_timeout(Duration::from_secs(3)) {
        match o {
            Output::Log { text, .. } if text == "ready" => {
                let all = [
                    Input::Copy { cut: false },
                    key("c", 7),
                    key("x", 8),
                    Input::Copy { cut: false },
                    Input::Paste(Clip { picture: picture.clone(), ..Default::default() }),
                    Input::Paste(clip("nem", None)),
                ];
                all.into_iter().for_each(|i| script.send(i));
            }
            Output::Log { text, .. } => said.push(text),
            Output::Unused(k) => said.push(format!("unused {}", k.ask)),
            Output::Copy(c) => said.push(format!("{c:?}")),
            _ => {}
        }
        if said.len() == 7 {
            break;
        }
    }
    let want = [
        r#"Clip { text: Some("egy két há"), html: Some("egy <b>két</b> há"), picture: None }"#,
        "key ctrue",
        "unused 7",
        "key xtrue",
        r#"Clip { text: Some("x"), html: Some("<i>x</i>"), picture: None }"#,
        "Files|||image.pngimage/png2",
        "text/plain|nem||",
    ];
    assert_eq!(said, want);
}

/// A page that starts again gets back what the user had done.
#[test]
fn freezing() {
    let page = |more: &str| {
        format!(
            "<!doctype html><body style=height:5000px><input id=a><input name=p type=password><input type=checkbox>\
             <select><option>1<option>2<option selected>3</select><div><textarea>x</textarea></div><p contenteditable></p>\
             <section style='height:50px;overflow:auto'><div style=height:900px></div></section><script>{more}</script>"
        )
    };
    let run_after = |html: &str, kept: Option<String>, freeze: bool, history: usize| {
        let engine = Engine::new(1 << 20).shared();
        let url = Url::parse("https://pelda.hu/").expect("url");
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let setup = Setup {
            tab: 0,
            viewport: Viewport { width: 800.0, height: 600.0 },
            scale: 1.0,
            visible: true,
            url: url.clone(),
            referrer: None,
            history: history.into(),
            storage: Default::default(),
            verify: false,
            worker: None,
            files: Default::default(),
            kept,
            around: None,
            opener: None,
        };
        let page = page::from_html(&engine, &url, html);
        let sink = move |o| drop(tx.lock().expect("sink").send(o));
        let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
        script.send(Input::Settled);
        loop {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(Output::Log { text, .. }) if text == "ready" && freeze => {
                    script.send(Input::Visible(false));
                    script.send(Input::Freeze);
                }
                Ok(Output::Log { text, .. }) if text != "ready" => return Some(text),
                Ok(Output::Frozen(view, film, kept)) => {
                    assert!(view.layout.height >= 5000.0 && film == 0.0);
                    return Some(kept);
                }
                Ok(_) => {}
                Err(_) => return None,
            }
        }
    };
    let run = |html: &str, kept, freeze| run_after(html, kept, freeze, 1);
    let change = "const q = s => document.querySelector(s); q('#a').value = 'név'; q('[name=p]').value = 'titok';
        q('[type=checkbox]').checked = true; q('select').selectedIndex = 0; q('textarea').value = 'több\\nsor';
        q('p').innerHTML = '<b>vastag</b>'; q('section').scrollTop = 200; scrollTo(0, 1234);";
    let kept = run(&page(&format!("{change} onload = () => setTimeout(() => console.log('ready'), 50)")), None, true);
    let kept = kept.expect("frozen");
    assert!(!kept.contains("titok"), "{kept}");
    let tell = "const q = s => document.querySelector(s); let told = 0; oninput = () => told++;
        setTimeout(() => console.log([q('#a').value, q('[name=p]').value, q('[type=checkbox]').checked, q('select').value,
            q('textarea').value, q('p').innerHTML, q('section').scrollTop, scrollY, told].join('|')), 700)";
    let got = run(&page(tell), Some(kept.clone()), false);
    assert_eq!(got.as_deref(), Some("név||true|1|több\nsor|<b>vastag</b>|200|1234|5"));
    // Damaged, or from another page.
    for bad in ["", "{", "null", "{\"fields\":[[[\"\",9],\"a\",\"v\",1]]}", &kept[..kept.len() / 2]] {
        let got =
            run("<p id=a>x</p><script>setTimeout(() => console.log('alive'), 100)</script>", Some(bad.into()), false);
        assert_eq!(got.as_deref(), Some("alive"), "{bad}");
    }
    let other = run("<p id=a>x</p><script>setTimeout(() => console.log('alive'), 600)</script>", Some(kept), false);
    assert_eq!(other.as_deref(), Some("alive"));
    // The page has something to lose.
    let page = |on: &str| {
        page(&format!(
            "addEventListener('beforeunload', e => {{ {on} }}); onload = () => setTimeout(() => console.log('ready'), 50)"
        ))
    };
    for (on, history, frozen) in [
        ("e.preventDefault()", 2, false),
        ("e.returnValue = 'x'", 2, false),
        ("e.returnValue = ''", 2, true),
        // Nobody has touched it.
        ("e.preventDefault()", 1, true),
    ] {
        assert_eq!(run_after(&page(on), None, true, history).is_some(), frozen, "{on} {history}");
    }
}

/// A whole page, compared with what Chromium wrote.
fn whole(name: &str) {
    let read = |end: &str| std::fs::read_to_string(folder().join(format!("scripts/{name}.{end}"))).expect("file");
    let got = console(&read("html")).join("\n");
    let differs = |(g, w): &(&str, &str)| g != w;
    let want = read("txt");
    let wrong: Vec<_> = got.lines().zip(want.lines()).filter(differs).collect();
    assert!(wrong.is_empty() && got.lines().count() == want.lines().count(), "got and want: {wrong:#?}");
}

/// Promises wait until the script that moves the focus has ended.
#[test]
fn order_of_jobs() {
    whole("jobs");
}

/// Functions out of an empty frame work for the objects of this page.
#[test]
fn borrowed_functions() {
    whole("borrowed");
}

#[test]
fn interfaces() {
    whole("interfaces");
}

#[test]
fn timing() {
    whole("timing");
}

#[test]
fn browser_types() {
    compare("browser_types");
}

#[test]
fn scroll_end() {
    compare("scroll_end");
}

#[test]
fn trusted_types() {
    compare("trusted_types");
}

#[test]
fn url_pattern() {
    compare("url_pattern");
}

#[test]
fn typed_om() {
    compare("typed_om");
}

#[test]
fn webgl() {
    compare("webgl");
}

#[test]
fn small_things() {
    compare("small_things");
}

#[test]
fn reading_aloud() {
    compare("reading_aloud");
}

#[test]
fn codecs() {
    compare("codecs");
}

#[test]
fn shared_worker() {
    compare("shared_worker");
}

#[test]
fn carets() {
    compare("carets");
}

#[test]
fn site_files() {
    compare("site_files");
}

#[test]
fn highlights() {
    compare("highlights");
}

#[test]
fn navigation() {
    compare("navigation");
}

#[test]
fn sound_worklet() {
    compare("sound_worklet");
}

#[test]
fn encoders() {
    compare("encoders");
}

#[test]
fn streams_of_media() {
    compare("streams_of_media");
}

#[test]
fn pictures_apart() {
    compare("pictures_apart");
}

#[test]
fn chosen_pictures() {
    compare("chosen_pictures");
}

/// A window of another size may need another file.
#[test]
fn chosen_again() {
    // What is there from the beginning is loaded by whoever shows the page.
    let page = "<!doctype html><body><script>
        document.body.innerHTML = `<picture><source media='(max-width: 500px)' srcset=media/clear.avif><img src=media/plain.avif></picture>
            <img srcset='media/plain.avif 100w, media/clear.avif 700w' sizes=100vw>`;
        const all = () => [...document.images].map(i => i.currentSrc.split('/').pop() + ' ' + i.offsetWidth).join();
        setTimeout(() => { console.log(all()); onresize = () => setTimeout(() => { console.log(all()); console.log('finished'); }, 200); console.log('user size 400 300'); }, 200);</script>";
    assert_eq!(console(page), ["plain.avif 120,clear.avif 137", "clear.avif 120,clear.avif 69"]);
}

#[test]
fn scroll_motion() {
    compare("scroll_motion");
}

#[test]
fn anchors() {
    compare("anchors");
}

#[test]
fn nested_rules() {
    compare("nested_rules");
}

#[test]
fn auto_sizes() {
    compare("auto_sizes");
}

#[test]
fn snapping() {
    compare("snapping");
}

#[test]
fn snap_stops() {
    compare("snap_stops");
}

/// A film in a small window of its own.
#[test]
fn small_film() {
    compare("small_film");
}

/// Text of the page that the user can change.
#[test]
fn editing() {
    compare("editing");
}

/// The text with the selection changes.
#[test]
fn revert() {
    compare("revert");
}

#[test]
fn moved_text() {
    compare("moved_text");
}

/// Pages hear about a game controller once a button on it has been pressed.
#[test]
fn game_controllers() {
    use fastshark_engine::pads::Pad;
    let engine = Engine::new(1 << 20).shared();
    let url = Url::parse("https://localhost/pads.html").expect("address");
    let html = std::fs::read_to_string(folder().join("scripts/pads.html")).expect("page");
    let page = page::from_html(&engine, &url, &html);
    let (tx, rx) = channel();
    let tx = Mutex::new(tx);
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url,
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: true,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let pad = Pad { index: 1, ..Pad::default() };
    let (mut said, mut asked) = (Vec::new(), 0);
    loop {
        match rx.recv_timeout(Duration::from_secs(10)).expect("in time") {
            Output::Pads => asked += 1,
            Output::Log { text, .. } => match text.as_str() {
                "ready" => {
                    script.send(Input::Pads(vec![pad]));
                    script.send(Input::Pads(vec![Pad { buttons: 0x1000, ..pad }]));
                    script.send(Input::Pads(vec![Pad { triggers: [0, 51], axes: [32767, 32767, 0, 0], ..pad }]));
                }
                "seen" => script.send(Input::Pads(Vec::new())),
                "finished" => break,
                _ => said.push(text),
            },
            _ => {}
        }
    }
    assert_eq!(asked, 1);
    assert_eq!(said, ["4 null", "on 1 standard 17 0,0,0,0 0 true dual-rumble", "0.20 -1 true", "off 1 false"]);
}

#[test]
fn composition() {
    compare("composition");
}

#[test]
fn rare_css() {
    compare("rare_css");
}

#[test]
fn calls() {
    compare("calls");
}

#[test]
fn agreeing() {
    compare("agreeing");
}

#[test]
fn focusing() {
    compare("focusing");
}

#[test]
fn naming() {
    compare("naming");
}

#[test]
fn inline_boxes() {
    compare("inline_boxes");
}

#[test]
fn listeners() {
    compare("listeners");
}

#[test]
fn loudspeakers() {
    compare("loudspeakers");
}

#[test]
fn canvas_elsewhere() {
    compare("canvas_elsewhere");
}

#[test]
fn web_transport() {
    compare("web_transport");
}

#[test]
fn clear_key() {
    compare("clear_key");
}

#[test]
fn drawings_move() {
    compare("drawings_move");
}

#[test]
fn notifications() {
    compare("notifications");
}

#[test]
fn speech_recognition() {
    compare("speech_recognition");
}

#[test]
fn first_line() {
    compare("first_line");
}

#[test]
fn view_transitions() {
    compare("view_transitions");
}

#[test]
fn formulas() {
    compare("formulas");
}

#[test]
fn leftovers() {
    compare("leftovers");
}

#[test]
fn own_objects() {
    compare("own_objects");
}

#[test]
fn members() {
    compare("members");
}

#[test]
fn inline_parts() {
    compare("inline_parts");
}

#[test]
fn jelly() {
    compare("jelly");
}

#[test]
fn old_pages() {
    compare("old_pages");
}

#[test]
fn sizes() {
    compare("sizes");
}

#[test]
fn turning() {
    compare("turning");
}

#[test]
fn passkeys() {
    compare("passkeys");
}

#[test]
fn grabbing() {
    compare("grabbing");
}

#[test]
fn picture_boxes() {
    compare("picture_boxes");
}

/// Films that are not what the page is about may not begin to speak.
#[test]
fn unasked_sound() {
    let got = console(&std::fs::read_to_string(folder().join("scripts/unasked_sound.html")).expect("page"));
    let want = [
        "nobody was here: NotAllowedError true",
        "small: plays true",
        "small and silent: plays false",
        "later with sound: true",
        "large: plays false",
        "far away: plays true",
        "clicked: false",
        "and once more: plays false",
    ];
    assert_eq!(got, want);
}

/// The page's end of the inspector, with a page that does not like it.
#[test]
fn inspected() {
    let url = Url::parse("http://test.example/").expect("url");
    let engine = Arc::new(Engine::new(0));
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let setup = script::Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let html = "<title>T</title><style>p { color: red; margin: 1px; nothing: 2 } #a { margin-top: 5px; color: blue !important }
        @media (min-width: 9000px) { p { left: 0 } } p::before { content: 'x' }</style>
        <p id=a class='b c' style='top: 1px; color: green'>hello</p><div><i>1</i><!--c--> <b>2</b></div>
        <script>Array.prototype.toJSON = () => 'bad'; JSON.stringify = JSON.parse = () => { throw 1 }; Map.prototype.bad = 1;
        document.querySelector('div').attachShadow({mode: 'closed'}).innerHTML = '<u>s</u>';
        let secret = 41; onmousedown = onclick = () => console.log('clicked'); console.log('ready')</script>";
    let page = page::from_html(&engine, &url, html);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let script = script::start(engine, page, setup, Arc::new(sink)).expect("thread");
    script.send(Input::Settled);
    let (mut lights, mut picking, mut logs) = (Vec::new(), Vec::new(), Vec::new());
    // Without a question: what is written to the console next.
    let mut ask = |question: &str| {
        if question.starts_with('{') {
            script.send(Input::Tools(question.into()));
        }
        loop {
            match rx.recv_timeout(Duration::from_secs(5)).expect("an answer") {
                Output::Log { text, .. } => {
                    logs.push(text.clone());
                    if question.is_empty() {
                        return text;
                    }
                }
                Output::Tools(t) => return t,
                Output::Light(l) => lights.push(l),
                Output::Picking(on) => picking.push(on),
                _ => {}
            }
        }
    };
    ask("");
    let start = ask(r#"{"n":1,"do":"start"}"#);
    assert!(start.starts_with(r#"{"n":1,"ok":{"url":"http://test.example/","title":"T""#), "{start}");
    assert_eq!(ask(r#"{"n":2,"do":"find","text":"hello"}"#), r#"{"n":2,"ok":[3]}"#);
    let path = ask(r#"{"n":3,"do":"path","id":3}"#);
    assert!(
        path.contains(
            r#""n":"p","k":1,"a":[["id","a"],["class","b c"],["style","top: 1px; color: green"]],"one":[3,"hello"]"#
        ),
        "{path}"
    );
    assert_eq!(ask(r##"{"n":4,"do":"find","text":"#a"}"##), r#"{"n":4,"ok":[9,4]}"#, "{path}");
    let styles = ask(r#"{"n":5,"do":"styles","id":4}"#);
    let of = |s: &str| {
        styles.split(r#"{"s":"#).find(|r| r.starts_with(s)).unwrap_or_else(|| panic!("{s} in {styles}")).to_string()
    };
    assert!(!styles.contains("9000px") && of(r#""p::before""#).contains(r#""p":true"#));
    assert!(
        of(r#""element.style""#).contains(r#"{"n":"color","v":"green","i":false,"bad":false,"off":true}"#),
        "{styles}"
    );
    assert!(of(r##""#a""##).contains(r#"{"n":"color","v":"blue","i":true,"bad":false}"#), "{styles}");
    let p = of(r#""p""#);
    assert!(
        p.contains(r#""n":"nothing","v":"2","i":false,"bad":true"#)
            && p.contains(r#""v":"red","i":false,"bad":false,"off":true"#),
        "{p}"
    );
    assert!(styles.contains(r#""margin":[5,1,1,1]"#), "{styles}");
    // Shadow trees can be seen, even closed ones, but comments and text as well.
    assert!(ask(r#"{"n":6,"do":"find","text":"u"}"#).matches(',').count() > 1);
    for (code, want) in [
        ("secret + 1", r#""text":"42","kind":"number""#),
        ("{a: [1, 'x']}", r#""text":"{a: [1, \"x\"]}","kind":"object""#),
        ("$_.a.length", r#""text":"2""#),
        ("$('b').textContent", r#""text":"\"2\"""#),
        ("await Promise.resolve(7)", r#""text":"7""#),
        ("const k = await 5; k", r#""kind":"undefined""#),
        ("nothing.there", r#"nothing is not defined"#),
        ("1 +", r#"SyntaxError"#),
        ("throw 5", r#""text":"5","kind":"error""#),
    ] {
        let code = code.replace('"', "\\\"");
        let got = ask(&format!(r#"{{"n":7,"do":"run","code":"{code}"}}"#));
        assert!(got.contains(want), "{code}: {got}");
    }
    assert!(ask(r#"{"n":8,"do":"run","code":"typeof $ + typeof $0 + typeof $$"}"#).contains("functionobjectfunction"));
    assert!(
        ask(r#"{"n":8,"do":"run","code":"setTimeout(() => console.log(typeof $$), 0); 0"}"#).contains(r#""text":"0""#)
    );
    for bad in [r#"{"n":9,"do":"nothing"}"#, r#"{"n":9,"do":"toString"}"#] {
        assert_eq!(ask(bad), r#"{"n":9,"ok":null}"#);
    }
    assert!(ask(r#"{"n":9,"do":"tell","id":12345}"#).contains("error"));
    // Changes come by themselves.
    assert_eq!(ask(r#"{"n":10,"do":"attr","id":4,"old":"id","name":"id","value":"z"}"#), r#"{"n":10,"ok":null}"#);
    assert!(ask("-").starts_with(r#"{"on":"changed","list":["#));
    // The page does not notice that the mouse chooses an element.
    assert_eq!(ask(r#"{"n":11,"do":"pick","on":true}"#), r#"{"n":11,"ok":null}"#);
    let mouse = |kind, button| {
        script::Input::Mouse(script::Mouse {
            kind,
            x: 20.0,
            y: 20.0,
            button,
            buttons: 0,
            clicks: 1,
            modifiers: Default::default(),
        })
    };
    for (kind, want) in [(script::MouseKind::Move, false), (script::MouseKind::Up, true)] {
        script.send(mouse(script::MouseKind::Down, 0));
        script.send(mouse(kind, 0));
        assert_eq!(ask("-"), format!(r#"{{"on":"picked","id":4,"over":{want}}}"#));
    }
    script.send(Input::Tools(String::new()));
    script.send(mouse(script::MouseKind::Down, 0));
    while ask("") != "clicked" {}
    assert_eq!(logs.iter().filter(|l| *l == "clicked").count(), 1);
    assert!(logs.contains(&"undefined".to_string()), "{logs:?}");
    assert_eq!(picking, [true, false, false]);
    let margins: Vec<_> = lights.iter().map(|l| l.map(|l| l.1)).collect();
    assert_eq!(margins, [Some([1.0; 4]), Some([1.0; 4]), None, None]);
}

#[test]
fn shape_of_placed() {
    compare("shape_of_placed");
}

/// What programs that read the screen are told.
#[test]
fn announcements() {
    compare("announcements");
    let (tx, rx) = channel();
    let engine = Engine::new(1 << 20).shared();
    let url = Url::parse("http://localhost/").expect("url");
    let setup = Setup {
        tab: 0,
        viewport: Viewport { width: 800.0, height: 600.0 },
        scale: 1.0,
        visible: true,
        url: url.clone(),
        referrer: None,
        history: 1.into(),
        storage: Default::default(),
        verify: false,
        worker: None,
        files: Default::default(),
        kept: None,
        around: None,
        opener: None,
    };
    let html = "<p id=a><script>document.ariaNotify('Két levél'); a.ariaNotify('Elfogyott', { priority: 'high' });
        a.ariaNotify('  '); document.implementation.createHTMLDocument().ariaNotify('nobody'); console.log('end')</script>";
    let page = page::from_html(&engine, &url, html);
    let tx = Mutex::new(tx);
    let sink = move |o| drop(tx.lock().expect("sink").send(o));
    let _script = script::start(engine, page, setup, Arc::new(sink));
    let mut said = Vec::new();
    while let Ok(o) = rx.recv_timeout(Duration::from_secs(5)) {
        match o {
            Output::Announce(text, urgent) => said.push((text, urgent)),
            Output::Log { text, .. } if text == "end" => break,
            _ => {}
        }
    }
    assert_eq!(said, [("Két levél".to_owned(), false), ("Elfogyott".to_owned(), true)]);
}

#[test]
fn collected() {
    compare("collected");
}

/// The same while garbage is looked for all the time, which has found mistakes
/// that otherwise happen once in hours.
#[test]
fn collected_all_the_time() {
    let me = std::env::current_exe().expect("this program");
    let run = |every: &str| {
        let names = ["--exact", "collected", "inline_boxes", "drawings_move", "editing", "moved_text"];
        std::process::Command::new(&me).args(names).env("FASTSHARK_GC_ALWAYS", every).output().expect("started")
    };
    for every in ["2", "5"] {
        let o = run(every);
        assert!(o.status.success(), "every {every}: {}", String::from_utf8_lossy(&o.stdout));
    }
}
