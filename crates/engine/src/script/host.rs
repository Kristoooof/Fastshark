//! What the prelude gets from Rust, under the name `$`.

use super::frames;
use super::nodes::{self, Watch, arg_text, node_of, text_value, wrap, wrap_or_null};
use super::{Clip, DialogKind, Msg, Output, Saved, Timer, World, move_focus, style, world};
use crate::css::property::Overflow;
use crate::css::selector::Pseudo;
use crate::css::sheet::{MediaQuery, Stylesheet, supports_text};
use crate::css::syntax::scan_until;
use crate::dom::{Document, NodeId};
use crate::layout::{Area, image_density, image_source};
use crate::net::{Answered, Brake, CacheMode, Credentials, Fetch, Fetched, Flow, Manner, Redirect, ReferrerPolicy};
use crate::page::Navigation;
use crate::rules::{Asker, What};
use crate::services::Who;
use crate::socket::{self, Action, Connect, Listener};
use crate::speech;
use crate::state::Control;

use fastshark_js::code::{Code, Source};
use fastshark_js::heap::world_of;
use fastshark_js::object::{HostClass, Kind, Native, Res};
use fastshark_js::realm::Proto;
use fastshark_js::value::{Key, Obj, Str, Value};
use fastshark_js::vm::{Call, Vm};
use fastshark_js::{compiler, parser};
use std::cmp::Reverse;
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use url::{Url, quirks};

const NOTHING: Res = Ok(Value::Undefined);

pub fn num(v: impl Into<f64>) -> Value {
    Value::Num(v.into())
}

pub fn numbers(vm: &mut Vm, all: &[f32]) -> Value {
    let items = all.iter().map(|v| num(*v)).collect();
    Value::Obj(vm.new_array(items))
}

fn node(vm: &Vm, c: Call, i: usize) -> Option<NodeId> {
    node_of(vm, &vm.arg(c, i))
}

/// The argument as an element. The prelude only passes nodes on, but a page can
/// call a method of an element on anything.
fn element(vm: &mut Vm, c: Call) -> Res<NodeId> {
    node(vm, c, 0).ok_or_else(|| vm.type_error("Illegal invocation"))
}

pub fn number(vm: &mut Vm, c: Call, i: usize) -> Res<f64> {
    let v = vm.arg(c, i);
    vm.to_number(&v)
}

fn optional(vm: &mut Vm, c: Call, i: usize) -> Res<Option<f32>> {
    if vm.arg(c, i).is_nullish() { Ok(None) } else { Ok(Some(number(vm, c, i)? as f32)) }
}

pub fn bytes_of(vm: &Vm, v: &Value) -> Option<Vec<u8>> {
    let o = v.as_obj()?;
    if let Kind::Buffer(b) = vm.heap.kind(o) {
        return Some(b.to_vec());
    }
    let (buffer, element, offset, length) = vm.typed(o)?;
    let Kind::Buffer(b) = vm.heap.kind(buffer) else { return None };
    b.get(offset..offset + length * element.size()).map(<[u8]>::to_vec)
}

pub fn buffer(vm: &mut Vm, b: Vec<u8>) -> Value {
    Value::Obj(vm.new_object(Proto::ArrayBuffer, Kind::Buffer(b.into())))
}

// ---- Addresses ----

/// The parts of an address in the order the prelude knows.
fn url_parts(vm: &mut Vm, u: &Url) -> Value {
    let all = [
        u.as_str().to_string(),
        quirks::origin(u),
        quirks::protocol(u).into(),
        quirks::username(u).into(),
        quirks::password(u).into(),
        quirks::host(u).into(),
        quirks::hostname(u).into(),
        quirks::port(u).into(),
        quirks::pathname(u).into(),
        quirks::search(u).into(),
        quirks::hash(u).into(),
    ];
    let items = all.iter().map(|s| text_value(s)).collect();
    Value::Obj(vm.new_array(items))
}

fn url(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    let base = if vm.arg(c, 1).is_undefined() { None } else { Some(arg_text(vm, c, 1)?) };
    let parsed = match base {
        Some(b) => Url::parse(&b).and_then(|b| b.join(&text)),
        None => Url::parse(&text),
    };
    Ok(match parsed {
        Ok(u) => url_parts(vm, &u),
        Err(_) => Value::Null,
    })
}

fn set_url(vm: &mut Vm, c: Call) -> Res {
    let (href, part, v) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?, arg_text(vm, c, 2)?);
    let Ok(mut u) = Url::parse(&href) else { return Ok(Value::Null) };
    let ok = match part.as_str() {
        "href" => Url::parse(&v).map(|n| u = n).is_ok(),
        "protocol" => quirks::set_protocol(&mut u, &v).is_ok(),
        "username" => quirks::set_username(&mut u, &v).is_ok(),
        "password" => quirks::set_password(&mut u, &v).is_ok(),
        "host" => quirks::set_host(&mut u, &v).is_ok(),
        "hostname" => quirks::set_hostname(&mut u, &v).is_ok(),
        "port" => quirks::set_port(&mut u, &v).is_ok(),
        "pathname" => {
            quirks::set_pathname(&mut u, &v);
            true
        }
        "search" => {
            quirks::set_search(&mut u, &v);
            true
        }
        _ => {
            quirks::set_hash(&mut u, &v);
            true
        }
    };
    Ok(if ok || part != "href" { text_value(u.as_str()) } else { Value::Null })
}

fn parse_query(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    let mut all = Vec::new();
    for (k, v) in url::form_urlencoded::parse(text.as_bytes()) {
        let pair = vm.new_array(vec![text_value(&k), text_value(&v)]);
        all.push(Value::Obj(pair));
    }
    Ok(Value::Obj(vm.new_array(all)))
}

fn format_query(vm: &mut Vm, c: Call) -> Res {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    let v = vm.arg(c, 0);
    for pair in vm.array_items(&v) {
        if let [k, v, ..] = &vm.array_items(&pair)[..] {
            out.append_pair(&vm.display(k), &vm.display(v));
        }
    }
    Ok(text_value(&out.finish()))
}

/// A symbol that all pages of this thread have in common, as an object of one
/// may get into the hands of another.
fn shared(vm: &mut Vm, c: Call) -> Res {
    let name = arg_text(vm, c, 0)?;
    Ok(Value::Sym(vm.shared_symbol(&name)))
}

/// `place:~:text=…` → (`place`, `text=…`): what follows is for the browser, and
/// pages do not see it.
pub fn directive_of(url: &mut Url) -> Option<String> {
    let (place, rest) = url.fragment()?.split_once(":~:")?;
    let (place, rest) = (place.to_string(), rest.to_string());
    url.set_fragment(Some(&*place).filter(|p| !p.is_empty()));
    Some(rest)
}

/// `(kind, text, element)`: whether a text of the page may run, which is then
/// done right after. The kinds: 0 is an attribute such as `onclick`, 1 an
/// address with `javascript:`, 2 any other text.
fn may_run(vm: &mut Vm, c: Call) -> Res {
    let (Value::Num(kind), text, n) = (vm.arg(c, 0), arg_text(vm, c, 1)?, node(vm, c, 2)) else { return NOTHING };
    let w = world(vm);
    let who = Asker { place: n.map(|n| (&*w.dom.doc, n)), written: true };
    let allowed = match kind {
        0.0 => w.page.rules.allows_text(What::Handler, who, &text),
        1.0 => w.page.rules.allows_text(What::Script, who, &text),
        _ => w.page.rules.allows_eval(false, &text),
    };
    w.checked = allowed;
    Ok(Value::Bool(allowed))
}

/// The next text that becomes code is from this browser.
fn free(vm: &mut Vm, _: Call) -> Res {
    world(vm).checked = true;
    NOTHING
}

/// For `Vm::guard`.
pub fn guard(vm: &mut Vm, text: Option<&str>) -> Result<(), String> {
    let w = world(vm);
    if std::mem::take(&mut w.checked) || w.page.rules.allows_eval(text.is_none(), text.unwrap_or_default()) {
        return Ok(());
    }
    let why = w.page.rules.about_eval();
    Err(match text {
        Some(_) => format!(
            "Evaluating a string as JavaScript violates the following Content Security Policy directive because \
             'unsafe-eval' is not an allowed source of script: {why}\"."
        ),
        None => format!(
            "Compiling or instantiating WebAssembly module violates the following Content Security policy directive \
             because neither 'wasm-eval' nor 'unsafe-eval' is an allowed source of script: {why}\""
        ),
    })
}

fn pads(vm: &mut Vm, _: Call) -> Res {
    (world(vm).sink)(Output::Pads);
    NOTHING
}

/// `(text, urgent)`; without a text it says whether that is possible.
fn announce(vm: &mut Vm, c: Call) -> Res {
    if let Value::Str(text) = vm.arg(c, 0) {
        let urgent = matches!(vm.arg(c, 1), Value::Bool(true));
        (world(vm).sink)(Output::Announce(text.to_text(), urgent));
    }
    Ok(Value::Bool(super::ANNOUNCES.load(super::Ordering::Relaxed)))
}

/// `(controller, milliseconds, strong, weak)`
fn rumble(vm: &mut Vm, c: Call) -> Res {
    let n = |i: usize| if let Value::Num(n) = vm.arg(c, i) { n } else { 0.0 };
    let (pad, time) = (n(0).clamp(0.0, 3.0) as u8, n(1).clamp(0.0, 5000.0) as u32);
    let (strong, weak) = (n(2).clamp(0.0, 1.0) as f32, n(3).clamp(0.0, 1.0) as f32);
    (world(vm).sink)(Output::Rumble { pad, time, strong, weak });
    NOTHING
}

/// What the address says besides the place, only once.
fn directive(vm: &mut Vm, _: Call) -> Res {
    Ok(world(vm).directive.take().map_or(Value::Null, |d| text_value(&d)))
}

fn address(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    Ok(text_value(w.alias.unwrap_or(w.url.as_str())))
}

/// `[key, id, bytes]` for a new entry of the history.
fn saved_from(vm: &mut Vm, v: &Value) -> Saved {
    let all = vm.array_items(v);
    let text = |vm: &mut Vm, i: usize| all.get(i).map(|v| vm.display(v)).unwrap_or_default();
    let (key, id) = (text(vm, 0), text(vm, 1));
    Saved { key, id, data: all.get(2).and_then(|v| bytes_of(vm, v)).unwrap_or_default() }
}

/// What a script has put into the current entry.
fn save_entry(vm: &mut Vm, c: Call) -> Res {
    let saved = saved_from(vm, &vm.arg(c, 0));
    (world(vm).sink)(Output::Saved(saved));
    NOTHING
}

