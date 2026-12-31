//! `element.style` and `getComputedStyle`.

use super::nodes::{arg_text, set_attr, text_value};
use super::world;
use crate::css::background::{Extent, Gradient, Image, Shape};
use crate::css::color::Color;
use crate::css::effects::{Filter, Shadow};
use crate::css::property::{Display, LineHeight, Size, parse_declaration};
use crate::css::selector::Pseudo;
use crate::css::syntax::scan_until;
use crate::css::values::Lp;
use crate::css::words::Word;
use crate::dom::NodeId;
use crate::style::ComputedStyle;

use fastshark_js::object::{HostClass, Kind, Native, Res};
use fastshark_js::realm::Proto;
use fastshark_js::value::{Key, Obj, Value};
use fastshark_js::vm::{Call, Vm};

/// Properties by the names of CSS. Those the engine does not show yet are here
/// as well, because pages set them and read them back.
const NAMES: &str = "accent-color align-content align-items align-self alignment-baseline all anchor-name anchor-scope animation \
animation-composition \
animation-delay animation-direction animation-duration animation-fill-mode animation-iteration-count \
animation-name animation-play-state animation-range animation-range-end animation-range-start animation-timeline \
animation-timing-function appearance aspect-ratio backdrop-filter backface-visibility background \
background-attachment background-blend-mode background-clip background-color background-image background-origin \
background-position background-position-x background-position-y background-repeat background-size baseline-shift \
block-size border border-block border-block-color border-block-end border-block-end-color border-block-end-style \
border-block-end-width border-block-start border-block-start-color border-block-start-style \
border-block-start-width border-block-style border-block-width border-bottom border-bottom-color \
border-bottom-left-radius border-bottom-right-radius border-bottom-style border-bottom-width border-collapse \
border-color border-end-end-radius border-end-start-radius border-image border-image-outset border-image-repeat \
border-image-slice border-image-source border-image-width border-inline border-inline-color border-inline-end \
border-inline-end-color border-inline-end-style border-inline-end-width border-inline-start \
border-inline-start-color border-inline-start-style border-inline-start-width border-inline-style \
border-inline-width border-left border-left-color border-left-style border-left-width border-radius border-right \
border-right-color border-right-style border-right-width border-spacing border-start-end-radius \
border-start-start-radius border-style border-top border-top-color border-top-left-radius \
border-top-right-radius border-top-style border-top-width border-width bottom box-shadow box-sizing break-after \
break-before break-inside caption-side caret-color clear clip clip-path clip-rule color color-interpolation \
color-interpolation-filters color-scheme column-count column-fill column-gap column-rule column-rule-color \
column-rule-style column-rule-width column-span column-width columns contain contain-intrinsic-block-size \
contain-intrinsic-height contain-intrinsic-inline-size contain-intrinsic-size contain-intrinsic-width container \
container-name container-type content content-visibility counter-increment counter-reset counter-set cursor cx \
cy d direction display dominant-baseline empty-cells field-sizing fill fill-opacity fill-rule filter flex \
flex-basis flex-direction flex-flow flex-grow flex-shrink flex-wrap float flood-color flood-opacity font \
font-family font-feature-settings font-kerning font-optical-sizing font-size font-stretch font-style \
font-synthesis font-synthesis-small-caps font-synthesis-style font-synthesis-weight font-variant \
font-variant-alternates font-variant-caps font-variant-east-asian font-variant-ligatures font-variant-numeric \
font-variant-position font-variation-settings font-weight gap grid grid-area grid-auto-columns grid-auto-flow \
grid-auto-rows grid-column grid-column-end grid-column-gap grid-column-start grid-gap grid-row grid-row-end \
grid-row-gap grid-row-start grid-template grid-template-areas grid-template-columns grid-template-rows height \
hyphenate-character hyphenate-limit-chars hyphens image-orientation image-rendering inline-size inset \
inset-block inset-block-end inset-block-start inset-inline inset-inline-end inset-inline-start interpolate-size \
isolation justify-content justify-items justify-self left letter-spacing lighting-color line-break line-height \
list-style list-style-image list-style-position list-style-type margin margin-block margin-block-end \
margin-block-start margin-bottom margin-inline margin-inline-end margin-inline-start margin-left margin-right \
margin-top marker marker-end marker-mid marker-start mask mask-clip mask-composite mask-image mask-origin \
mask-position mask-repeat mask-size mask-type max-block-size max-height max-inline-size max-width min-block-size \
min-height min-inline-size min-width mix-blend-mode object-fit object-position offset offset-anchor \
offset-distance offset-path offset-position offset-rotate opacity order orphans outline outline-color \
outline-offset outline-style outline-width overflow overflow-anchor overflow-block overflow-inline overflow-wrap \
overflow-x overflow-y overscroll-behavior overscroll-behavior-x overscroll-behavior-y padding padding-block \
padding-block-end padding-block-start padding-bottom padding-inline padding-inline-end padding-inline-start \
padding-left padding-right padding-top page page-break-after page-break-before page-break-inside paint-order \
perspective perspective-origin place-content place-items place-self pointer-events position position-anchor \
position-area position-try position-try-fallbacks position-try-order position-visibility print-color-adjust \
quotes r resize right rotate row-gap ruby-position rx ry scale scroll-behavior scroll-margin scroll-margin-block \
scroll-margin-block-end scroll-margin-block-start scroll-margin-bottom scroll-margin-inline \
scroll-margin-inline-end scroll-margin-inline-start scroll-margin-left scroll-margin-right scroll-margin-top \
scroll-padding scroll-padding-block scroll-padding-block-end scroll-padding-block-start scroll-padding-bottom \
scroll-padding-inline scroll-padding-inline-end scroll-padding-inline-start scroll-padding-left \
scroll-padding-right scroll-padding-top scroll-snap-align scroll-snap-stop scroll-snap-type scroll-timeline \
scroll-timeline-axis scroll-timeline-name scrollbar-color scrollbar-gutter scrollbar-width shape-margin \
shape-outside shape-rendering src stop-color stop-opacity stroke stroke-dasharray stroke-dashoffset \
stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity stroke-width tab-size table-layout text-align \
text-align-last text-anchor text-autospace text-box text-box-edge text-box-trim text-combine-upright \
font-palette font-size-adjust math-depth math-shift math-style ruby-align shape-image-threshold timeline-scope \
text-decoration text-decoration-color text-decoration-inset text-decoration-line text-decoration-skip-ink \
text-decoration-style text-decoration-thickness text-emphasis text-emphasis-color text-emphasis-position \
text-emphasis-style text-indent text-justify text-orientation text-overflow text-rendering text-shadow \
text-size-adjust text-transform text-underline-offset text-underline-position text-wrap text-wrap-mode \
text-wrap-style top touch-action transform transform-box transform-origin transform-style transition \
transition-delay transition-duration transition-property transition-timing-function translate unicode-bidi \
user-select vector-effect vertical-align view-timeline view-timeline-axis view-timeline-inset view-timeline-name \
view-transition-class view-transition-name visibility white-space white-space-collapse widows width will-change word-break \
word-spacing word-wrap writing-mode x y z-index zoom -webkit-animation -webkit-appearance -webkit-box-orient \
-webkit-box-shadow -webkit-font-smoothing -webkit-line-clamp -webkit-mask-image -webkit-mask-position-x \
-webkit-mask-position-y -webkit-overflow-scrolling -webkit-tap-highlight-color -webkit-text-fill-color \
-webkit-text-security -webkit-text-size-adjust -webkit-text-stroke -webkit-text-stroke-color \
-webkit-text-stroke-width -webkit-transform -webkit-transition -webkit-user-select";

pub fn is_property(name: &str) -> bool {
    static ALL: std::sync::OnceLock<std::collections::HashSet<&str>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| NAMES.split_ascii_whitespace().collect()).contains(name)
        || crate::css::property::without_prefix(name) != name
}

/// `backgroundColor` and `background-color` are both fine.
fn css_name(name: &str) -> Option<String> {
    if name == "cssFloat" {
        return Some("float".into());
    }
    let mut out = String::with_capacity(name.len() + 4);
    if name.starts_with("webkit") {
        out.push('-');
    }
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    is_property(&out).then_some(out)
}

struct Entry {
    name: String,
    value: String,
    important: bool,
}

/// The declarations of a `style` attribute as they are written.
fn entries(text: &str) -> Vec<Entry> {
    let mut out: Vec<Entry> = Vec::new();
    let mut pos = 0;
    while pos < text.len() {
        let end = scan_until(text, pos, b";");
        if let Some((name, value)) = text[pos..end].split_once(':') {
            let name = name.trim();
            let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
            let value = value.trim();
            let (value, important) = match value.rfind('!') {
                Some(i) if value[i + 1..].trim().eq_ignore_ascii_case("important") => (value[..i].trim(), true),
                _ => (value, false),
            };
            let wins = important || !out.iter().any(|e| e.name == name && e.important);
            if !name.is_empty() && wins {
                out.retain(|e| e.name != name);
                out.push(Entry { name, value: value.into(), important });
            }
        }
        pos = end + 1;
    }
    out
}

fn text_of(all: &[Entry]) -> String {
    let one = |e: &Entry| format!("{}: {}{};", e.name, e.value, if e.important { " !important" } else { "" });
    all.iter().map(one).collect::<Vec<_>>().join(" ")
}

/// Whether a browser would accept the value.
/// Whether a declaration means something here.
pub fn supports(name: &str, value: &str) -> bool {
    !value.contains(['!', ';']) && crate::css::sheet::supports_declaration(name, value)
}

fn is_valid(name: &str, value: &str) -> bool {
    if name.starts_with("--") || value.contains("var(") {
        return true;
    }
    if matches!(value, "inherit" | "initial" | "unset" | "revert") {
        return true;
    }
    let balanced = value.matches('(').count() == value.matches(')').count();
    // For these the parser knows every value there is.
    let known = matches!(
        name,
        "display"
            | "position"
            | "width"
            | "height"
            | "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "color"
            | "background-color"
            | "opacity"
            | "z-index"
            | "float"
            | "clear"
            | "visibility"
            | "flex-direction"
            | "flex-wrap"
            | "top"
            | "left"
            | "right"
            | "bottom"
            | "margin-top"
            | "margin-left"
            | "margin-right"
            | "margin-bottom"
            | "padding-top"
            | "padding-left"
            | "padding-right"
            | "padding-bottom"
            | "text-align"
            | "font-size"
            | "box-sizing"
            | "order"
            | "flex-grow"
            | "flex-shrink"
            | "margin"
            | "padding"
    );
    balanced && !value.contains([';', '{', '}']) && (!known || !parse_declaration(name, value).is_empty())
}