/// The entries of the history next to this one with pages of the same origin:
/// `[number of this one, how it came here, number of the one before or -1,
/// address, key, id, bytes, whether it is the same page, …]`. What this one has
/// replaced is the last.
fn past(vm: &mut Vm, _: Call) -> Res {
    let h = std::mem::take(&mut world(vm).past);
    let from = h.from.map_or(-1.0, |n| n as f64);
    let mut out = vec![num(h.at as f64), num(h.kind), num(from)];
    for p in h.past.into_iter().chain(h.replaced) {
        out.extend([text_value(p.url.as_str()), text_value(&p.saved.key), text_value(&p.saved.id)]);
        out.push(buffer(vm, p.saved.data));
        out.push(Value::Bool(p.same));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// Goes to an address, or only scrolls if it is a place in this page.
fn go_to(vm: &mut Vm, url: Url, replace: bool, new_tab: bool, saved: Saved) {
    let w = world(vm);
    let mut url = url;
    let whole = url.clone();
    let directive = directive_of(&mut url);
    let has_place = url.fragment().is_some() || directive.is_some();
    let without = |u: &Url| u.as_str().split('#').next().unwrap_or_default().to_string();
    if !new_tab && has_place && without(&url) == without(&w.url) {
        // An empty one takes away the marks of the last.
        w.directive = Some(directive.unwrap_or_default());
        let old = std::mem::replace(&mut w.url, url.clone()).to_string();
        if old != url.as_str() {
            (w.sink)(Output::Entry { url: url.clone(), state: 0, replace, saved });
        }
        let name = url.fragment().unwrap_or_default().to_string();
        let decoded = String::from_utf8_lossy(&crate::net::percent_decode(&name)).into_owned();
        w.refresh_page();
        let target = w.page.anchor(&name).or_else(|| w.page.anchor(&decoded));
        if let Some(a) = target.and_then(|n| w.measure(n)) {
            let y = w.scroll + a.rect[1];
            w.scroll_to(y);
        } else if name.is_empty() || name == "top" {
            w.scroll_to(0.0);
        }
        take_aim(world(vm));
        // Handlers hear about it a little later.
        let hook = {
            let (dollar, key) = (world(vm).dollar, vm.heap.key("hashChanged"));
            vm.get(dollar, key)
        };
        if let Ok(f) = hook {
            let call = vm.native_with("", 0, call_later, vec![f, text_value(&old), text_value(url.as_str())]);
            let held = vm.hold(Value::Obj(call));
            world(vm).tasks.push_back(held);
        }
        return;
    }
    let mut to: Navigation = whole.into();
    to.referrer = Some(w.url.clone());
    to.saved = saved.data;
    if new_tab || w.above.is_none() {
        return (w.sink)(Output::Navigate { to, replace, new_tab });
    }
    frames::go_instead(vm, to);
}

/// Goes where a link or a form leads, in the window that it says.
fn lead(vm: &mut Vm, by: NodeId, to: Navigation, new_tab: bool, saved: Saved) {
    let w = world(vm);
    let doc = w.doc();
    let default = || {
        let base = doc.descendants(Document::ROOT).take(300).find(|n| doc.tag(*n) == Some("base"))?;
        doc.attr(base, "target")
    };
    let target = doc.attr(by, "target").or_else(default).unwrap_or_default().to_string();
    if new_tab {
        return (w.sink)(Output::Navigate { to, replace: false, new_tab });
    }
    match target.to_ascii_lowercase().as_str() {
        "_top" | "_parent" => frames::go_outside(vm, to, target.eq_ignore_ascii_case("_top")),
        "" | "_self" => {
            if to.post.is_none() {
                return go_to(vm, to.url, false, false, saved);
            }
            if world(vm).above.is_some() {
                frames::go_instead(vm, to);
            } else {
                (world(vm).sink)(Output::Navigate { to, replace: false, new_tab: false });
            }
        }
        _ if frames::go_by_name(vm, &target, to.clone()) || frames::lead_popup(vm, &target, to.clone()) => {}
        _ => {
            let w = world(vm);
            (w.sink)(Output::Navigate { to, replace: false, new_tab: true });
            (w.sink)(Output::Front(frames::NEWEST));
        }
    }
}

fn call_later(vm: &mut Vm, c: Call) -> Res {
    let data = match vm.heap.kind(c.callee) {
        Kind::Native(n) => n.data.clone(),
        _ => return NOTHING,
    };
    vm.call(&data[0], Value::Undefined, &data[1..])
}

fn navigate(vm: &mut Vm, c: Call) -> Res {
    let u = arg_text(vm, c, 0)?;
    let replace = vm.arg(c, 1).truthy();
    if let Ok(u) = Url::parse(&u) {
        let saved = saved_from(vm, &vm.arg(c, 2));
        go_to(vm, u, replace, false, saved);
    }
    NOTHING
}

fn open_tab(vm: &mut Vm, c: Call) -> Res {
    let u = arg_text(vm, c, 0)?;
    if let Ok(u) = Url::parse(&u) {
        go_to(vm, u, false, true, Saved::default());
        (world(vm).sink)(Output::Front(frames::NEWEST));
    }
    NOTHING
}

/// `(address, in a new tab, link)`
fn follow(vm: &mut Vm, c: Call) -> Res {
    let u = arg_text(vm, c, 0)?;
    let new_tab = vm.arg(c, 1).truthy();
    let from = world(vm).url.clone();
    if let (Ok(u), Some(link)) = (Url::parse(&u), node(vm, c, 2)) {
        let saved = saved_from(vm, &vm.arg(c, 3));
        lead(vm, link, Navigation { referrer: Some(from), ..u.into() }, new_tab, saved);
    }
    NOTHING
}

/// The default action of the middle button.
pub fn follow_link(vm: &mut Vm, n: NodeId, new_tab: bool) {
    let w = world(vm);
    let doc = w.doc();
    let link = crate::flat::outward(doc, n).find(|n| doc.tag(*n) == Some("a"));
    let href = link.and_then(|a| doc.attr(a, "href")).map(|h| h.trim().to_string());
    if let Some(u) = href.and_then(|h| w.base().join(&h).ok()).filter(|u| u.scheme() != "javascript") {
        go_to(vm, u, false, new_tab, Saved::default());
    }
}

fn push_state(vm: &mut Vm, c: Call) -> Res {
    let (u, state) = (arg_text(vm, c, 0)?, number(vm, c, 1)? as u64);
    let replace = vm.arg(c, 2).truthy();
    let saved = saved_from(vm, &vm.arg(c, 3));
    if let Ok(url) = Url::parse(&u) {
        let w = world(vm);
        w.url = url.clone();
        if !replace {
            w.history += 1;
        }
        (w.sink)(Output::Entry { url, state, replace, saved });
    }
    NOTHING
}

/// Where a form leads, and whether its contents are sent in the body.
fn submit_to(vm: &mut Vm, c: Call) -> Res {
    let (Some(form), Some(by)) = (node(vm, c, 0), node(vm, c, 1)) else { return Ok(Value::Null) };
    let w = world(vm);
    w.refresh_page();
    let base = w.base();
    let id = if w.is_connected(by) { by } else { form };
    let Some((url, post)) = w.session.state.submit(&w.dom.doc, &base, w.page.encoding, id) else {
        return Ok(Value::Null);
    };
    Ok(Value::Obj(vm.new_array(vec![text_value(url.as_str()), Value::Bool(post.is_some())])))
}

/// The page has another address from now on. Returns the one before.
fn arrive(vm: &mut Vm, c: Call) -> Res {
    let u = arg_text(vm, c, 0)?;
    let w = world(vm);
    let old = text_value(w.url.as_str());
    if let Ok(u) = Url::parse(&u) {
        w.url = u;
    }
    Ok(old)
}

fn submit(vm: &mut Vm, c: Call) -> Res {
    let (Some(form), Some(by)) = (node(vm, c, 0), node(vm, c, 1)) else { return NOTHING };
    let packed = match bytes_of(vm, &vm.arg(c, 2)) {
        Some(body) => Some((body, arg_text(vm, c, 3)?)),
        None => None,
    };
    let w = world(vm);
    w.refresh_page();
    let base = w.base();
    let id = if w.is_connected(by) { by } else { form };
    if let Some((url, post)) = w.session.state.submit(&w.dom.doc, &base, w.page.encoding, id) {
        let post = match packed {
            Some((body, content_type)) => Some(crate::net::Post { content_type, body }),
            None => post,
        };
        if !w.page.rules.allows_for(What::Form, Asker { place: Some((&w.dom.doc, form)), written: false }, &url) {
            return NOTHING;
        }
        let to = Navigation {
            url,
            post: post.map(Arc::new),
            referrer: Some(w.url.clone()),
            reload: false,
            saved: Vec::new(),
        };
        let saved = saved_from(vm, &vm.arg(c, 4));
        lead(vm, form, to, false, saved);
    }
    NOTHING
}

// ---- Time ----

fn timer(vm: &mut Vm, c: Call) -> Res {
    let f = vm.arg(c, 0);
    let ms = number(vm, c, 1)?;
    let repeat = vm.arg(c, 2).truthy();
    let args = vm.arg(c, 3);
    let args = vm.array_items(&args);
    let f = vm.hold(f);
    let args = args.into_iter().map(|a| vm.hold(a)).collect();
    let w = world(vm);
    let mut wait = Duration::from_secs_f64((ms.clamp(0.0, 2_147_483_647.0)) / 1000.0);
    // Timers that start each other must not keep the computer busy.
    if w.depth > 5 || repeat {
        wait = wait.max(Duration::from_millis(4));
    }
    let id = w.id();
    w.timers.insert(id, Timer { f, args, repeat: repeat.then_some(wait), depth: w.depth });
    if !w.visible && !w.worker {
        wait = wait.max(Duration::from_secs(1));
    }
    w.due.push(Reverse((Instant::now() + wait, id)));
    Ok(num(id as f64))
}

fn clear(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0)?;
    super::clear_timer(vm, id as u64);
    NOTHING
}

fn task(vm: &mut Vm, c: Call) -> Res {
    let f = vm.arg(c, 0);
    let held = vm.hold(f);
    world(vm).tasks.push_back(held);
    NOTHING
}

fn frame(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    w.wants_frame = true;
    w.loader.watch = true;
    NOTHING
}

fn now(vm: &mut Vm, _: Call) -> Res {
    // Coarse on purpose, as in other browsers.
    let t = world(vm).started.elapsed().as_micros() as f64;
    Ok(num((t / 100.0).floor() / 10.0))
}

/// `(number)`: what was loaded for the page after this one, as a flat list of
/// number, address, kind, start, end, status and size.
fn loads(vm: &mut Vm, c: Call) -> Res {
    let after = number(vm, c, 0)? as u64;
    let w = world(vm);
    let time = |t: std::time::Instant| {
        let t = t.saturating_duration_since(w.started).as_micros() as f64;
        num(((t / 100.0).floor() / 10.0).max(0.1))
    };
    let all = w.page.site.loads(w.page.url.as_str(), after);
    let list = all.iter().rev().flat_map(|l| {
        let (number, size) = (num(l.number as f64), num(l.size as f64));
        [number, text_value(&l.url), text_value(l.kind), time(l.start), time(l.end), num(l.status), size]
    });
    let list = list.collect();
    Ok(Value::Obj(vm.new_array(list)))
}

/// What promises wait for, after a listener has run. While scripts of the page
/// are still busy, as after `focus()`, it has to wait for them.
fn jobs(vm: &mut Vm, _: Call) -> Res {
    let own = vm.frames.last().map(|f| f.code.code.source.clone());
    if vm.frames.iter().all(|f| own.as_ref().is_some_and(|o| Arc::ptr_eq(o, &f.code.code.source))) {
        vm.run_jobs();
    }
    NOTHING
}

// ---- Nodes ----

fn is_node(vm: &mut Vm, c: Call) -> Res {
    Ok(Value::Bool(node(vm, c, 0).is_some()))
}

fn listens(vm: &mut Vm, c: Call) -> Res {
    let kind = arg_text(vm, c, 0)?;
    world(vm).listened.insert(kind);
    NOTHING
}

fn is_for_window(kind: &str) -> bool {
    matches!(
        kind,
        "load"
            | "error"
            | "blur"
            | "focus"
            | "resize"
            | "scroll"
            | "hashchange"
            | "beforeunload"
            | "unload"
            | "popstate"
            | "storage"
            | "message"
            | "online"
            | "offline"
            | "pagehide"
            | "pagereveal"
            | "pageswap"
            | "pageshow"
    )
}

fn for_window(vm: &mut Vm, c: Call) -> Res {
    let kind = arg_text(vm, c, 0)?;
    Ok(Value::Bool(is_for_window(&kind)))
}

/// The text of an attribute like `onclick`.
/// Whether some element had a handler for this kind of event in its markup.
fn is_inline(vm: &mut Vm, c: Call) -> Res {
    if world(vm).inline.is_empty() {
        return Ok(Value::Bool(false));
    }
    let kind = arg_text(vm, c, 0)?;
    let inline = &world(vm).inline;
    // Those of drawings have a longer name than their handlers.
    let short = kind.strip_suffix("Event").is_some_and(|k| inline.contains(k));
    Ok(Value::Bool(short || inline.contains(&kind)))
}

/// A node with all above it, and the window behind the document if asked for.
fn path_of(vm: &mut Vm, c: Call) -> Res {
    let to_window = vm.arg(c, 1).truthy();
    let start = node(vm, c, 0);
    let mut out = Vec::new();
    let mut at = start;
    while let Some(n) = at {
        out.push(wrap(vm, n));
        at = world(vm).doc().parent(n);
        if at.is_none() && n == Document::ROOT && to_window {
            out.push(Value::Obj(vm.global));
        }
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn inline(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 1);
    let name = vm.to_str(&v)?;
    let on = node(vm, c, 0);
    let global = Value::Obj(vm.global);
    let is_window = vm.arg(c, 0).strict_eq(&global);
    let w = world(vm);
    if w.inline.is_empty() {
        return Ok(Value::Null);
    }
    let name = name.to_text();
    let kind = &name[2..];
    if !w.inline.contains(kind) {
        return Ok(Value::Null);
    }
    let doc = w.doc();
    let source = match on {
        Some(n) if doc.tag(n) == Some("body") && is_for_window(kind) => None,
        Some(n) => doc.attr(n, &name),
        None if is_window && is_for_window(kind) => doc.find("body").and_then(|b| doc.attr(b, &name)),
        None => None,
    };
    Ok(source.map_or(Value::Null, text_value))
}

fn lists(vm: &mut Vm, c: Call) -> Res {
    let all = [vm.arg(c, 0).as_obj(), vm.arg(c, 1).as_obj(), vm.arg(c, 2).as_obj()];
    world(vm).lists = all;
    NOTHING
}

fn create(vm: &mut Vm, c: Call) -> Res {
    let tag = arg_text(vm, c, 0)?;
    let id = nodes::create(vm, &tag);
    Ok(wrap(vm, id))
}

fn custom(vm: &mut Vm, c: Call) -> Res {
    let name = arg_text(vm, c, 0)?;
    let list = vm.arg(c, 2);
    let watched = vm.array_items(&list).iter().map(|v| vm.display(v).to_ascii_lowercase()).collect();
    if let Some(p) = vm.arg(c, 1).as_obj() {
        world(vm).customs.insert(name, (p, watched));
    }
    NOTHING
}

/// `observe(number, node, what, names)`; without a node nothing is of interest
/// any more.
fn observe(vm: &mut Vm, c: Call) -> Res {
    let (observer, what) = (number(vm, c, 0)? as u32, number(vm, c, 2)? as u8);
    let (node, names) = (node_of(vm, &vm.arg(c, 1)), vm.arg(c, 3));
    let names = match names {
        Value::Obj(_) => Some(vm.array_items(&names).iter().map(|v| vm.display(v).into()).collect()),
        _ => None,
    };
    world(vm).watch(node, Watch { observer, what, names });
    NOTHING
}

fn heard(vm: &mut Vm, _: Call) -> Res {
    world(vm).passing.clear();
    NOTHING
}

fn has_token(vm: &mut Vm, c: Call) -> Res {
    let (id, name, token) = (element(vm, c)?, arg_text(vm, c, 1)?, arg_text(vm, c, 2)?);
    let list = world(vm).doc().attr(id, &name).unwrap_or_default();
    Ok(Value::Bool(crate::css::selector::has_class(list, &token)))
}

fn parse(vm: &mut Vm, c: Call) -> Res {
    let (id, html) = (element(vm, c)?, arg_text(vm, c, 1)?);
    let run = vm.arg(c, 2).truthy();
    let f = nodes::parse(vm, id, &html, run);
    Ok(wrap(vm, f))
}

fn new_document(vm: &mut Vm, c: Call) -> Res {
    let html = arg_text(vm, c, 0)?;
    let parsed = crate::html::parse(&html);
    let w = world(vm);
    let f = w.dom.create_fragment();
    w.documents.insert(f);
    w.dom.import(&parsed, Document::ROOT, f);
    w.note(f, false);
    Ok(wrap(vm, f))
}

fn serialize(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let mut s = String::new();
    nodes::serialize(world(vm), id, true, &mut s);
    Ok(text_value(&s))
}

fn content(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let f = world(vm).content(id);
    Ok(wrap(vm, f))
}

fn controls(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let all = world(vm).controls(id);
    let items = all.into_iter().map(|n| wrap(vm, n)).collect();
    Ok(Value::Obj(vm.new_array(items)))
}

fn current(vm: &mut Vm, _: Call) -> Res {
    let n = world(vm).loader.current;
    Ok(wrap_or_null(vm, n))
}

fn from_parser(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    Ok(Value::Bool(world(vm).loader.started.contains(&id)))
}

fn ordered(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let on = vm.arg(c, 1).truthy();
    let l = &mut world(vm).loader.ordered;
    if on {
        l.insert(id)
    } else {
        l.remove(&id)
    };
    NOTHING
}

fn write(vm: &mut Vm, c: Call) -> Res {
    let html = arg_text(vm, c, 0)?;
    super::load::write(vm, &html);
    NOTHING
}

fn open_document(vm: &mut Vm, _: Call) -> Res {
    super::load::open(vm);
    NOTHING
}

fn close_document(vm: &mut Vm, _: Call) -> Res {
    super::load::close(vm);
    NOTHING
}

fn ready(vm: &mut Vm, _: Call) -> Res {
    use super::load::Ready;
    Ok(text_value(match world(vm).ready {
        Ready::Loading => "loading",
        Ready::Interactive => "interactive",
        Ready::Complete => "complete",
    }))
}

fn named(vm: &mut Vm, c: Call) -> Res {
    if let Some(o) = vm.arg(c, 0).as_obj() {
        nodes::slip_in(vm, o, &nodes::NAMED);
    }
    NOTHING
}

fn form_names(vm: &mut Vm, c: Call) -> Res {
    if let Some(o) = vm.arg(c, 0).as_obj() {
        nodes::slip_in(vm, o, &nodes::FORM);
    }
    NOTHING
}

// ---- Styles ----

fn style_of(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let proto = world(vm).style_proto;
    Ok(Value::Obj(vm.alloc(proto, Kind::Host(&style::STYLE, nodes::here(vm, id.0)))))
}

fn computed(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let pseudo = arg_text(vm, c, 1)?;
    let name = pseudo.trim_start_matches(':');
    let part = style::PSEUDO.iter().position(|p| p.0 == name).map_or(0, |i| i as u32 + 1);
    let proto = world(vm).style_proto;
    let which = nodes::here(vm, id.0 << 4 | part);
    Ok(Value::Obj(vm.alloc(proto, Kind::Host(&style::COMPUTED, which))))
}

fn sheet_text(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let v = vm.arg(c, 1);
    let all = vm.array_items(&v).iter().map(|v| vm.display(v).into()).collect();
    let w = world(vm);
    w.rules.insert(id, all);
    w.sheets_moved(id);
    NOTHING
}

/// `(element, place, rule)`: one more rule there, or with null one less.
fn sheet_rule(vm: &mut Vm, c: Call) -> Res {
    let (id, at) = (element(vm, c)?, number(vm, c, 1)? as usize);
    let rule = if vm.arg(c, 2).is_nullish() { None } else { Some(arg_text(vm, c, 2)?) };
    let w = world(vm);
    let all = w.rules.entry(id).or_default();
    match rule {
        Some(r) if at <= all.len() => all.insert(at, r.into()),
        None if at < all.len() => drop(all.remove(at)),
        _ => {}
    }
    w.sheets_moved(id);
    NOTHING
}

/// `(property, value)`
fn supports_value(vm: &mut Vm, c: Call) -> Res {
    let (name, value) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?);
    Ok(Value::Bool(style::supports(&name, &value)))
}

/// A list of the prelude that must not look like an array.
fn disguise(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    if let Some(o) = v.as_obj() {
        vm.heap.get_mut(o).disguised = true;
    }
    Ok(v)
}

fn is_selector(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    Ok(Value::Bool(world(vm).selector(&text).is_some()))
}

/// Changes of the `style` of this element are told to the prelude.
fn watch_style(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    world(vm).rule_styles.insert(id);
    NOTHING
}

/// A tree uses these sheets, given by their numbers.
fn adopt(vm: &mut Vm, c: Call) -> Res {
    let root = element(vm, c)?;
    let v = vm.arg(c, 1);
    let number = |v: &Value| if let Value::Num(n) = v { Some(*n as u32) } else { None };
    let all: Vec<u32> = vm.array_items(&v).iter().filter_map(number).collect();
    let w = world(vm);
    if w.adopted.get(&root).map_or(&[][..], |l| l) == all {
        return NOTHING;
    }
    if all.is_empty() {
        w.adopted.remove(&root)
    } else {
        w.adopted.insert(root, all)
    };
    made_changed(w, root);
    NOTHING
}

fn made_changed(w: &mut World, root: NodeId) {
    w.traits_changed = true;
    match w.doc().host(root) {
        Some(host) => {
            w.dirty.trees.insert(host);
            w.touch(host);
        }
        None => {
            w.dirty.sheets = true;
            w.changed = true;
        }
    }
}

/// The text of a sheet that a script made.
/// Such a function does not know what it is called for.
fn is_arrow(vm: &mut Vm, c: Call) -> Res {
    let f = vm.arg(c, 0).as_obj().map(|f| vm.heap.kind(f));
    Ok(Value::Bool(matches!(f, Some(Kind::Function(c)) if c.code.code.kind == fastshark_js::ast::FunctionKind::Arrow)))
}

/// `(object, symbol, names)`: getters for what objects of a class keep behind
/// the symbol. `a:b` if it has another name there.
fn fields(vm: &mut Vm, c: Call) -> Res {
    let (o, names) = (vm.arg(c, 0).as_obj(), arg_text(vm, c, 2)?);
    if let (Some(o), Value::Sym(place)) = (o, vm.arg(c, 1)) {
        for n in names.split_ascii_whitespace() {
            let (name, inner) = n.split_once(':').unwrap_or((n, n));
            vm.field(o, place, name, inner);
        }
    }
    NOTHING
}

/// All rules for fonts, one after the other: name, slant, both weights, both
/// widths, letters, `font-display`, address, and how far it is. From now on
/// `fontsCame` is called.
fn font_faces(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    w.fonts_watched = true;
    // What the page shows now asks for its fonts first.
    w.view();
    w.ask_for_missing();
    let mut out = Vec::new();
    for (f, state) in w.page.font_faces() {
        let ranges: Vec<String> = f.ranges.iter().map(|(a, b)| format!("U+{a:X}-{b:X}")).collect();
        let slant = if f.cut.italic { "italic" } else { "normal" };
        out.extend([text_value(&f.name), text_value(slant)]);
        out.extend([f.cut.weight.0, f.cut.weight.1].map(|n| Value::Num(n.into())));
        out.extend([f.cut.width.0, f.cut.width.1].map(|n| Value::Num(n.into())));
        out.extend([&ranges.join(", "), &*f.display, &f.sources[0], state].map(text_value));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// `(address)`: loads the font for the rules with it.
fn want_font(vm: &mut Vm, c: Call) -> Res {
    let source = arg_text(vm, c, 0)?;
    let w = world(vm);
    if let Some(u) = crate::page::resolve(&w.base(), &w.url, &source) {
        w.load(vec![(crate::page::Wanted::Font(source), u)]);
    }
    NOTHING
}

/// `(bytes)`: whether this is a font.
fn is_font(vm: &mut Vm, c: Call) -> Res {
    let bytes = bytes_of(vm, &vm.arg(c, 0)).unwrap_or_default();
    Ok(Value::Bool(crate::text::FontData::new(bytes).is_some()))
}

fn make_sheet(vm: &mut Vm, c: Call) -> Res {
    let (n, text) = (number(vm, c, 0)? as u32, arg_text(vm, c, 1)?);
    let w = world(vm);
    let base = w.base();
    w.made.insert(n, Arc::new(Stylesheet::parse(&text, Some(&base))));
    let users: Vec<NodeId> = w.adopted.iter().filter(|(_, l)| l.contains(&n)).map(|(r, _)| *r).collect();
    users.into_iter().for_each(|r| made_changed(w, r));
    NOTHING
}

/// Cuts a sheet into its rules.
/// `(text, inside of a style rule)`. There, declarations between the rules come
/// as well, with a `;` in front.
fn split_rules(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    let with_own = vm.arg(c, 1).truthy();
    let text = crate::css::syntax::strip_comments(&text);
    let (mut out, mut pos, mut own) = (Vec::new(), 0, String::new());
    while pos < text.len() {
        let end = scan_until(&text, pos, b"{;");
        let is_block = text.as_bytes().get(end) == Some(&b'{');
        let start = text.get(pos..end).unwrap_or_default().trim_start();
        if with_own && !start.starts_with('@') {
            // Values of custom properties may have braces.
            let is_custom = start.starts_with("--") && start.contains(':');
            if !is_block || is_custom {
                let end = if is_custom { scan_until(&text, pos, b";") } else { end };
                own += text.get(pos..end).unwrap_or_default();
                own.push(';');
                pos = end + 1;
                continue;
            }
        }
        if end >= text.len() {
            break;
        }
        let end = if is_block { scan_until(&text, end + 1, b"}") } else { end };
        let rule = text.get(pos..(end + 1).min(text.len())).unwrap_or_default().trim();
        if !rule.is_empty() && rule != ";" {
            let before = std::mem::take(&mut own);
            if before.contains(':') {
                out.push(text_value(&format!(";{before}")));
            }
            out.push(text_value(rule));
        }
        pos = end + 1;
    }
    if own.contains(':') {
        out.push(text_value(&format!(";{own}")));
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn media(vm: &mut Vm, c: Call) -> Res {
    let q = arg_text(vm, c, 0)?;
    let v = world(vm).viewport;
    Ok(Value::Bool(MediaQuery::parse(&q).matches(v)))
}

fn supports(vm: &mut Vm, c: Call) -> Res {
    let q = arg_text(vm, c, 0)?;
    // A declaration may stand there without its brackets.
    Ok(Value::Bool(supports_text(&q) || supports_text(&format!("({q})"))))
}

// ---- Sizes and scrolling ----

fn viewport(vm: &mut Vm, _: Call) -> Res {
    let w = frames::laid_out(vm);
    let all = [w.viewport.width.round(), w.viewport.height.round(), w.scale];
    Ok(numbers(vm, &all))
}

/// The size of the screen, or nothing.
fn screen(vm: &mut Vm, _: Call) -> Res {
    match crate::page::screen() {
        Some((w, h)) => Ok(numbers(vm, &[w.round(), h.round()])),
        None => Ok(Value::Null),
    }
}

/// The part of the prelude that hardly any page needs.
fn webgl(vm: &mut Vm, _: Call) -> Res {
    static CODE: OnceLock<Option<Arc<Code>>> = OnceLock::new();
    kit(vm, "webgl", include_str!("webgl.js"), &CODE)
}

/// Runs such a part, which is only compiled once.
pub fn kit(vm: &mut Vm, name: &str, text: &str, code: &OnceLock<Option<Arc<Code>>>) -> Res {
    let compile = || {
        let source = Source::platform(name, text);
        let code = parser::parse(&source.text(), false).and_then(|p| compiler::compile(&p, source.clone()));
        code.map_err(|e| eprintln!("{name}.js, line {}: {}", source.place(e.pos).0, e.message)).ok()
    };
    match code.get_or_init(compile) {
        Some(code) => vm.run_code(code),
        None => NOTHING,
    }
}

/// `program(text)`: the value of a script that was made of a shader.
fn program(vm: &mut Vm, c: Call) -> Res {
    let text = arg_text(vm, c, 0)?;
    vm.run_script("shader", &text)
}

/// `codeLike(name)`: under this name an object keeps the script that it stands
/// for.
fn code_like(vm: &mut Vm, c: Call) -> Res {
    vm.code_like = Some(vm.to_key(&vm.arg(c, 0))?);
    NOTHING
}

/// `faces(name)`: under this name an object has the getters that some of its
/// properties have to look like.
fn faces(vm: &mut Vm, c: Call) -> Res {
    vm.faces = Some(vm.to_key(&vm.arg(c, 0))?);
    NOTHING
}

fn bounds(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let [x0, y0, x1, y1] = frames::laid_out(vm).measure(id).map_or([0.0; 4], |a| a.rect);
    Ok(numbers(vm, &[x0, y0, x1 - x0, y1 - y0]))
}

fn is_rendered(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    Ok(Value::Bool(frames::laid_out(vm).measure(id).is_some()))
}

/// The element that positions are relative to.
fn offset_parent_of(w: &mut World, id: NodeId) -> Option<NodeId> {
    let styles = w.styles();
    let doc = w.doc();
    styles.get(id).filter(|s| s.position != crate::css::property::Position::Fixed)?;
    std::iter::successors(doc.parent_element(id), |n| doc.parent_element(*n)).find(|n| {
        styles.get(*n).is_some_and(|s| s.contains_absolute())
            || matches!(doc.tag(*n), Some("body" | "td" | "th" | "table"))
    })
}

fn offset_parent(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = frames::laid_out(vm);
    let p = w.measure(id).and_then(|_| offset_parent_of(w, id)).filter(|_| w.doc().tag(id) != Some("body"));
    Ok(wrap_or_null(vm, p))
}

fn offsets(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = frames::laid_out(vm);
    let Some(a) = w.measure(id) else { return Ok(numbers(vm, &[0.0; 4])) };
    let origin = match offset_parent_of(w, id) {
        Some(p) if w.doc().tag(p) != Some("body") || w.styles().get(p).is_some_and(|s| s.is_positioned()) => {
            w.measure(p).map_or((0.0, 0.0), |b| (b.rect[0] + b.borders[3], b.rect[1] + b.borders[0]))
        }
        _ => (0.0, -w.scroll),
    };
    // Without transformations, in whole pixels.
    let all = [a.rect[0] - origin.0, a.rect[1] - origin.1, a.w, a.h].map(f32::round);
    Ok(numbers(vm, &all))
}

fn is_page(w: &World, id: NodeId) -> bool {
    w.doc().tag(id) == Some("html") || w.doc().quirks && w.doc().tag(id) == Some("body")
}

fn client(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = frames::laid_out(vm);
    let all = if is_page(w, id) {
        let l = w.view().layout;
        [0.0, 0.0, w.viewport.width, w.viewport.height, l.width.max(w.viewport.width), l.height]
    } else {
        match w.measure(id) {
            Some(a) if a.is_box => {
                let (x, y) = (a.w - a.borders[1] - a.borders[3], a.h - a.borders[0] - a.borders[2]);
                [a.borders[3], a.borders[0], x, y, a.content.0.max(x), a.content.1.max(y)]
            }
            _ => [0.0; 6],
        }
    };
    Ok(numbers(vm, &all.map(f32::round)))
}

/// Where an element is, which may be in another frame.
fn measured(vm: &mut Vm, e: &Value) -> Option<Area> {
    if let Some(n) = node_of(vm, e) {
        return frames::laid_out(vm).measure(n);
    }
    match vm.heap.kind(e.as_obj()?) {
        Kind::Host(c, id) if std::ptr::eq(*c, &nodes::NODE) && world_of(*id) != vm.realm() => {
            let (n, r) = (NodeId(*id as u32), world_of(*id));
            vm.host_of(r)?;
            vm.in_realm(r, |vm| frames::laid_out(vm).measure(n))
        }
        _ => None,
    }
}

/// `newSizes(elements, sizes)`: for each whose content has another size than
/// noted, its number, width and height of the content and of the box, and the
/// padding before it.
fn new_sizes(vm: &mut Vm, c: Call) -> Res {
    let (elements, sizes) = (vm.array_items(&vm.arg(c, 0)), vm.array_items(&vm.arg(c, 1)));
    let mut out = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        let all = match measured(vm, e) {
            Some(a) => {
                let inside = |s: [f32; 4], x: usize, y: usize| s[x] + s[y];
                let w = a.w - inside(a.borders, 1, 3) - inside(a.padding, 1, 3);
                let h = a.h - inside(a.borders, 0, 2) - inside(a.padding, 0, 2);
                [w.max(0.0), h.max(0.0), a.w, a.h, a.padding[3], a.padding[0]]
            }
            None => [0.0; 6],
        };
        let is_same =
            |k: usize| matches!(sizes.get(2 * i + k), Some(Value::Num(n)) if num(all[k]).strict_eq(&Value::Num(*n)));
        if !(is_same(0) && is_same(1)) {
            out.push(Value::from(i));
            out.extend(all.iter().map(|v| num(*v)));
        }
    }
    Ok(Value::Obj(vm.new_array(out)))
}

/// `overlaps(elements, steps, left, top, right, bottom, thresholds)`: for each
/// that has passed another number of thresholds than noted, its number, the
/// new number of them, the part that is inside, and where it is.
fn overlaps(vm: &mut Vm, c: Call) -> Res {
    let (elements, steps) = (vm.array_items(&vm.arg(c, 0)), vm.array_items(&vm.arg(c, 1)));
    let number_of = |v: &Value| if let Value::Num(n) = v { Some(*n) } else { None };
    let limits: Vec<f64> = vm.array_items(&vm.arg(c, 6)).iter().filter_map(number_of).collect();
    let mut root = [0.0; 4];
    for (i, r) in root.iter_mut().enumerate() {
        *r = number(vm, c, 2 + i)?;
    }
    let mut out = Vec::new();
    for (i, e) in elements.iter().enumerate() {
        let shown = measured(vm, e).map(|a| a.rect.map(f64::from));
        let [x0, y0, x1, y1] = shown.unwrap_or_default();
        let (x, y) = (x1.min(root[2]) - x0.max(root[0]), y1.min(root[3]) - y0.max(root[1]));
        let hit = shown.is_some() && x >= 0.0 && y >= 0.0;
        let area = (x1 - x0) * (y1 - y0);
        let ratio = match hit {
            true if area > 0.0 => x * y / area,
            true => 1.0,
            false => 0.0,
        };
        let step = if hit { limits.iter().filter(|l| ratio >= **l).count() as f64 } else { -1.0 };
        if steps.get(i).and_then(number_of) != Some(step) {
            out.push(Value::from(i));
            out.extend([step, ratio, x0, y0, x1 - x0, y1 - y0].map(Value::Num));
        }
    }
    Ok(Value::Obj(vm.new_array(out)))
}

fn scrolled(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0);
    let w = frames::laid_out(vm);
    let (x, y) = match id {
        Some(n) if !is_page(w, n) => {
            if w.scrolls.contains_key(&n) {
                w.view(); // the contents may be shorter now
            }
            w.scrolls.get(&n).copied().unwrap_or_default()
        }
        _ => (-crate::layout::left_of(&w.scrolls), w.scroll),
    };
    Ok(numbers(vm, &[x, y]))
}

pub fn scroll_box(w: &mut World, n: NodeId, x: Option<f32>, y: Option<f32>) {
    let Some(a) = w.measure(n).filter(|a| a.is_box) else { return };
    let scrolls = w.styles().get(n).is_some_and(|s| s.moves);
    if !scrolls {
        return;
    }
    let room = a.scroll_room();
    let fixed = w.styles().get(n).map(|s| s.overflow.map(|o| o == Overflow::Clip)).unwrap_or_default();
    let (x, y) = (x.filter(|_| !fixed[0]), y.filter(|_| !fixed[1]));
    let old = w.scrolls.get(&n).copied().unwrap_or_default();
    let new = (x.unwrap_or(old.0).clamp(0.0, room.0), y.unwrap_or(old.1).clamp(0.0, room.1));
    if new != old {
        w.scrolls.insert(n, new);
        if w.trying {
            w.boxes = None;
            return;
        }
        w.show();
        (w.sink)(Output::ScrollBox(n, new));
        w.scrolled(n);
    }
}

/// Whether scrolling only finds out where it would lead.
fn try_scrolling(vm: &mut Vm, c: Call) -> Res {
    world(vm).trying = vm.arg(c, 0).truthy();
    NOTHING
}

/// The number of a node, which tells the layout what a popover belongs to.
fn number_of(vm: &mut Vm, c: Call) -> Res {
    Ok(node(vm, c, 0).map_or(Value::Null, |n| Value::Num(f64::from(n.0))))
}

/// `(element or nothing for the page, x, y, how it comes to rest)`: 0 not at
/// all, 1 at the nearest place, 2 at the next one in this direction.
fn scroll_to(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0);
    let (mut x, mut y) = (optional(vm, c, 1)?, optional(vm, c, 2)?);
    let how = optional(vm, c, 3)?.unwrap_or(0.0) as u8;
    let w = frames::laid_out(vm);
    if how > 0 {
        let n = id.filter(|n| !is_page(w, *n)).unwrap_or(Document::ROOT);
        let old = w.place_of(n);
        let to = (x.unwrap_or(old.0), y.unwrap_or(old.1));
        let new = w.at_rest(n, to, how > 1);
        x = if new.0 == to.0 { x } else { Some(new.0) };
        y = if new.1 == to.1 { y } else { Some(new.1) };
    }
    match id {
        Some(n) if !is_page(w, n) => scroll_box(w, n, x, y),
        _ => {
            if let Some(y) = y {
                w.scroll_to(y);
            }
            if let Some(x) = x {
                w.slide_to(x);
            }
        }
    }
    NOTHING
}

pub(super) fn into_view(w: &mut World, id: NodeId, place: f32, nearest: bool) {
    // Boxes around it first, from the inside out.
    let doc = w.dom.doc.clone();
    for p in std::iter::successors(doc.parent_element(id), |n| doc.parent_element(*n)) {
        if w.styles().get(p).is_some_and(|s| s.moves)
            && !is_page(w, p)
            && let (Some(a), Some(b)) = (w.measure(id), w.measure(p))
        {
            let old = w.scrolls.get(&p).copied().unwrap_or_default().1;
            let inside = a.rect[1] >= b.rect[1] && a.rect[3] <= b.rect[3];
            if !(nearest && inside) {
                let free = (b.rect[3] - b.rect[1]) - (a.rect[3] - a.rect[1]);
                scroll_box(w, p, None, Some(old + a.rect[1] - b.rect[1] - free * place));
            }
        }
    }
    let Some(a) = w.measure(id) else { return };
    let height = w.viewport.height;
    if nearest && a.rect[1] >= 0.0 && a.rect[3] <= height {
        return;
    }
    let place = if nearest && a.rect[3] > height { 1.0 } else { place };
    let y = w.scroll + a.rect[1] - (height - (a.rect[3] - a.rect[1])) * place;
    w.scroll_to(y);
}

fn scroll_into_view(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let place = number(vm, c, 1)? as f32;
    let nearest = vm.arg(c, 2).truthy();
    into_view(world(vm), id, place, nearest);
    NOTHING
}

fn element_at(vm: &mut Vm, c: Call) -> Res {
    let (x, y) = (number(vm, c, 0)? as f32, number(vm, c, 1)? as f32);
    let w = frames::laid_out(vm);
    if x < 0.0 || y < 0.0 || x > w.viewport.width || y > w.viewport.height {
        return Ok(Value::Null);
    }
    let v = w.view();
    let doc = w.doc();
    let hit = v.layout.hit(x, y, w.scroll, &w.scrolls).node;
    let found = hit.and_then(|n| doc.upwards(n).find(|n| doc.is_element(*n)));
    let found = found.or_else(|| doc.find("html"));
    Ok(wrap_or_null(vm, found))
}

/// `(element, x, y)`: the text in it that is closest to a point, and where in it.
fn caret_from(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let (x, y) = (number(vm, c, 1)? as f32, number(vm, c, 2)? as f32);
    let w = frames::laid_out(vm);
    let v = w.view();
    let doc = w.doc();
    let text = v.text(w.scroll, &w.scrolls);
    let set = |n: NodeId| doc.attr(n, "contenteditable").map(|v| !v.eq_ignore_ascii_case("false"));
    let is_free = doc.upwards(id).find_map(set).unwrap_or(false);
    let belongs = |n: NodeId| {
        // Not what stands apart in a text that can be changed.
        let mut way = doc.upwards(n).take_while(|n| *n != id);
        doc.upwards(n).any(|n| n == id) && !(is_free && way.any(|n| set(n) == Some(false)))
    };
    let place = v.with_fonts(&w.engine, |f| text.at_in(x, y, f, belongs));
    let Some(s) = place.map(|p| text.spot(p, doc)) else { return Ok(Value::Null) };
    let node = wrap_or_null(vm, Some(s.node));
    Ok(Value::Obj(vm.new_array(vec![node, num(s.offset as f64)])))
}

/// `[name, first node, offset, last node, offset, …]`: the text that is marked.
fn mark(vm: &mut Vm, c: Call) -> Res {
    const MAX_MARKS: usize = 20_000;
    let list = vm.array_items(&vm.arg(c, 0));
    let mut new = Vec::new();
    for l in list.as_chunks::<5>().0.iter().take(MAX_MARKS) {
        let name = vm.to_str(&l[0])?.to_text();
        let spot = |n: &Value, o: &Value| {
            let offset = if let Value::Num(o) = o { *o as usize } else { 0 };
            node_of(vm, n).map(|node| crate::select::Spot { node, offset })
        };
        if let (Some(from), Some(to)) = (spot(&l[1], &l[2]), spot(&l[3], &l[4])) {
            new.push(crate::select::Marked { how: Pseudo::highlight(&name), from, to });
        }
    }
    let w = world(vm);
    if w.marked != new {
        (w.marked, w.view, w.changed) = (new, None, true);
    }
    NOTHING
}

/// The largest thing on the screen: element, size, and whether it is a picture.
fn largest(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let v = w.view();
    let scroll = (-crate::layout::left_of(&w.scrolls), w.scroll);
    let Some((n, size, is_picture)) = crate::select::largest(&v.layout, scroll, &w.scrolls) else {
        return Ok(Value::Null);
    };
    let node = wrap_or_null(vm, Some(n));
    Ok(Value::Obj(vm.new_array(vec![node, num(size), Value::Bool(is_picture)])))
}

/// The text as it is shown: without hidden parts, with the breaks between blocks.
fn inner_text(vm: &mut Vm, c: Call) -> Res {
    use crate::css::property::{Display, WhiteSpace};
    let id = element(vm, c)?;
    let w = world(vm);
    if !w.is_connected(id) {
        let s = w.doc().text_content(id);
        return Ok(text_value(&s));
    }
    let styles = w.styles();
    fn walk(doc: &Document, styles: &crate::style::StyleTree, n: NodeId, out: &mut String, keep: bool) {
        for c in doc.children(n) {
            if let Some(t) = doc.text(c) {
                if keep {
                    out.push_str(t);
                    continue;
                }
                for ch in t.chars() {
                    let space = matches!(ch, ' ' | '\n' | '\t' | '\r');
                    if !space {
                        out.push(ch);
                    } else if !out.ends_with([' ', '\n']) && !out.is_empty() {
                        out.push(' ');
                    }
                }
                continue;
            }
            let Some(s) = styles.get(c).filter(|s| s.display != Display::None) else { continue };
            if doc.tag(c) == Some("br") {
                out.push('\n');
                continue;
            }
            let block = !s.display.is_inline_level() && !matches!(s.display, Display::Contents | Display::TableCell);
            let lines = if doc.tag(c) == Some("p") { 2 } else { 1 };
            let end = |out: &mut String| {
                while out.ends_with(' ') {
                    out.pop();
                }
                let there = out.chars().rev().take_while(|c| *c == '\n').count();
                if !out.is_empty() {
                    (there..lines).for_each(|_| out.push('\n'));
                }
            };
            if block {
                end(out);
            }
            walk(doc, styles, c, out, matches!(s.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap));
            if block {
                end(out);
            } else if s.display == Display::TableCell && doc.next_element(c).is_some() {
                out.push('\t');
            }
        }
    }
    let mut out = String::new();
    let keep = styles.get(id).is_some_and(|s| matches!(s.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap));
    walk(w.doc(), &styles, id, &mut out, keep);
    Ok(text_value(if keep { &out } else { out.trim_matches([' ', '\n']) }))
}

// ---- Form fields ----

fn value(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = world(vm);
    let s = w.session.state.value(&w.dom.doc, id);
    Ok(text_value(&s))
}

fn set_value(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let v = if matches!(vm.arg(c, 1), Value::Null) { None } else { Some(arg_text(vm, c, 1)?) };
    let w = world(vm);
    if v.as_deref() == Some(&w.session.state.value(&w.dom.doc, id)) && w.doc().tag(id) != Some("select") {
        return NOTHING;
    }
    let state = Arc::make_mut(&mut w.session.state);
    match &v {
        Some(v) => state.set(id, "value", Some(v.clone())),
        None => state.unset(id, "value"),
    }
    if let Some(f) = w.session.field.as_mut().filter(|f| f.node == id) {
        f.text.set(v.as_deref().unwrap_or_default());
        let state = Arc::make_mut(&mut w.session.state);
        (state.caret, state.anchor) = (f.text.cursor, f.text.anchor);
    }
    w.state_changed();
    NOTHING
}

/// Finds what the address points to, for `:target`.
fn aim(vm: &mut Vm, _: Call) -> Res {
    take_aim(world(vm));
    NOTHING
}

fn take_aim(w: &mut World) {
    let to = w.url.fragment().filter(|f| !f.is_empty()).map(str::to_string).and_then(|name| {
        let plain = String::from_utf8_lossy(&crate::net::percent_decode(&name)).into_owned();
        let doc = &w.dom.doc;
        let is = |n: &NodeId, name: &str| {
            doc.attr(*n, "id") == Some(name) || doc.tag(*n) == Some("a") && doc.attr(*n, "name") == Some(name)
        };
        let find = |name: &str| doc.descendants(Document::ROOT).find(|n| is(n, name));
        find(&name).or_else(|| find(&plain))
    });
    let mut state = w.session.state.clone();
    Arc::make_mut(&mut state).aim(to);
    if *state != *w.session.state {
        w.session.state = state;
        w.state_changed();
    }
}

fn known_flag(name: &str) -> Option<&'static str> {
    ["checked", "selected", "open"].into_iter().find(|n| *n == name)
}

fn flag(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (element(vm, c)?, arg_text(vm, c, 1)?);
    let w = world(vm);
    Ok(Value::Bool(w.session.state.attr(&w.dom.doc, id, &name).is_some()))
}

fn set_flag(vm: &mut Vm, c: Call) -> Res {
    let (id, name) = (element(vm, c)?, arg_text(vm, c, 1)?);
    let on = vm.arg(c, 2).truthy();
    if let Some(name) = known_flag(&name) {
        let w = world(vm);
        if w.session.state.attr(&w.dom.doc, id, name).is_some() != on {
            Arc::make_mut(&mut w.session.state).set(id, name, on.then(String::new));
            w.state_changed();
        }
    }
    NOTHING
}

fn selected(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = world(vm);
    let doc = &w.dom.doc;
    // Nothing chosen on purpose.
    if w.session.state.attr(doc, id, "value") == Some("") && doc.attr(id, "value").is_none() {
        let any = doc.descendants(id).any(|n| w.session.state.attr(doc, n, "selected").is_some());
        if !any {
            return Ok(num(-1.0));
        }
    }
    let chosen = w.session.state.selected(doc, id);
    let mut options = doc.descendants(id).filter(|n| doc.tag(*n) == Some("option"));
    let i = chosen.and_then(|s| options.position(|o| o == s));
    Ok(num(i.map_or(-1.0, |i| i as f64)))
}

/// What a field shows that is not its value.
fn shown(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let name = if arg_text(vm, c, 1)? == "draft" { "draft" } else { "chosen" };
    let v = if matches!(vm.arg(c, 2), Value::Null) { None } else { Some(arg_text(vm, c, 2)?) };
    let w = world(vm);
    let state = Arc::make_mut(&mut w.session.state);
    match v {
        Some(v) => state.set(id, name, Some(v)),
        None => state.unset(id, name),
    }
    w.state_changed();
    NOTHING
}

/// Asks the user for files; they come with `Input::Chosen`.
fn choose_files(vm: &mut Vm, c: Call) -> Res {
    let accept = arg_text(vm, c, 0)?;
    let many = vm.arg(c, 1).truthy();
    (world(vm).sink)(Output::Choose { accept, many });
    NOTHING
}

/// The list of options that is open now.
fn choice(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0);
    world(vm).choice = id;
    NOTHING
}