/// Lengths always have a unit when they are read back, fractions a 0 in front
/// and addresses their quotes.
fn tidy(name: &str, value: &str) -> String {
    if name.starts_with("--") {
        return value.into();
    }
    const LENGTHS: [&str; 10] =
        ["width", "height", "top", "left", "right", "bottom", "margin", "padding", "gap", "border-radius"];
    let is_length = LENGTHS.iter().any(|l| name.starts_with(l) || name.ends_with(l));
    let mut out = String::with_capacity(value.len() + 4);
    let (mut quote, mut depth, mut last) = (None, 0, ' ');
    let mut rest = value;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        if let Some(q) = quote {
            if c == q && last != '\\' {
                quote = None;
            }
        } else if matches!(c, '"' | '\'') {
            quote = Some(c);
        } else if rest.len() > 4
            && rest.as_bytes()[..4].eq_ignore_ascii_case(b"url(")
            && let Some(end) = rest.find(')')
        {
            let inner = rest[4..end].trim();
            if !inner.starts_with(['"', '\'']) {
                out += &format!("url(\"{}\")", inner.replace('"', "\\\""));
                rest = &rest[end + 1..];
                last = ')';
                continue;
            }
        } else {
            depth += i32::from(c == '(') - i32::from(c == ')');
            let starts = matches!(last, ' ' | ',' | '(' | '/' | '-' | '+');
            if c == '.' && starts && after.starts_with(|c: char| c.is_ascii_digit()) {
                out.push('0');
            }
            let alone = last == ' ' && after.chars().next().is_none_or(|c| c == ' ');
            if c == '0' && is_length && depth == 0 && alone {
                out += "0px";
                rest = after;
                last = 'x';
                continue;
            }
        }
        out.push(c);
        last = c;
        rest = after;
    }
    out
}

/// Longhands that a shorthand sets.
fn is_part(long: &str, short: &str) -> bool {
    long.strip_prefix(short).is_some_and(|r| r.starts_with('-'))
        && matches!(
            short,
            "margin"
                | "padding"
                | "border"
                | "background"
                | "flex"
                | "font"
                | "transition"
                | "animation"
                | "overflow"
                | "outline"
                | "list-style"
                | "text-decoration"
                | "border-top"
                | "border-left"
                | "border-right"
                | "border-bottom"
                | "mask"
                | "inset"
        )
}

fn write(vm: &mut Vm, id: NodeId, name: &str, value: &str, important: bool) {
    let old = world(vm).doc().attr(id, "style").unwrap_or_default().to_string();
    let mut all = entries(&old);
    let value = value.trim();
    let value = &tidy(name, value);
    if value.is_empty() {
        all.retain(|e| e.name != name && !is_part(&e.name, name));
    } else if !is_valid(name, value) {
        return;
    } else {
        all.retain(|e| !is_part(&e.name, name));
        let new = Entry { name: name.into(), value: value.into(), important };
        match all.iter().position(|e| e.name == name) {
            // What comes later wins, so a shorthand after it would undo the change.
            Some(i) if !all[i..].iter().any(|e| is_part(name, &e.name)) => all[i] = new,
            i => {
                i.map(|i| all.remove(i));
                all.push(new);
            }
        }
    }
    let new = text_of(&all);
    if new != old {
        if new.is_empty() && old.is_empty() {
            return;
        }
        set_attr(vm, id, "style", Some(&new));
    }
}

/// What a shorthand says about one of its longhands.
fn part_of(short: &str, value: &str, name: &str) -> Option<String> {
    let words: Vec<&str> = value.split_ascii_whitespace().collect();
    match (short, name) {
        ("overflow", "overflow-x") => words.first().map(|w| w.to_string()),
        ("overflow", "overflow-y") => words.last().map(|w| w.to_string()),
        ("font", _) => {
            let is_size = |w: &&str| {
                w.starts_with(|c: char| c.is_ascii_digit() || c == '.') && !w.bytes().all(|b| b.is_ascii_digit())
                    || matches!(*w, "xx-small" | "x-small" | "small" | "medium" | "large" | "x-large" | "xx-large")
                    || matches!(*w, "xxx-large" | "smaller" | "larger" | "math")
                    || ["calc(", "min(", "max(", "clamp(", "var("].iter().any(|f| w.starts_with(f))
            };
            let at = words.iter().position(|w| is_size(&w.split('/').next().unwrap_or_default()))?;
            let (before, size) = (&words[..at], words[at]);
            let (size, line) = size.split_once('/').unwrap_or((size, "normal"));
            let one = |all: &dyn Fn(&str) -> bool| before.iter().find(|w| all(w)).map_or("normal", |w| w).to_string();
            Some(match name {
                "font-size" => size.into(),
                "line-height" => line.into(),
                "font-family" => value.split_once(words[at]).map(|v| v.1.trim().to_string())?,
                "font-style" => one(&|w| matches!(w, "italic" | "oblique")),
                "font-weight" => {
                    one(&|w| matches!(w, "bold" | "bolder" | "lighter") || w.bytes().all(|b| b.is_ascii_digit()))
                }
                "font-variant" => one(&|w| w == "small-caps"),
                "font-stretch" => one(&|w| w.ends_with("condensed") || w.ends_with("expanded")),
                _ => return None,
            })
        }
        _ => None,
    }
}

fn read(text: &str, name: &str) -> String {
    let all = entries(text);
    if let Some(e) = all.iter().find(|e| e.name == name) {
        return e.value.clone();
    }
    if let Some(v) = all.iter().find_map(|e| part_of(&e.name, &e.value, name)) {
        return v;
    }
    // Taken out of the shorthand around it.
    let sides = ["top", "right", "bottom", "left"];
    if let Some((short, side)) = name.rsplit_once('-')
        && let Some(i) = sides.iter().position(|s| *s == side)
        && let Some(e) = all.iter().find(|e| e.name == short && matches!(short, "margin" | "padding"))
    {
        let v: Vec<&str> = e.value.split_ascii_whitespace().collect();
        let pick = [0, 1, 2, 3].map(|k: usize| v.get(k).or(v.get(k % 2)).or(v.first()).copied().unwrap_or_default());
        return pick[i].into();
    }
    String::new()
}

pub static STYLE: HostClass = HostClass {
    name: "CSSStyleDeclaration",
    get: Some(|vm, o, key| vm.at_home(o, |vm| get(vm, o, key))),
    set: Some(|vm, o, key, v| vm.at_home(o, |vm| set(vm, o, key, v))),
    delete: None,
    keys: None,
    list: None,
};
pub static COMPUTED: HostClass = HostClass {
    name: "CSSStyleDeclaration",
    get: Some(|vm, o, key| vm.at_home(o, |vm| get(vm, o, key))),
    set: Some(refuse),
    delete: None,
    keys: Some(names),
    list: None,
};

fn names(vm: &mut Vm, _: Obj) -> Vec<Key> {
    NAMES.split_ascii_whitespace().map(|n| vm.heap.key(n)).collect()
}

/// The parts of an element that `getComputedStyle` knows, by their place.
pub const PSEUDO: [(&str, Pseudo); 8] = [
    ("before", Pseudo::Before),
    ("after", Pseudo::After),
    ("marker", Pseudo::Marker),
    ("first-letter", Pseudo::FirstLetter),
    ("backdrop", Pseudo::Backdrop),
    ("placeholder", Pseudo::Placeholder),
    ("selection", Pseudo::Selection),
    ("first-line", Pseudo::FirstLine),
];

enum Of {
    Inline(NodeId),
    Computed(NodeId, Option<Pseudo>),
}

fn target(vm: &Vm, v: &Value) -> Option<Of> {
    match vm.heap.kind(v.as_obj()?) {
        Kind::Host(c, id) if std::ptr::eq(*c, &STYLE) => Some(Of::Inline(NodeId(*id as u32))),
        Kind::Host(c, id) if std::ptr::eq(*c, &COMPUTED) => Some(Of::Computed(
            NodeId(*id as u32 >> 4),
            (*id as usize & 15).checked_sub(1).and_then(|i| PSEUDO.get(i)).map(|p| p.1),
        )),
        _ => None,
    }
}

fn lookup(vm: &mut Vm, of: &Of, name: &str) -> String {
    match of {
        Of::Inline(id) => read(world(vm).doc().attr(*id, "style").unwrap_or_default(), name),
        Of::Computed(id, before) => computed(vm, *id, *before, name),
    }
}

fn get(vm: &mut Vm, o: Obj, key: Key) -> Res<Option<Value>> {
    if let Some(i) = key.as_index() {
        let Some(of) = target(vm, &Value::Obj(o)) else { return Ok(None) };
        let name = match of {
            Of::Inline(id) => {
                let all = entries(world(vm).doc().attr(id, "style").unwrap_or_default());
                all.into_iter().nth(i as usize).map(|e| e.name)
            }
            Of::Computed(..) => NAMES.split_ascii_whitespace().nth(i as usize).map(str::to_string),
        };
        return Ok(name.map(|n| text_value(&n)));
    }
    if vm.is_symbol(key) {
        return Ok(None);
    }
    let name = vm.key_value(key);
    let Some(name) = css_name(&vm.display(&name)) else { return Ok(None) };
    let Some(of) = target(vm, &Value::Obj(o)) else { return Ok(None) };
    let s = lookup(vm, &of, &name);
    Ok(Some(text_value(&s)))
}

fn set(vm: &mut Vm, o: Obj, key: Key, v: &Value) -> Res<bool> {
    if vm.is_symbol(key) {
        return Ok(false);
    }
    let name = vm.key_value(key);
    let Some(name) = css_name(&vm.display(&name)) else { return Ok(false) };
    let value = if matches!(v, Value::Null) { String::new() } else { vm.to_str(v)?.to_text() };
    if let Some(Of::Inline(id)) = target(vm, &Value::Obj(o))
        && !value.contains("!important")
    {
        write(vm, id, &name, &value, false);
    }
    Ok(true)
}

fn refuse(vm: &mut Vm, _: Obj, _: Key, _: &Value) -> Res<bool> {
    Err(super::nodes::exception(
        vm,
        "NoModificationAllowedError",
        "These styles are computed, and therefore read-only.",
    ))
}

fn of(vm: &mut Vm, c: Call) -> Res<Of> {
    let v = vm.this(c);
    target(vm, &v).ok_or_else(|| vm.type_error("Illegal invocation"))
}

fn arg_property(vm: &mut Vm, c: Call) -> Res<String> {
    let name = arg_text(vm, c, 0)?;
    Ok(if name.starts_with("--") { name } else { name.to_ascii_lowercase() })
}

fn property_value(vm: &mut Vm, c: Call) -> Res {
    let (of, name) = (of(vm, c)?, arg_property(vm, c)?);
    let s = lookup(vm, &of, &name);
    Ok(text_value(&s))
}

fn property_priority(vm: &mut Vm, c: Call) -> Res {
    let (of, name) = (of(vm, c)?, arg_property(vm, c)?);
    let Of::Inline(id) = of else { return Ok(text_value("")) };
    let all = entries(world(vm).doc().attr(id, "style").unwrap_or_default());
    Ok(text_value(if all.iter().any(|e| e.name == name && e.important) { "important" } else { "" }))
}

fn set_property(vm: &mut Vm, c: Call) -> Res {
    let (of, name) = (of(vm, c)?, arg_property(vm, c)?);
    let value = if vm.arg(c, 1).is_nullish() { String::new() } else { arg_text(vm, c, 1)? };
    let important = !vm.arg(c, 2).is_nullish() && arg_text(vm, c, 2)?.eq_ignore_ascii_case("important");
    if let Of::Inline(id) = of
        && (name.starts_with("--") || is_property(&name))
    {
        write(vm, id, &name, &value, important);
    }
    Ok(Value::Undefined)
}