fn reset(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = world(vm);
    let doc = w.dom.doc.clone();
    Arc::make_mut(&mut w.session.state).toggle(&doc, id, Control::Reset);
    w.state_changed();
    NOTHING
}

fn units(s: &str, byte: usize) -> usize {
    s.get(..byte).unwrap_or(s).encode_utf16().count()
}

fn byte_at(s: &str, unit: usize) -> usize {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        if n >= unit {
            return i;
        }
        n += c.len_utf16();
    }
    s.len()
}

fn caret(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let (end, direction) = (vm.arg(c, 1).truthy(), vm.arg(c, 2).truthy());
    let w = world(vm);
    let at = match &w.session.field {
        f if direction => {
            return Ok(Value::Bool(f.as_ref().is_some_and(|f| f.node == id && f.text.cursor < f.text.anchor)));
        }
        Some(f) if f.node == id => {
            let range = f.text.selection();
            units(&f.text.text, if end { range.end } else { range.start })
        }
        _ => w.session.state.value(&w.dom.doc, id).encode_utf16().count(),
    };
    Ok(num(at as f64))
}

fn set_caret(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let end = number(vm, c, 1)?.max(0.0) as usize;
    let start = optional(vm, c, 2)?.map(|s| s.max(0.0) as usize);
    let w = world(vm);
    if let Some(f) = w.session.field.as_mut().filter(|f| f.node == id) {
        let (start, end) = (start.map(|s| byte_at(&f.text.text, s)), byte_at(&f.text.text, end));
        f.text.go(start.unwrap_or(end), false);
        f.text.go(end, true);
        let state = Arc::make_mut(&mut w.session.state);
        (state.caret, state.anchor) = (f.text.cursor, f.text.anchor);
        w.state_changed();
    }
    NOTHING
}

fn focus(vm: &mut Vm, c: Call) -> Res {
    let id = node(vm, c, 0);
    let stay = vm.arg(c, 1).truthy();
    move_focus(vm, id);
    if let Some(n) = id.filter(|_| !stay) {
        into_view(world(vm), n, 0.5, true);
    }
    NOTHING
}

fn focused(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let n = w.session.state.focus.filter(|n| w.is_connected(*n));
    Ok(wrap_or_null(vm, n))
}

/// The address of the file that a picture shows.
fn image_address(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = world(vm);
    let found = image_source(w.doc(), id, w.viewport).and_then(|s| super::resolve(&w.base(), &w.url, s));
    Ok(text_value(found.as_ref().map_or("", Url::as_str)))
}

/// `[complete, width, height]` of a picture.
fn image(vm: &mut Vm, c: Call) -> Res {
    let id = element(vm, c)?;
    let w = world(vm);
    let dots = f64::from(image_density(w.doc(), id, w.viewport));
    let Some(src) = image_source(w.doc(), id, w.viewport) else {
        let items = vec![Value::Bool(true), num(0.0), num(0.0)];
        return Ok(Value::Obj(vm.new_array(items)));
    };
    let (done, x, y) = match w.page.image(src) {
        Some(i) => (true, (f64::from(i.width) / dots).round(), (f64::from(i.height) / dots).round()),
        None => (w.page.image_failed(src), 0.0, 0.0),
    };
    let items = vec![Value::Bool(done), num(x), num(y)];
    Ok(Value::Obj(vm.new_array(items)))
}