fn remove_property(vm: &mut Vm, c: Call) -> Res {
    let old = property_value(vm, c)?;
    if let (Of::Inline(id), name) = (of(vm, c)?, arg_property(vm, c)?) {
        write(vm, id, &name, "", false);
    }
    Ok(old)
}

fn css_text(vm: &mut Vm, c: Call) -> Res {
    let Of::Inline(id) = of(vm, c)? else { return Ok(text_value("")) };
    let s = text_of(&entries(world(vm).doc().attr(id, "style").unwrap_or_default()));
    Ok(text_value(&s))
}

fn set_css_text(vm: &mut Vm, c: Call) -> Res {
    if let Of::Inline(id) = of(vm, c)? {
        let s = arg_text(vm, c, 0)?;
        let known = |e: &Entry| e.name.starts_with("--") || is_property(&e.name) && is_valid(&e.name, &e.value);
        let mut all = entries(&s);
        all.retain(known);
        all.iter_mut().for_each(|e| e.value = tidy(&e.name, &e.value));
        set_attr(vm, id, "style", Some(&text_of(&all)));
    }
    Ok(Value::Undefined)
}

fn length_of(vm: &mut Vm, c: Call) -> Res {
    let n = match of(vm, c)? {
        Of::Inline(id) => entries(world(vm).doc().attr(id, "style").unwrap_or_default()).len(),
        Of::Computed(..) => NAMES.split_ascii_whitespace().count(),
    };
    Ok(Value::Num(n as f64))
}

fn item(vm: &mut Vm, c: Call) -> Res {
    let i = vm.arg(c, 0);
    let i = vm.to_number(&i)? as usize;
    let name = match of(vm, c)? {
        Of::Inline(id) => entries(world(vm).doc().attr(id, "style").unwrap_or_default()).get(i).map(|e| e.name.clone()),
        Of::Computed(..) => NAMES.split_ascii_whitespace().nth(i).map(str::to_string),
    };
    Ok(text_value(&name.unwrap_or_default()))
}

pub fn install(vm: &mut Vm) -> Value {
    let illegal: Native = |vm, _| Err(vm.type_error("Illegal constructor"));
    let proto = vm.new_object(Proto::Object, Kind::Ordinary);
    let c = vm.constructor_for("CSSStyleDeclaration", 0, illegal, proto);
    vm.methods(
        proto,
        &[
            ("getPropertyValue", 1, property_value),
            ("getPropertyPriority", 1, property_priority),
            ("setProperty", 2, set_property),
            ("removeProperty", 1, remove_property),
            ("item", 1, item),
        ],
    );
    for (name, get, set) in [("cssText", css_text as Native, Some(set_css_text as Native)), ("length", length_of, None)]
    {
        let key = vm.heap.key(name);
        vm.accessor(proto, key, name, get, set);
    }
    vm.tag(proto, "CSSStyleDeclaration");
    world(vm).style_proto = Some(proto);
    Value::Obj(c)
}

// ---- Computed values as text ----

/// Four sides, or fewer if some follow from others.
pub(super) fn four(v: [String; 4]) -> String {
    if v[1] != v[3] {
        v.join(" ")
    } else if v[0] != v[2] {
        v[..3].join(" ")
    } else if v[0] != v[1] {
        v[..2].join(" ")
    } else {
        v[0].clone()
    }
}

pub(super) fn number(n: f32) -> String {
    let r = (f64::from(n) * 1e4).round() / 1e4;
    if r == 0.0 { "0".into() } else { format!("{r}") }
}

/// Six significant digits.
fn six(n: f32) -> String {
    let digits = 5 - n.abs().max(1e-6).log10().floor() as i32;
    let text = format!("{n:.*}", digits.clamp(0, 6) as usize);
    let text = if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.') } else { &text };
    if text == "-0" { "0".into() } else { text.into() }
}

fn shadow(s: &Shadow, own: Color) -> String {
    let mut all = vec![color(s.color.unwrap_or(own)), px(s.x), px(s.y), px(s.blur), px(s.spread)];
    all.extend(s.inset.then(|| "inset".into()));
    all.join(" ")
}

pub fn filter(f: &Filter, own: Color) -> String {
    match f {
        Filter::Blur(v) => format!("blur({})", px(*v)),
        Filter::Brightness(v) => format!("brightness({})", number(*v)),
        Filter::Contrast(v) => format!("contrast({})", number(*v)),
        Filter::Grayscale(v) => format!("grayscale({})", number(*v)),
        Filter::Invert(v) => format!("invert({})", number(*v)),
        Filter::Saturate(v) => format!("saturate({})", number(*v)),
        Filter::Sepia(v) => format!("sepia({})", number(*v)),
        Filter::HueRotate(v) => format!("hue-rotate({}deg)", number(*v)),
        Filter::Opacity(v) => format!("opacity({})", number(*v)),
        Filter::DropShadow(s) => {
            format!("drop-shadow({} {} {} {})", color(s.color.unwrap_or(own)), px(s.x), px(s.y), px(s.blur))
        }
    }
}

pub(super) fn px(n: f32) -> String {
    number(n) + "px"
}

pub(super) fn color(c: Color) -> String {
    let v = c.0;
    let (a, r, g, b) = (v >> 24, v >> 16 & 255, v >> 8 & 255, v & 255);
    match a {
        255 => format!("rgb({r}, {g}, {b})"),
        a => {
            // Two digits if they are enough to tell which one it is.
            let part = a as f32 / 255.0;
            let short = (part * 100.0).round() / 100.0;
            let is_enough = (short * 255.0).round() as u32 == a;
            let part = if is_enough { short } else { (part * 1000.0).round() / 1000.0 };
            format!("rgba({r}, {g}, {b}, {})", number(part))
        }
    }
}