// ---- The window ----

fn say(vm: &mut Vm, c: Call) -> Res {
    let m = arg_text(vm, c, 0)?;
    (world(vm).sink)(Output::Message(m));
    NOTHING
}

fn copy(vm: &mut Vm, c: Call) -> Res {
    let words = |vm: &mut Vm, i| if vm.arg(c, i).is_nullish() { Ok(None) } else { arg_text(vm, c, i).map(Some) };
    let (text, html) = (words(vm, 0)?, words(vm, 1)?);
    let picture = bytes_of(vm, &vm.arg(c, 2));
    let size = (number(vm, c, 3)? as u32, number(vm, c, 4)? as u32);
    (world(vm).sink)(Output::Copy(Clip { text, html, picture: picture.map(|p| (size, p)) }));
    NOTHING
}

fn log(vm: &mut Vm, c: Call) -> Res {
    let (level, text) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?);
    (world(vm).sink)(Output::Log { level, text });
    NOTHING
}

fn reload(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    if w.above.is_none() {
        (w.sink)(Output::Reload);
        return NOTHING;
    }
    let (referrer, reload) = (w.referrer.clone(), true);
    let to = Navigation { referrer, reload, ..w.url.clone().into() };
    frames::go_instead(vm, to);
    NOTHING
}

fn close(vm: &mut Vm, _: Call) -> Res {
    (world(vm).sink)(Output::Close);
    NOTHING
}

fn go(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0)?;
    (world(vm).sink)(Output::Go(n as isize));
    NOTHING
}

fn dialog(vm: &mut Vm, c: Call) -> Res {
    let (kind, text, value) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?, arg_text(vm, c, 2)?);
    let kind = match kind.as_str() {
        "alert" => DialogKind::Alert,
        "confirm" => DialogKind::Confirm,
        _ => DialogKind::Prompt,
    };
    let (answer, wait) = channel();
    let w = world(vm);
    // The page behind the question should be up to date.
    w.show();
    (w.sink)(Output::Dialog { kind, text, value, answer });
    let result = wait.recv().ok().flatten();
    vm.restart_clock();
    Ok(result.map_or(Value::Null, |s| text_value(&s)))
}

fn has_focus(vm: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(world(vm).focused.0))
}

fn visible(vm: &mut Vm, _: Call) -> Res {
    Ok(Value::Bool(world(vm).visible))
}

fn history_length(vm: &mut Vm, _: Call) -> Res {
    Ok(num(world(vm).history as f64))
}

fn cookie(vm: &mut Vm, _: Call) -> Res {
    let w = world(vm);
    let s = w.engine.net.cookies_for_scripts(&w.url, &w.page.site.partition);
    Ok(text_value(&s))
}

fn set_cookie(vm: &mut Vm, c: Call) -> Res {
    let s = arg_text(vm, c, 0)?;
    let w = world(vm);
    w.engine.net.set_cookie_by_script(&s, &w.url, &w.page.site.partition);
    NOTHING
}

// ---- Requests ----

fn read_request(vm: &mut Vm, c: Call) -> Res<(Url, impl FnOnce(&Url, &str) -> Job + Send + use<>)> {
    let (address, method) = (arg_text(vm, c, 0)?, arg_text(vm, c, 1)?);
    let Ok(url) = Url::parse(&address) else { return Err(vm.type_error("Invalid URL")) };
    let v = vm.arg(c, 2);
    let flat: Vec<String> = vm.array_items(&v).iter().map(|v| vm.display(v)).collect();
    let headers = flat.chunks_exact(2).map(|p| (p[0].clone(), p[1].clone())).collect();
    let v = vm.arg(c, 3);
    let body = bytes_of(vm, &v);
    let credentials = match arg_text(vm, c, 4)?.as_str() {
        "omit" => Credentials::Omit,
        "include" => Credentials::Include,
        _ => Credentials::SameOrigin,
    };
    let (cors, same_origin) = (vm.arg(c, 5).truthy(), vm.arg(c, 7).truthy());
    let mut manner = Manner::default();
    let v = vm.arg(c, 9);
    let wishes = vm.array_items(&v);
    manner.asks = wishes.get(4).is_some_and(Value::truthy);
    if let [redirect, cache, policy, referrer, ..] = &wishes[..] {
        manner.redirect = match vm.display(redirect).as_str() {
            "error" => Redirect::Error,
            "manual" => Redirect::Manual,
            _ => Redirect::Follow,
        };
        manner.cache = match vm.display(cache).as_str() {
            "no-store" => CacheMode::NoStore,
            "reload" => CacheMode::Reload,
            "no-cache" => CacheMode::NoCache,
            "force-cache" => CacheMode::ForceCache,
            "only-if-cached" => CacheMode::OnlyIfCached,
            _ => CacheMode::Default,
        };
        manner.policy = ReferrerPolicy::parse(&vm.display(policy)).unwrap_or_default();
        let referrer = vm.display(referrer);
        manner.no_referrer = referrer.is_empty();
        manner.referrer = Url::parse(&referrer).ok();
    }
    if vm.arg(c, 6).truthy() {
        manner.cache = CacheMode::NoStore;
    }
    let target = url.clone();
    let blocked = !world(vm).page.rules.allows(What::Connect, &url);
    Ok((url, move |page: &Url, partition: &str| Job {
        url: target,
        method,
        headers,
        body,
        credentials,
        cors: cors || same_origin,
        same_origin,
        blocked,
        manner,
        page: page.clone(),
        partition: partition.into(),
    }))
}

/// A request on its way to another thread.
struct Job {
    url: Url,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    credentials: Credentials,
    cors: bool,
    same_origin: bool,
    /// The page itself forbids it.
    blocked: bool,
    manner: Manner,
    page: Url,
    partition: String,
}

/// A request that is under way.
pub struct Asked {
    /// The function that is told.
    pub callback: usize,
    brake: Brake,
    unread: Arc<Unread>,
}

impl Drop for Asked {
    fn drop(&mut self) {
        self.brake.pull();
        // Nobody may be between looking at the brake and going to sleep.
        drop(self.unread.bytes.lock());
        self.unread.room.notify_all();
    }
}

/// Bytes that have arrived and that the page has not taken yet.
#[derive(Default)]
struct Unread {
    bytes: Mutex<usize>,
    room: Condvar,
}

/// With more than this the server has to wait.
const MAX_UNREAD: usize = 2 << 20;

impl Job {
    fn is_refused(&self) -> bool {
        self.blocked || self.same_origin && self.url.origin() != self.page.origin() && self.url.scheme() != "data"
    }

    fn fetch(&self, brake: Brake) -> Fetch<'_> {
        Fetch {
            url: self.url.clone(),
            method: self.method.clone(),
            headers: self.headers.clone(),
            body: self.body.clone(),
            credentials: self.credentials,
            cors: self.cors,
            page: &self.page,
            partition: &self.partition,
            manner: self.manner.clone(),
            brake,
        }
    }

    /// `client` is missing for a service worker, which gets no answers from
    /// itself.
    fn run(self, engine: &crate::Engine, client: Option<u64>) -> Result<Fetched, String> {
        if self.is_refused() {
            return Err("másik webhely".into());
        }
        let f = self.fetch(Brake::default());
        let (mut head, mut body) = (None, Vec::new());
        let served = client.zip(engine.me()).and_then(|(c, me)| {
            engine.services.fetch(&me, Who::Client(c), &f, &mut |part| {
                match part {
                    Flow::Head(h) => head = Some(h),
                    Flow::Data(d) => body = d,
                }
                true
            })
        });
        match served {
            Some(r) => r.and_then(|()| Ok(Fetched { body, ..*head.ok_or("nem jött válasz")? })),
            None => engine.net.fetch_whole(&f),
        }
    }

    /// Tells the page about every part as it arrives.
    fn flow(
        self,
        engine: &crate::Engine,
        client: Option<u64>,
        id: u64,
        tx: &super::Inbox,
        brake: &Brake,
        unread: &Unread,
    ) {
        let result = if self.is_refused() {
            Err("másik webhely".into())
        } else {
            let mut sink = |part| {
                if let Flow::Data(d) = &part {
                    let mut n = unread.bytes.lock().unwrap_or_else(PoisonError::into_inner);
                    while *n > MAX_UNREAD && !brake.is_pulled() {
                        n = unread.room.wait(n).unwrap_or_else(PoisonError::into_inner);
                    }
                    *n += d.len();
                }
                let _ = tx.send(Msg::Flow { id, part: Ok(Some(part)) });
                !brake.is_pulled()
            };
            let f = self.fetch(brake.clone());
            match client {
                Some(c) => engine.fetch(Who::Client(c), &f, &mut sink),
                None => engine.net.fetch(&f, &mut sink),
            }
        };
        let _ = tx.send(Msg::Flow { id, part: result.map(|()| None) });
    }
}

/// Files that a script made itself.
fn own_object(w: &World, url: &Url) -> Option<Fetched> {
    let (kind, body) = w.file(url)?;
    Some(Fetched {
        url: url.clone(),
        redirected: false,
        status: 200,
        status_text: "OK".into(),
        headers: vec![("content-length".into(), body.len().to_string()), ("content-type".into(), kind)],
        body,
        kind: Answered::Basic,
    })
}

fn request(vm: &mut Vm, c: Call) -> Res {
    let (url, job) = read_request(vm, c)?;
    let f = vm.arg(c, 8);
    let callback = vm.hold(f);
    let w = world(vm);
    let id = w.id();
    let (brake, unread) = (Brake::default(), Arc::new(Unread::default()));
    w.requests.insert(id, Asked { callback, brake: brake.clone(), unread: unread.clone() });
    if let Some(mut r) = own_object(w, &url) {
        let body = std::mem::take(&mut r.body);
        for part in [Some(Flow::Head(Box::new(r))), Some(Flow::Data(body)), None] {
            let _ = w.inbox.send(Msg::Flow { id, part: Ok(part) });
        }
        return Ok(num(id as f64));
    }
    let job = job(&w.url, &w.page.site.partition);
    let (engine, client) = (w.engine.clone(), w.client());
    w.background(move |tx| job.flow(&engine, client, id, &tx, &brake, &unread));
    Ok(num(id as f64))
}

/// `(what, number, text, voice, rate, pitch, volume)`: whether there is anybody
/// who could speak.
fn speech(vm: &mut Vm, c: Call) -> Res {
    use speech::{Action as A, Say};
    let act = match arg_text(vm, c, 0)?.as_str() {
        "say" => A::Say(Say {
            id: number(vm, c, 1)? as u32,
            text: arg_text(vm, c, 2)?,
            voice: arg_text(vm, c, 3)?,
            rate: number(vm, c, 4)? as f32,
            pitch: number(vm, c, 5)? as f32,
            volume: number(vm, c, 6)? as f32,
        }),
        "stop" => A::Stop,
        "pause" => A::Pause,
        "resume" => A::Resume,
        _ => A::Voices,
    };
    let w = world(vm);
    if w.speaker.is_none()
        && let Some(s) = &w.engine.speech
    {
        let inbox = Mutex::new(w.inbox.clone());
        let tell = move |e| {
            let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Speech(e));
        };
        w.speaker = Some(s.open(Box::new(tell)));
    }
    let speaker = w.speaker.as_ref();
    speaker.into_iter().for_each(|s| s.act(act.clone()));
    Ok(Value::Bool(speaker.is_some()))
}

pub fn speech_event(vm: &mut Vm, e: speech::Event) {
    use speech::Event as E;
    vm.enter(|vm| {
        let n = |v: u32| num(f64::from(v));
        let args = match e {
            E::Voices(all) => {
                let mut flat = Vec::with_capacity(all.len() * 3);
                for v in all {
                    flat.extend([text_value(&v.name), text_value(&v.language), Value::Bool(v.is_default)]);
                }
                vec![text_value("voices"), Value::Obj(vm.new_array(flat))]
            }
            E::Started(id) => vec![text_value("start"), n(id)],
            E::Word(id, at, length) => vec![text_value("word"), n(id), n(at), n(length)],
            E::Ended(id) => vec![text_value("end"), n(id)],
            E::Failed(id) => vec![text_value("error"), n(id)],
        };
        if let Err(e) = super::hook(vm, "speechEvent", &args) {
            super::report(vm, e);
        }
    });
}

/// `(address, protocols)`: the number of the connection.
fn socket(vm: &mut Vm, c: Call) -> Res {
    let Ok(url) = Url::parse(&arg_text(vm, c, 0)?) else { return Err(vm.type_error("Invalid URL")) };
    let v = vm.arg(c, 1);
    let protocols = vm.array_items(&v).iter().map(|v| vm.display(v)).collect();
    let w = world(vm);
    let id = w.id();
    let inbox = Mutex::new(w.inbox.clone());
    let tell = move |e| {
        let _ = inbox.lock().unwrap_or_else(PoisonError::into_inner).send(Msg::Socket(id, e));
    };
    if !w.page.rules.allows(What::Connect, &url) {
        w.barred.insert(id);
        tell(crate::socket::Event::Closed { code: 1006, reason: String::new(), clean: false });
        return Ok(num(id as f64));
    }
    let on = Listener { tell: Box::new(tell), waiting: Box::new(|| 0) };
    let line =
        w.engine.net.connect(Connect { url, page: w.url.clone(), protocols, way: None }, &w.page.site.partition, on);
    w.sockets.insert(id, line);
    Ok(num(id as f64))
}