pub(super) fn gradient(g: &Gradient, own: Color) -> String {
    let middle = |c: &(Lp, Lp)| [&c.0, &c.1].iter().all(|l| matches!(l, Lp::Linear { px: 0.0, pct: 50.0 }));
    let at = |c: &(Lp, Lp)| if middle(c) { None } else { Some(format!("at {} {}", lp(&c.0), lp(&c.1))) };
    let (kind, head) = match &g.shape {
        Shape::Angle(180.0) => ("linear", vec![]),
        Shape::Angle(a) => ("linear", vec![format!("{}deg", number(*a))]),
        Shape::Corner(x, y) => {
            let (x, y) = (if *x < 0.0 { "left" } else { "right" }, if *y < 0.0 { "top" } else { "bottom" });
            ("linear", vec![format!("to {x} {y}")])
        }
        Shape::Radial { circle, extent, center } => {
            // A length alone already says so.
            let is_sized = matches!(extent, Extent::Size(..));
            let round = (*circle && !is_sized).then(|| "circle".to_string());
            let extent = match extent {
                Extent::FarthestCorner => None,
                Extent::ClosestSide => Some("closest-side".into()),
                Extent::FarthestSide => Some("farthest-side".into()),
                Extent::ClosestCorner => Some("closest-corner".into()),
                Extent::Size(a, _) if *circle => Some(lp(a)),
                Extent::Size(a, b) => Some(format!("{} {}", lp(a), lp(b))),
            };
            ("radial", [round, extent, at(center)].into_iter().flatten().collect())
        }
        Shape::Conic { from, center } => {
            let from = (*from != 0.0).then(|| format!("from {}deg", number(*from)));
            ("conic", [from, at(center)].into_iter().flatten().collect())
        }
    };
    let stop = |(c, p): &(Option<Color>, Option<Lp>)| {
        let c = color(c.unwrap_or(own));
        p.as_ref().map_or(c.clone(), |p| format!("{c} {}", lp(p)))
    };
    let head = Some(head.join(" ")).filter(|h| !h.is_empty());
    let all: Vec<_> = head.into_iter().chain(g.stops.iter().map(stop)).collect();
    format!("{}{kind}-gradient({})", if g.repeating { "repeating-" } else { "" }, all.join(", "))
}

pub fn shape_text(c: &crate::css::shape::Clip) -> String {
    super::computed::clip(c)
}

pub fn lp(l: &Lp) -> String {
    match l {
        Lp::Linear { px: p, pct } if *pct == 0.0 => px(*p),
        Lp::Linear { px: p, pct } if *p == 0.0 => number(*pct) + "%",
        Lp::Linear { px: p, pct } => {
            format!("calc({}% {} {}px)", number(*pct), if *p < 0.0 { '-' } else { '+' }, number(p.abs()))
        }
        other => px(other.resolve(0.0)),
    }
}

pub(super) fn size(s: &Size, none: &str) -> String {
    match s {
        Size::Auto => none.into(),
        Size::Len(l) => lp(l),
        Size::MinContent => "min-content".into(),
        Size::MaxContent => "max-content".into(),
        Size::FitContent => "fit-content".into(),
        Size::Mix(..) => "auto".into(),
    }
}