/// `(connection, text or bytes)`
fn socket_send(vm: &mut Vm, c: Call) -> Res {
    let (id, v) = (number(vm, c, 0)? as u64, vm.arg(c, 1));
    let a = match bytes_of(vm, &v) {
        Some(b) => Action::Data(b),
        None => Action::Text(arg_text(vm, c, 1)?),
    };
    if let Some(s) = world(vm).sockets.get(&id) {
        s.act(a);
    }
    NOTHING
}

/// `(connection, code, reason)`
fn socket_close(vm: &mut Vm, c: Call) -> Res {
    let (id, code) = (number(vm, c, 0)? as u64, vm.arg(c, 1));
    let code = if let Value::Num(n) = code { Some(n as u16) } else { None };
    let reason = arg_text(vm, c, 2)?;
    if let Some(s) = world(vm).sockets.get(&id) {
        s.act(Action::Close(code, reason));
    }
    NOTHING
}

pub fn socket_event(vm: &mut Vm, id: u64, e: socket::Event) {
    use socket::Event as E;
    if !world(vm).sockets.contains_key(&id) && !world(vm).barred.remove(&id) {
        return;
    }
    vm.enter(|vm| {
        let (kind, args) = match e {
            E::Open { protocol } => ("open", vec![text_value(&protocol)]),
            E::Text(t) => ("message", vec![text_value(&t)]),
            E::Data(d) => ("message", vec![buffer(vm, d)]),
            E::Sent(n) => ("sent", vec![num(n as f64)]),
            E::Closed { code, reason, clean } => {
                world(vm).sockets.remove(&id);
                ("close", vec![num(f64::from(code)), text_value(&reason), Value::Bool(clean)])
            }
            E::News(_) => return,
        };
        let args: Vec<Value> = [num(id as f64), text_value(kind)].into_iter().chain(args).collect();
        if let Err(e) = super::hook(vm, "socketEvent", &args) {
            super::report(vm, e);
        }
    });
}

fn cancel(vm: &mut Vm, c: Call) -> Res {
    let id = number(vm, c, 0)? as u64;
    if let Some(a) = world(vm).requests.remove(&id) {
        vm.release(a.callback);
    }
    NOTHING
}

/// `(request, bytes)`: the page has taken so many.
fn took(vm: &mut Vm, c: Call) -> Res {
    let (id, n) = (number(vm, c, 0)? as u64, number(vm, c, 1)? as usize);
    if let Some(a) = world(vm).requests.get(&id) {
        let mut bytes = a.unread.bytes.lock().unwrap_or_else(PoisonError::into_inner);
        *bytes = bytes.saturating_sub(n);
        a.unread.room.notify_all();
    }
    NOTHING
}

pub fn flowed(vm: &mut Vm, id: u64, part: Result<Option<Flow>, String>) {
    let ends = !matches!(part, Ok(Some(_)));
    let w = world(vm);
    let Some(f) = w.requests.get(&id).map(|a| a.callback) else { return };
    if ends {
        w.requests.remove(&id);
    }
    let callback = vm.held.get(f).cloned().flatten().unwrap_or(Value::Undefined);
    vm.enter(|vm| {
        if ends {
            vm.release(f);
        }
        let args = match part {
            Ok(Some(Flow::Head(r))) => {
                let mut all = vec![text_value("head")];
                all.extend(head_of(vm, &r));
                all
            }
            Ok(Some(Flow::Data(d))) => vec![text_value("data"), buffer(vm, d)],
            Ok(None) => vec![text_value("end")],
            Err(e) => vec![text_value("error"), text_value(&e)],
        };
        super::call_back(vm, &callback, &args);
    });
}

fn request_now(vm: &mut Vm, c: Call) -> Res {
    let (url, job) = read_request(vm, c)?;
    let w = world(vm);
    let result = match own_object(w, &url) {
        Some(r) => Ok(r),
        None => job(&w.url, &w.page.site.partition).run(&w.engine, w.client()),
    };
    vm.restart_clock();
    let all = answer(vm, result);
    Ok(Value::Obj(vm.new_array(all)))
}

/// Status, its text, address, whether it is another one, headers, and the
/// kind of answer.
fn head_of(vm: &mut Vm, r: &Fetched) -> [Value; 6] {
    let headers = r.headers.iter().flat_map(|(k, v)| [text_value(k), text_value(v)]).collect();
    let headers = Value::Obj(vm.new_array(headers));
    [
        num(r.status),
        text_value(&r.status_text),
        text_value(r.url.as_str()),
        Value::Bool(r.redirected),
        headers,
        text_value(match r.kind {
            Answered::Basic => "basic",
            Answered::Cors => "cors",
            Answered::Opaque => "opaque",
            Answered::Redirect => "opaqueredirect",
        }),
    ]
}

/// An error, or null, the head and the body.
fn answer(vm: &mut Vm, r: Result<Fetched, String>) -> Vec<Value> {
    match r {
        Err(e) => vec![text_value(&e)],
        Ok(mut r) => {
            let body = std::mem::take(&mut r.body);
            let mut all = vec![Value::Null];
            all.extend(head_of(vm, &r));
            all.push(buffer(vm, body));
            all
        }
    }
}

fn object_url(vm: &mut Vm, c: Call) -> Res {
    let kind = arg_text(vm, c, 0)?;
    let v = vm.arg(c, 1);
    let bytes = bytes_of(vm, &v).unwrap_or_default();
    let mut r = [0u8; 16];
    crate::random(&mut r);
    let w = world(vm);
    let name: String = r.iter().map(|b| format!("{b:02x}")).collect();
    let u = format!("blob:{}/{name}", w.url.origin().ascii_serialization());
    w.files.lock().unwrap_or_else(PoisonError::into_inner).insert(u.clone(), (kind, bytes));
    Ok(text_value(&u))
}

fn revoke(vm: &mut Vm, c: Call) -> Res {
    let u = arg_text(vm, c, 0)?;
    world(vm).files.lock().unwrap_or_else(PoisonError::into_inner).remove(&u);
    NOTHING
}

// ---- Bytes ----

fn encode(vm: &mut Vm, c: Call) -> Res {
    let s = arg_text(vm, c, 0)?;
    Ok(buffer(vm, s.into_bytes()))
}

fn encoding(vm: &mut Vm, c: Call) -> Res {
    let s = arg_text(vm, c, 0)?;
    let e = encoding_rs::Encoding::for_label(s.as_bytes());
    Ok(e.map_or(Value::Null, |e| text_value(&e.name().to_ascii_lowercase())))
}

/// `(number or 0, encoding, keeps the mark, bytes, is the end)`: the text of
/// this part, or null if it is broken and that matters, and the number.
fn decode_part(vm: &mut Vm, c: Call) -> Res {
    let (id, label) = (number(vm, c, 0)? as u64, arg_text(vm, c, 1)?);
    let (fatal, keep, last) = (vm.arg(c, 2).truthy(), vm.arg(c, 3).truthy(), vm.arg(c, 5).truthy());
    let v = vm.arg(c, 4);
    let b = bytes_of(vm, &v).unwrap_or_default();
    let w = world(vm);
    let mut d = w.decoders.remove(&id).unwrap_or_else(|| {
        let e = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
        if keep { e.new_decoder_without_bom_handling() } else { e.new_decoder_with_bom_removal() }
    });
    let mut text = String::with_capacity(d.max_utf8_buffer_length(b.len()).unwrap_or(0));
    let (_, _, broken) = d.decode_to_string(&b, &mut text, last);
    if broken && fatal {
        return Ok(Value::Null);
    }
    let id = if last {
        0
    } else {
        let id = if id == 0 { w.id() } else { id };
        // Those that never came to an end.
        while w.decoders.len() > 4096 {
            w.decoders.pop_first();
        }
        w.decoders.insert(id, d);
        id
    };
    let all = vec![text_value(&text), num(id as f64)];
    Ok(Value::Obj(vm.new_array(all)))
}

fn decode(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    let b = bytes_of(vm, &v).unwrap_or_default();
    let label = arg_text(vm, c, 1)?;
    let fatal = vm.arg(c, 2).truthy();
    if label == "latin1" {
        return Ok(Value::Str(Str::latin(b)));
    }
    let e = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    // Only where the standard says so does a mark at the start win.
    let (text, broken) = if vm.arg(c, 3).truthy() {
        let (text, _, broken) = e.decode(&b);
        (text, broken)
    } else {
        e.decode_with_bom_removal(&b)
    };
    Ok(if broken && fatal { Value::Null } else { text_value(&text) })
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encoded(b: &[u8]) -> Value {
    let mut out = Vec::with_capacity(b.len().div_ceil(3) * 4);
    for p in b.chunks(3) {
        let n = u32::from(p[0]) << 16 | u32::from(*p.get(1).unwrap_or(&0)) << 8 | u32::from(*p.get(2).unwrap_or(&0));
        for i in 0..4 {
            out.push(if i <= p.len() { BASE64[(n >> (18 - 6 * i) & 63) as usize] } else { b'=' });
        }
    }
    Value::Str(Str::latin(out))
}

fn to_base64(vm: &mut Vm, c: Call) -> Res {
    let v = vm.arg(c, 0);
    Ok(encoded(&bytes_of(vm, &v).unwrap_or_default()))
}

/// `btoa`, or nothing if there are other characters than bytes.
fn text_to_base64(vm: &mut Vm, c: Call) -> Res {
    let Value::Str(s) = vm.arg(c, 0) else { return Ok(Value::Null) };
    let bytes: Option<Vec<u8>> = s.units().map(|u| u8::try_from(u).ok()).collect();
    Ok(bytes.map_or(Value::Null, |b| encoded(&b)))
}

/// What each character stands for, or more than 63 for none.
const DIGITS: [u8; 256] = {
    let (mut all, mut i) = ([255; 256], 0);
    while i < 64 {
        all[BASE64[i] as usize] = i as u8;
        i += 1;
    }
    all
};

fn decoded(s: &str) -> Option<Vec<u8>> {
    let s: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let end = s.iter().rposition(|b| *b != b'=').map_or(0, |i| i + 1);
    let padding = s.len() - end;
    if padding > 2 || padding > 0 && !s.len().is_multiple_of(4) || end % 4 == 1 {
        return None;
    }
    let (mut out, mut n, mut bits) = (Vec::with_capacity(end * 3 / 4), 0u32, 0);
    for b in &s[..end] {
        let v = DIGITS[*b as usize];
        if v > 63 {
            return None;
        }
        n = n << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((n >> bits) as u8);
        }
    }
    Some(out)
}

fn from_base64(vm: &mut Vm, c: Call) -> Res {
    let Some(b) = decoded(&arg_text(vm, c, 0)?) else { return Ok(Value::Null) };
    Ok(buffer(vm, b))
}

/// `atob`, or nothing if it is no such text.
fn text_from_base64(vm: &mut Vm, c: Call) -> Res {
    Ok(decoded(&arg_text(vm, c, 0)?).map_or(Value::Null, |b| Value::Str(Str::latin(b))))
}

fn random(vm: &mut Vm, c: Call) -> Res {
    let n = number(vm, c, 0)?.clamp(0.0, 65_536.0) as usize;
    let mut b = vec![0u8; n];
    if !crate::random(&mut b) {
        return Err(vm.type_error("no randomness available"));
    }
    let b = buffer(vm, b);
    let global = vm.global;
    let key = vm.heap.key("Uint8Array");
    let class = vm.get(global, key)?;
    vm.construct(&class, &[b], None)
}

fn digest(vm: &mut Vm, c: Call) -> Res {
    use aws_lc_rs::digest::{SHA1_FOR_LEGACY_USE_ONLY, SHA256, SHA384, SHA512, digest};
    let name = arg_text(vm, c, 0)?;
    let v = vm.arg(c, 1);
    let data = bytes_of(vm, &v).unwrap_or_default();
    let kind = match name.as_str() {
        "SHA-1" => &SHA1_FOR_LEGACY_USE_ONLY,
        "SHA-256" => &SHA256,
        "SHA-384" => &SHA384,
        "SHA-512" => &SHA512,
        _ => return Ok(Value::Null),
    };
    Ok(buffer(vm, digest(kind, &data).as_ref().to_vec()))
}

// ---- Storage ----

static LOCAL: HostClass = HostClass {
    name: "Storage",
    get: Some(|vm, o, key| vm.at_home(o, |vm| storage_get(vm, o, key))),
    set: Some(|vm, o, key, v| vm.at_home(o, |vm| storage_set(vm, o, key, v))),
    delete: Some(|vm, o, key| vm.at_home(o, |vm| storage_delete(vm, o, key))),
    keys: Some(|vm, o| vm.at_home(o, |vm| storage_keys(vm, o))),
    list: None,
};

fn new_storage(vm: &mut Vm, c: Call) -> Res {
    let proto = vm.arg(c, 0).as_obj();
    let session = vm.arg(c, 1).truthy();
    Ok(Value::Obj(vm.alloc(proto, Kind::Host(&LOCAL, nodes::here(vm, session.into())))))
}

fn area(vm: &mut Vm, o: &Value) -> Option<(super::storage::Shared, String)> {
    let session = match vm.heap.kind(o.as_obj()?) {
        Kind::Host(c, s) if std::ptr::eq(*c, &LOCAL) => *s as u32 == 1,
        _ => return None,
    };
    let w = world(vm);
    let store = if session { w.storage.clone() } else { w.engine.storage.clone() };
    Some((store, storage_origin(&w.url)))
}

/// Under which name an address keeps things. Every local file is its own.
pub fn storage_origin(url: &Url) -> String {
    match url.scheme() {
        "file" => url.as_str().split(['#', '?']).next().unwrap_or_default().to_string(),
        _ => url.origin().ascii_serialization(),
    }
}

fn key_text(vm: &Vm, key: Key) -> String {
    vm.display(&vm.key_value(key))
}

fn storage_get(vm: &mut Vm, o: Obj, key: Key) -> Res<Option<Value>> {
    if vm.is_symbol(key) {
        return Ok(None);
    }
    let name = key_text(vm, key);
    let found = area(vm, &Value::Obj(o)).and_then(|(s, origin)| s.get(&origin, &name));
    Ok(found.map(|v| text_value(&v)))
}

fn storage_set(vm: &mut Vm, o: Obj, key: Key, v: &Value) -> Res<bool> {
    if vm.is_symbol(key) {
        return Ok(false);
    }
    let (name, v) = (key_text(vm, key), vm.to_str(v)?.to_text());
    if !change(vm, &Value::Obj(o), Some(&name), Some(&v)) {
        return Err(nodes::exception(vm, "QuotaExceededError", "The quota has been exceeded."));
    }
    Ok(true)
}

/// Writes or removes one entry, or all of them. Returns false without room.
fn change(vm: &mut Vm, o: &Value, name: Option<&str>, v: Option<&str>) -> bool {
    let Some((s, origin)) = area(vm, o) else { return false };
    let old = name.and_then(|n| s.get(&origin, n));
    match (name, v) {
        (Some(n), Some(v)) => {
            if !s.set(&origin, n, v) {
                return false;
            }
        }
        (Some(n), None) => s.remove(&origin, n),
        (None, _) => s.clear(&origin),
    }
    let w = world(vm);
    if old.as_deref() != v && Arc::ptr_eq(&s, &w.engine.storage) || name.is_none() {
        let own = |t: &str| t.to_string();
        (w.sink)(Output::Stored { key: name.map(own), old, new: v.map(own) });
    }
    true
}

fn storage_delete(vm: &mut Vm, o: Obj, key: Key) -> Res<bool> {
    let name = key_text(vm, key);
    change(vm, &Value::Obj(o), Some(&name), None);
    Ok(true)
}

fn storage_keys(vm: &mut Vm, o: Obj) -> Vec<Key> {
    let all = area(vm, &Value::Obj(o)).map(|(s, origin)| s.keys(&origin)).unwrap_or_default();
    all.iter().map(|k| vm.heap.key(k)).collect()
}

fn storage(vm: &mut Vm, c: Call) -> Res {
    let (o, what) = (vm.arg(c, 0), arg_text(vm, c, 1)?);
    let Some((s, origin)) = area(vm, &o) else { return Err(vm.type_error("Illegal invocation")) };
    Ok(match what.as_str() {
        "getItem" => {
            let k = arg_text(vm, c, 2)?;
            s.get(&origin, &k).map_or(Value::Null, |v| text_value(&v))
        }
        "setItem" => {
            let (k, v) = (arg_text(vm, c, 2)?, arg_text(vm, c, 3)?);
            if change(vm, &o, Some(&k), Some(&v)) { Value::Undefined } else { Value::Bool(false) }
        }
        "removeItem" => {
            let k = arg_text(vm, c, 2)?;
            change(vm, &o, Some(&k), None);
            Value::Undefined
        }
        "clear" => {
            change(vm, &o, None, None);
            Value::Undefined
        }
        "key" => {
            let i = number(vm, c, 2)?;
            s.keys(&origin).get(i as usize).map_or(Value::Null, |k| text_value(k))
        }
        _ => num(s.keys(&origin).len() as f64),
    })
}

pub fn install(vm: &mut Vm, o: Obj) -> Res<()> {
    let all: &[(&str, u32, Native)] = &[
        ("url", 2, url),
        ("setUrl", 3, set_url),
        ("parseQuery", 1, parse_query),
        ("formatQuery", 1, format_query),
        ("address", 0, address),
        ("directive", 0, directive),
        ("pads", 0, pads),
        ("mayRun", 3, may_run),
        ("free", 0, free),
        ("rumble", 4, rumble),
        ("announce", 2, announce),
        ("navigate", 2, navigate),
        ("openTab", 1, open_tab),
        ("follow", 3, follow),
        ("pushState", 3, push_state),
        ("submit", 4, submit),
        ("shown", 3, shown),
        ("chooseFiles", 2, choose_files),
        ("timer", 4, timer),
        ("clear", 1, clear),
        ("task", 1, task),
        ("frame", 0, frame),
        ("now", 0, now),
        ("jobs", 0, jobs),
        ("isNode", 1, is_node),
        ("listens", 1, listens),
        ("forWindow", 1, for_window),
        ("inline", 2, inline),
        ("isInline", 1, is_inline),
        ("pathOf", 2, path_of),
        ("lists", 2, lists),
        ("create", 1, create),
        ("custom", 3, custom),
        ("observe", 4, observe),
        ("heard", 0, heard),
        ("hasToken", 3, has_token),
        ("parse", 3, parse),
        ("newDocument", 1, new_document),
        ("serialize", 1, serialize),
        ("content", 1, content),
        ("controls", 1, controls),
        ("live", 3, super::lists::make),
        ("current", 0, current),
        ("fromParser", 1, from_parser),
        ("ordered", 2, ordered),
        ("write", 1, write),
        ("ready", 0, ready),
        ("named", 1, named),
        ("formNames", 1, form_names),
        ("style", 1, style_of),
        ("computed", 2, computed),
        ("sheetText", 2, sheet_text),
        ("adopt", 2, adopt),
        ("fields", 3, fields),
        ("isArrow", 1, is_arrow),
        ("fontFaces", 0, font_faces),
        ("wantFont", 1, want_font),
        ("isFont", 1, is_font),
        ("openDocument", 0, open_document),
        ("closeDocument", 0, close_document),
        ("shared", 1, shared),
        ("makeSheet", 2, make_sheet),
        ("attachShadow", 1, nodes::attach_shadow),
        ("shadowRoot", 1, nodes::shadow_root),
        ("host", 1, nodes::host_of),
        ("hasShadows", 0, nodes::has_shadows),
        ("slotOf", 1, nodes::slot_of),
        ("delegatesFocus", 1, nodes::delegates_focus),
        ("assigned", 1, nodes::assigned),
        ("changedSlots", 0, nodes::changed_slots),
        ("deepTags", 2, nodes::deep_tags),
        ("upgradeAll", 1, nodes::upgrade_all),
        ("declareShadows", 1, nodes::declare_shadows),
        ("splitRules", 2, split_rules),
        ("sheetRule", 3, sheet_rule),
        ("isSelector", 1, is_selector),
        ("supportsValue", 2, supports_value),
        ("disguise", 1, disguise),
        ("watchStyle", 1, watch_style),
        ("media", 1, media),
        ("supports", 1, supports),
        ("viewport", 0, viewport),
        ("screen", 0, screen),
        ("loads", 1, loads),
        ("faces", 1, faces),
        ("codeLike", 1, code_like),
        ("webgl", 0, webgl),
        ("program", 1, program),
        ("finished", 1, super::interfaces::finished),
        ("box", 1, bounds),
        ("isRendered", 1, is_rendered),
        ("numberOf", 1, number_of),
        ("offsetParent", 1, offset_parent),
        ("offsets", 1, offsets),
        ("client", 1, client),
        ("newSizes", 2, new_sizes),
        ("overlaps", 7, overlaps),
        ("scrolled", 1, scrolled),
        ("scrollTo", 4, scroll_to),
        ("tryScrolling", 1, try_scrolling),
        ("scrollIntoView", 3, scroll_into_view),
        ("elementAt", 2, element_at),
        ("caretFrom", 3, caret_from),
        ("largest", 0, largest),
        ("mark", 1, mark),
        ("innerText", 1, inner_text),
        ("value", 1, value),
        ("setValue", 2, set_value),
        ("aim", 0, aim),
        ("flag", 2, flag),
        ("setFlag", 3, set_flag),
        ("selected", 1, selected),
        ("choice", 1, choice),
        ("reset", 1, reset),
        ("caret", 2, caret),
        ("setCaret", 3, set_caret),
        ("focus", 2, focus),
        ("focused", 0, focused),
        ("image", 1, image),
        ("imageAddress", 1, image_address),
        ("say", 1, say),
        ("copy", 1, copy),
        ("log", 2, log),
        ("reload", 0, reload),
        ("close", 0, close),
        ("go", 1, go),
        ("saveEntry", 1, save_entry),
        ("past", 0, past),
        ("arrive", 1, arrive),
        ("submitTo", 2, submit_to),
        ("dialog", 3, dialog),
        ("visible", 0, visible),
        ("hasFocus", 0, has_focus),
        ("historyLength", 0, history_length),
        ("cookie", 0, cookie),
        ("setCookie", 1, set_cookie),
        ("request", 10, request),
        ("took", 2, took),
        ("decodePart", 6, decode_part),
        ("packer", 2, super::pack::new),
        ("squeeze", 2, super::pack::add),
        ("squeezed", 1, super::pack::end),
        ("requestNow", 8, request_now),
        ("cancel", 1, cancel),
        ("speech", 1, speech),
        ("socket", 2, socket),
        ("socketSend", 2, socket_send),
        ("socketClose", 3, socket_close),
        ("objectUrl", 2, object_url),
        ("revoke", 1, revoke),
        ("encode", 1, encode),
        ("encoding", 1, encoding),
        ("decode", 4, decode),
        ("toBase64", 1, to_base64),
        ("fromBase64", 1, from_base64),
        ("textToBase64", 1, text_to_base64),
        ("textFromBase64", 1, text_from_base64),
        ("random", 1, random),
        ("digest", 2, digest),
        ("newStorage", 2, new_storage),
        ("storage", 4, storage),
        ("install", 6, nodes::install),
    ];
    vm.methods(o, all);
    vm.methods(o, super::canvas::NATIVES);
    vm.methods(o, super::gl::NATIVES);
    vm.methods(o, super::rtc::NATIVES);
    vm.methods(o, super::way::NATIVES);
    vm.methods(o, super::timed::NATIVES);
    vm.methods(o, super::views::NATIVES);
    vm.methods(o, super::notes::NATIVES);
    vm.methods(o, super::tools::NATIVES);
    vm.methods(o, super::grab::NATIVES);
    vm.methods(o, super::codecs::NATIVES);
    vm.methods(o, super::motion::NATIVES);
    vm.methods(o, super::worker::NATIVES);
    vm.methods(o, super::database::NATIVES);
    vm.methods(o, super::media::NATIVES);
    vm.methods(o, super::sound::NATIVES);
    vm.methods(o, super::frames::NATIVES);
    vm.methods(o, super::ranges::NATIVES);
    vm.methods(o, super::service::NATIVES);
    vm.methods(o, super::names::NATIVES);
    let w = world(vm);
    let language = w.engine.net.language.clone().unwrap_or_else(|| "en-US".into());
    let languages: Vec<Value> =
        language.split(',').map(|l| text_value(l.split(';').next().unwrap_or_default().trim())).collect();
    let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let values = [
        ("quirks", Value::Bool(w.doc().quirks)),
        ("all", Value::Num(f64::from_bits(fastshark_js::value::ALL_BITS))),
        ("charset", text_value(w.page.encoding.name())),
        ("referrer", text_value(w.referrer.as_ref().map_or("", |r| r.as_str()))),
        (
            "secure",
            Value::Bool(
                matches!(w.url.scheme(), "https" | "file")
                    || matches!(w.url.host_str(), Some("localhost" | "127.0.0.1")),
            ),
        ),
        ("origin", num(started.as_millis() as f64)),
        ("zone", text_value(crate::time::zone())),
        ("agent", text_value(&crate::net::user_agent_for(&w.url))),
        (
            "platform",
            text_value(match () {
                () if cfg!(target_os = "windows") => "Win32",
                () if cfg!(target_os = "macos") => "MacIntel",
                () => "Linux x86_64",
            }),
        ),
    ];
    for (k, v) in values {
        nodes::put(vm, o, k, v);
    }
    let languages = Value::Obj(vm.new_array(languages));
    nodes::put(vm, o, "languages", languages);
    let document = wrap(vm, Document::ROOT);
    nodes::put(vm, o, "document", document);
    let class = style::install(vm);
    nodes::put(vm, o, "CSSStyleDeclaration", class);
    Ok(())
}