fn computed(vm: &mut Vm, id: NodeId, part: Option<Pseudo>, name: &str) -> String {
    if !world(vm).is_connected(id) {
        return String::new();
    }
    let styles = world(vm).styles();
    let pseudo = part.is_some();
    let own = part.map(|p| styles.pseudo(id, p).cloned());
    let hidden = own.as_ref().map_or(styles.get(id).is_none(), |o| o.is_none());
    let text = part.filter(|_| !hidden).map(|p| styles.generated(id, p).to_string());
    // What is not there would still inherit.
    let s = own.flatten().or_else(|| {
        let s = world(vm).style_of(id)?;
        Some(if pseudo { std::sync::Arc::new(s.child()) } else { s })
    });
    let s = s.unwrap_or_else(|| ComputedStyle::initial().clone());
    let s = if pseudo {
        s
    } else {
        let w = world(vm);
        crate::svg::with_shown(s, w.doc(), &w.session.state.shown, id, name)
    };
    if hidden && pseudo && name == "display" {
        return "block".into();
    }
    if name.starts_with("--") {
        return s.variable(name).unwrap_or_default().trim().into();
    }
    let used = |vm: &mut Vm| super::frames::laid_out(vm).measure(id).map(|b| (b.w, b.h));
    let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|s| *s == n);
    let edges = |s: &ComputedStyle| {
        let b = s.borders();
        let p = |i: usize| s.padding[i].resolve(0.0);
        (b[1] + b[3] + p(1) + p(3), b[0] + b[2] + p(0) + p(2))
    };
    let shown_as = |vm: &mut Vm| {
        let up = styles.flat.parent(world(vm).doc(), id).filter(|p| *p != crate::dom::Document::ROOT);
        let up = up.and_then(|p| world(vm).style_of(p)).map(|p| p.display);
        let is_item = matches!(up, Some(Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid));
        if is_item && !pseudo { s.display.blockified() } else { s.display }
    };
    let is_item = |vm: &mut Vm| {
        let up = styles.flat.parent(world(vm).doc(), id).and_then(|p| world(vm).style_of(p));
        let up = up.map(|p| p.display);
        matches!(up, Some(Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid))
    };
    match name {
        "display" => shown_as(vm).text().into(),
        "position" => s.position.text().into(),
        "float" => s.float.text().into(),
        "clear" => s.clear.text().into(),
        "visibility" => if s.hidden { "hidden" } else { "visible" }.into(),
        "opacity" => number(s.opacity),
        "z-index" => s.z_index.map_or("auto".into(), |z| z.to_string()),
        "color" => color(s.color),
        "outline-color" => color(s.outline.as_ref().and_then(|o| o.color).unwrap_or(s.color)),
        "outline-style" => match &s.outline {
            Some(o) if o.is_auto => "auto",
            Some(o) => o.style.text(),
            None => "none",
        }
        .into(),
        "outline-width" => px(s.outline.as_ref().map_or(3.0, |o| o.width)),
        "outline-offset" => px(s.outline.as_ref().map_or(0.0, |o| o.offset)),
        "cursor" => s.pointer.into(),
        "scroll-behavior" => if s.glides { "smooth" } else { "auto" }.into(),
        "container-type" => match s.container {
            None => "normal",
            Some(false) => "inline-size",
            Some(true) => "size",
        }
        .into(),
        "container-name" => s.container_names.as_ref().map_or("none".into(), |l| l.join(" ")),
        "text-shadow" if s.text_shadows.is_some() => {
            let all = s.text_shadows.iter().flat_map(|l| l.iter());
            let one =
                |x: &Shadow| format!("{} {} {} {}", color(x.color.unwrap_or(s.color)), px(x.x), px(x.y), px(x.blur));
            all.map(one).collect::<Vec<_>>().join(", ")
        }
        "background-color" => color(s.background_color()),
        "background-image" => {
            let one = |i: &Image| match i {
                Image::None => "none".into(),
                Image::Url(u) => format!("url(\"{u}\")"),
                Image::Gradient(g) => gradient(g, s.color),
            };
            let all: Vec<_> = s.layers.iter().flat_map(|l| &l.images).map(one).collect();
            if all.is_empty() { "none".into() } else { all.join(", ") }
        }
        "font-size" => px(s.font_size),
        "font-family" => {
            let quoted = |n: &str| {
                let n = n.trim();
                if n.contains(' ') && !n.starts_with(['"', '\'']) { format!("\"{n}\"") } else { n.into() }
            };
            s.font_family.split(',').map(quoted).collect::<Vec<_>>().join(", ")
        }
        "font-weight" => s.font_weight.to_string(),
        "font-stretch" => format!("{}%", number(s.font_width)),
        "font-variation-settings" if s.font_axes.is_empty() => "normal".into(),
        "font-variation-settings" => {
            let one = |(tag, v): &(u32, u32)| {
                format!("\"{}\" {}", String::from_utf8_lossy(&tag.to_be_bytes()), number(f32::from_bits(*v)))
            };
            s.font_axes.iter().map(one).collect::<Vec<_>>().join(", ")
        }
        "font-style" => if s.italic { "italic" } else { "normal" }.into(),
        "line-height" => match &s.line_height {
            LineHeight::Normal => "normal".into(),
            LineHeight::Factor(f) => px(f * s.font_size),
            LineHeight::Px(p) => px(*p),
        },
        "letter-spacing" => {
            if s.letter_spacing == 0.0 {
                "normal".into()
            } else {
                px(s.letter_spacing)
            }
        }
        "text-align" => s.text_align.text().into(),
        "text-transform" => s.text_transform.text().into(),
        "text-indent" => lp(&s.text_indent),
        "white-space" => s.white_space.text().into(),
        "direction" => if s.rtl { "rtl" } else { "ltr" }.into(),
        "text-decoration-line" => {
            let all = [(s.underline, "underline"), (s.overline, "overline"), (s.line_through, "line-through")];
            let all: Vec<&str> = all.into_iter().filter_map(|(on, n)| on.then_some(n)).collect();
            if all.is_empty() { "none".into() } else { all.join(" ") }
        }
        "box-sizing" => if s.border_box { "border-box" } else { "content-box" }.into(),
        "overflow-x" => s.used_overflow()[0].text().into(),
        "overflow-y" => s.used_overflow()[1].text().into(),
        "overflow" => match s.used_overflow() {
            [x, y] if x == y => x.text().into(),
            [x, y] => format!("{} {}", x.text(), y.text()),
        },
        "flex-direction" => s.flex_direction.text().into(),
        "flex-wrap" => s.flex_wrap.text().into(),
        "flex-grow" => number(s.flex_grow),
        "flex-shrink" => number(s.flex_shrink),
        "flex-basis" => size(&s.flex_basis, "auto"),
        "order" => s.order.to_string(),
        "align-items" => s.align_items.text().into(),
        "align-self" => s.align_self.text().into(),
        "align-content" => s.align_content.text().into(),
        "justify-content" => s.justify_content.text().into(),
        "justify-items" => s.justify_items.text().into(),
        "justify-self" => s.justify_self.text().into(),
        "row-gap" | "grid-row-gap" if s.row_gap == Lp::ZERO && !s.has_gap => "normal".into(),
        "row-gap" | "grid-row-gap" => lp(&s.row_gap),
        "column-gap" | "grid-column-gap" if s.column_gap == Lp::ZERO && !s.has_gap => "normal".into(),
        "column-gap" | "grid-column-gap" => lp(&s.column_gap),
        "transform-origin" => {
            let (w, h) = used(vm).unwrap_or_default();
            let half = || Lp::Linear { px: 0.0, pct: 50.0 };
            let half = (half(), half(), Lp::ZERO);
            let (x, y, z) = s.transform.as_ref().map_or(&half, |t| t.origin());
            let deep = if *z == Lp::ZERO { String::new() } else { format!(" {}", px(z.resolve(0.0))) };
            format!("{} {}{deep}", px(x.resolve(w)), px(y.resolve(h)))
        }
        "perspective-origin" => {
            let (w, h) = used(vm).unwrap_or_default();
            let (x, y) = crate::layout::depth::eye(&s, w, h);
            format!("{} {}", px(x), px(y))
        }
        "translate" | "rotate" | "scale" => {
            s.transform.as_ref().and_then(|t| t.single(name)).unwrap_or_else(|| "none".into())
        }
        "object-fit" => s.object_fit.text().into(),
        "list-style-type" if s.list_style == crate::css::property::ListStyle::Other => {
            s.words.get(Word::ListName).into()
        }
        "list-style-type" => s.list_style.text().into(),
        "border-collapse" => if s.border_collapse { "collapse" } else { "separate" }.into(),
        "box-shadow" if s.shadows.is_some() => {
            s.shadows.iter().flat_map(|l| l.iter()).map(|x| shadow(x, s.color)).collect::<Vec<_>>().join(", ")
        }
        "filter" if s.filter.is_some() => {
            s.filter.iter().flat_map(|l| l.iter()).map(|f| filter(f, s.color)).collect::<Vec<_>>().join(" ")
        }
        "transform" => {
            let (w, h) = used(vm).unwrap_or_default();
            s.transform.as_ref().filter(|t| !t.is_empty()).map(|t| t.numbers(w, h)).map_or("none".into(), |m| {
                let all: Vec<String> = m.iter().map(|v| six(*v)).collect();
                format!("matrix{}({})", if m.len() == 6 { "" } else { "3d" }, all.join(", "))
            })
        }
        "content" => match text {
            Some(t) => format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\"")),
            None if pseudo => "none".into(),
            None => "normal".into(),
        },
        "width" | "height" => {
            let own = if name == "width" { &s.width } else { &s.height };
            let shown = !matches!(s.display, Display::None | Display::Contents) && !hidden && !pseudo;
            let shown = shown && shown_as(vm) != Display::Inline;
            match used(vm).filter(|_| shown) {
                Some((w, h)) => {
                    let (x, y) = if s.border_box { (0.0, 0.0) } else { edges(&s) };
                    px(if name == "width" { w - x } else { h - y }.max(0.0))
                }
                None => size(own, "auto"),
            }
        }
        // The automatic one only means something for the parts of a row or a grid.
        "min-width" => size(&s.min_width, if is_item(vm) { "auto" } else { "0px" }),
        "min-height" => size(&s.min_height, if is_item(vm) { "auto" } else { "0px" }),
        "max-width" => size(&s.max_width, "none"),
        "max-height" => size(&s.max_height, "none"),
        "margin" => four([0, 1, 2, 3].map(|i| size(&s.margin[i], "0px"))),
        "padding" => four([0, 1, 2, 3].map(|i| lp(&s.padding[i]))),
        "border-width" => four(s.borders().map(px)),
        "border-radius" => four([0, 1, 2, 3].map(|i| lp(&s.radius[i]))),
        "border-top-left-radius" => lp(&s.radius[0]),
        "border-top-right-radius" => lp(&s.radius[1]),
        "border-bottom-right-radius" => lp(&s.radius[2]),
        "border-bottom-left-radius" => lp(&s.radius[3]),
        "pointer-events" => if s.untouchable { "none" } else { "auto" }.into(),
        "user-select" | "-webkit-user-select" => if s.unselectable { "none" } else { "auto" }.into(),
        "filter" | "box-shadow" | "text-shadow" | "clip-path" if s.clip_path.is_none() => "none".into(),
        n if ["animation", "transition"].iter().any(|p| n.starts_with(p)) || n.contains("timeline") => s
            .motion
            .as_deref()
            .and_then(|m| m.text(n))
            .unwrap_or_else(|| crate::css::motion::Motion::default().text(n).unwrap_or_default()),
        "mix-blend-mode" => s.blend.text().into(),
        "backdrop-filter" | "-webkit-backdrop-filter" if s.backdrop.is_none() => "none".into(),
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            s.backdrop.iter().flat_map(|l| l.iter()).map(|f| filter(f, s.color)).collect::<Vec<_>>().join(" ")
        }
        _ => {
            if let Some(i) = side(name) {
                return size(&s.inset[i], "auto");
            }
            let mut parts = name.splitn(3, '-');
            match (parts.next(), parts.next().and_then(side), parts.next()) {
                (Some("margin"), Some(i), None) => size(&s.margin[i], "0px"),
                (Some("padding"), Some(i), None) => lp(&s.padding[i]),
                (Some("border"), Some(i), Some("width")) => px(s.borders()[i]),
                (Some("border"), Some(i), Some("style")) => s.border_style[i].text().into(),
                (Some("border"), Some(i), Some("color")) => color(s.border_color[i].unwrap_or(s.color)),
                _ => super::computed::text(&s, name, &mut |n| computed(vm, id, part, n)).unwrap_or_default(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(css_name("backgroundColor").as_deref(), Some("background-color"));
        assert_eq!(css_name("background-color").as_deref(), Some("background-color"));
        assert_eq!(css_name("webkitTransform").as_deref(), Some("-webkit-transform"));
        assert_eq!(css_name("cssFloat").as_deref(), Some("float"));
        assert_eq!(css_name("getPropertyValue"), None);
    }

    #[test]
    fn reading() {
        let s = "margin: 1px 2px; COLOR: red !important; background: url(a;b.png)";
        assert_eq!(read(s, "color"), "red");
        assert_eq!(read(s, "margin-left"), "2px");
        assert_eq!(read(s, "margin-bottom"), "1px");
        assert_eq!(read(s, "background"), "url(a;b.png)");
        assert_eq!(text_of(&entries(s)), "margin: 1px 2px; color: red !important; background: url(a;b.png);");
        assert_eq!([0.70710677, -0.0000001, 1.0, 12345.678].map(six), ["0.707107", "0", "1", "12345.7"]);
        assert!(is_valid("width", "10px") && !is_valid("width", "10") && !is_valid("display", "blok"));
    }
}
