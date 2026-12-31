//! What the user did to a page: hovering, focus and edited form fields. The
//! document itself stays unchanged, so other tabs can keep sharing it.

use crate::css::sheet::Room;
use crate::dom::{Document, NodeId};
use crate::fast::HashMap;
use crate::image::ImageData;
use crate::layout::Scrolls;
use crate::net::Post;
use std::sync::Arc;
use url::Url;

/// What a script draws on a canvas.
#[derive(Clone, Debug)]
pub struct Drawing(pub Arc<ImageData>);

impl PartialEq for Drawing {
    fn eq(&self, other: &Drawing) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub hover: Option<NodeId>,
    /// What the mouse button is held down on.
    pub active: Option<NodeId>,
    pub focus: Option<NodeId>,
    /// The user clicked last, so a focused button needs no frame.
    pub by_mouse: bool,
    /// Byte position of the text cursor in the focused field.
    pub caret: usize,
    /// The other end of what is selected there.
    pub anchor: usize,
    /// What `:scope` means while a script searches.
    pub scope: Option<NodeId>,
    /// Sizes of the elements that rules ask for with `@container`, as the last
    /// layout had them.
    pub rooms: HashMap<NodeId, Room>,
    /// Where the page and the boxes in it are scrolled to, as long as the place
    /// of something else depends on it.
    pub scrolls: (f32, Scrolls),
    /// Attributes that differ from the document; `None` means removed.
    attrs: HashMap<(NodeId, &'static str), Option<String>>,
    pub drawings: HashMap<NodeId, Drawing>,
    /// What animations inside of drawings show instead of their attributes.
    pub shown: Arc<crate::svg::timed::Shown>,
}

/// Attributes that change when the user fills in a form.
const EDITS: [&str; 4] = ["value", "checked", "selected", "open"];

impl State {
    pub fn is_default(&self) -> bool {
        self.hover.is_none()
            && self.focus.is_none()
            && self.attrs.is_empty()
            && self.drawings.is_empty()
            && self.shown.is_empty()
            && self.rooms.is_empty()
    }

    pub fn attr<'a>(&'a self, doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
        if !self.attrs.is_empty()
            && let Some((_, v)) = self.attrs.iter().find(|((n, a), _)| *n == id && *a == name)
        {
            return v.as_deref();
        }
        doc.attr(id, name)
    }

    /// Attributes of an element that may not be the ones of the document.
    pub fn attrs_of(&self, id: NodeId) -> impl Iterator<Item = &'static str> {
        self.attrs.keys().filter(move |k| k.0 == id).map(|k| k.1)
    }

    /// Elements that differ between two states.
    pub fn differences(&self, other: &State) -> Vec<NodeId> {
        let mut out = Vec::new();
        if (self.caret, self.anchor) != (other.caret, other.anchor) {
            out.extend(self.focus);
        }
        if self.by_mouse != other.by_mouse {
            out.extend(self.focus.into_iter().chain(other.focus));
        }
        for (a, b) in [(self, other), (other, self)] {
            out.extend(a.attrs.iter().filter(|(k, v)| b.attrs.get(*k) != Some(*v)).map(|(k, _)| k.0));
        }
        out
    }

    /// Back to what the document says.
    pub fn unset(&mut self, id: NodeId, name: &'static str) {
        self.attrs.remove(&(id, name));
    }

    /// The node is gone, and its number may be used again.
    pub fn forget(&mut self, id: NodeId) {
        self.attrs.retain(|(n, _), _| *n != id);
        self.drawings.remove(&id);
        for f in [&mut self.hover, &mut self.active, &mut self.focus] {
            *f = f.filter(|n| *n != id);
        }
    }

    pub fn set(&mut self, id: NodeId, name: &'static str, value: Option<String>) {
        self.attrs.insert((id, name), value);
    }

    /// What the user changed in forms: node, tag, attribute and value. Secrets
    /// are left out.
    pub fn edits(&self, doc: &Document) -> Vec<(u32, String, String, Option<String>)> {
        let is_secret = |n: NodeId| {
            let has = |a, w: &str| doc.attr(n, a).is_some_and(|v| v.to_ascii_lowercase().contains(w));
            has("type", "password") || has("autocomplete", "password") || has("autocomplete", "cc-")
        };
        let kept = self.attrs.iter().filter(|((n, a), _)| EDITS.contains(a) && !is_secret(*n));
        kept.filter_map(|((n, a), v)| Some((n.0, doc.tag(*n)?.into(), (*a).into(), v.clone()))).collect()
    }

    /// Does the same to a document that is like the one before.
    pub fn redo(&mut self, doc: &Document, edits: Vec<(u32, String, String, Option<String>)>) {
        for (n, tag, name, value) in edits {
            let node = NodeId(n);
            if (n as usize) < doc.len()
                && doc.tag(node) == Some(&tag)
                && let Some(name) = EDITS.iter().find(|e| **e == name)
            {
                self.set(node, name, value);
            }
        }
    }

    /// The place in the page that its address names.
    pub fn aim(&mut self, id: Option<NodeId>) {
        const NAME: &str = "data-fastshark-target";
        self.attrs.retain(|(n, a), _| *a != NAME || Some(*n) == id);
        if let Some(id) = id {
            self.set(id, NAME, Some(String::new()));
        }
    }

    /// Current text of a field.
    pub fn value(&self, doc: &Document, id: NodeId) -> String {
        match self.attr(doc, id, "value") {
            Some(v) => v.to_string(),
            None if doc.tag(id) == Some("textarea") => doc.text_content(id).trim_start_matches('\n').to_string(),
            None => String::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Text {
        multiline: bool,
    },
    Check,
    Radio,
    Select,
    Submit,
    Reset,
    /// The `<summary>` of a `<details>` element.
    Summary,
}

pub fn control(doc: &Document, id: NodeId) -> Option<Control> {
    if doc.attr(id, "disabled").is_some() {
        return None;
    }
    let kind = doc.attr(id, "type").unwrap_or_default().to_ascii_lowercase();
    Some(match doc.tag(id)? {
        "textarea" => Control::Text { multiline: true },
        "select" => Control::Select,
        "summary" => Control::Summary,
        "button" => match kind.as_str() {
            "reset" => Control::Reset,
            "button" => return None,
            _ => Control::Submit,
        },
        "input" => match kind.as_str() {
            "checkbox" => Control::Check,
            "radio" => Control::Radio,
            "submit" | "image" => Control::Submit,
            "reset" => Control::Reset,
            "button" | "hidden" | "file" | "color" | "range" | "date" | "month" | "week" | "time"
            | "datetime-local" => {
                return None;
            }
            _ => Control::Text { multiline: false },
        },
        _ => return None,
    })
}

/// Attributes that decide whether a value is fine.
pub const ABOUT_VALUES: [&str; 11] = [
    "value",
    "required",
    "type",
    "min",
    "max",
    "step",
    "pattern",
    "disabled",
    "readonly",
    "checked",
    "data-fastshark-bad",
];

/// What there is to say about the value of a field.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Filled {
    Wrong,
    InRange,
    OutOfRange,
    /// The button that the Enter key presses.
    Submits,
}

impl Filled {
    pub fn is(self, doc: &Document, id: NodeId, state: &State) -> bool {
        let kind = || doc.attr(id, "type").unwrap_or_default().to_ascii_lowercase();
        match self {
            Filled::Submits => {
                let is_submit = |n: NodeId| control(doc, n) == Some(Control::Submit);
                let form = is_submit(id).then(|| doc.upwards(id).find(|n| doc.tag(*n) == Some("form"))).flatten();
                form.is_some_and(|f| doc.descendants(f).find(|n| is_submit(*n)) == Some(id))
            }
            Filled::Wrong => is_wrong(doc, id, state, &kind()),
            Filled::InRange | Filled::OutOfRange => {
                let has = |n: &str| doc.attr(id, n).is_some();
                doc.tag(id) == Some("input")
                    && (has("min") || has("max"))
                    && !has("disabled")
                    && !has("readonly")
                    && is_outside(doc, id, &state.value(doc, id), &kind()) == Some(self == Filled::OutOfRange)
            }
        }
    }
}

/// Whether a value is below the smallest or above the largest one. `None` if
/// this kind of field knows none.
fn is_outside(doc: &Document, id: NodeId, value: &str, kind: &str) -> Option<bool> {
    let limit = |n: &str| doc.attr(id, n).map(str::trim).filter(|v| !v.is_empty());
    match kind {
        "number" | "range" => {
            let number = |v: &str| v.trim().parse::<f64>().ok();
            let Some(v) = number(value) else { return Some(false) };
            let (min, max) = (limit("min").and_then(number), limit("max").and_then(number));
            Some(min.is_some_and(|m| v < m) || max.is_some_and(|m| v > m))
        }
        // They are written so that the order of the letters is that of time.
        "date" | "month" | "week" | "time" | "datetime-local" => Some(
            !value.is_empty() && (limit("min").is_some_and(|m| value < m) || limit("max").is_some_and(|m| value > m)),
        ),
        _ => None,
    }
}

fn is_wrong(doc: &Document, id: NodeId, state: &State, kind: &str) -> bool {
    let has = |n: &str| doc.attr(id, n).is_some();
    let tag = doc.tag(id).unwrap_or_default();
    if !matches!(tag, "input" | "select" | "textarea" | "button") || has("disabled") || has("readonly") {
        return false;
    }
    if state.attr(doc, id, "data-fastshark-bad").is_some() {
        return true;
    }
    let is_checked = |n: NodeId| state.attr(doc, n, "checked").is_some();
    if tag == "select" {
        let options = || doc.descendants(id).filter(|n| doc.tag(*n) == Some("option"));
        let chosen = options().find(|n| state.attr(doc, *n, "selected").is_some()).or_else(|| options().next());
        let value = chosen.map(|n| doc.attr(n, "value").map_or_else(|| doc.text_content(n), Into::into));
        return has("required") && value.is_none_or(|v| v.trim().is_empty());
    }
    match kind {
        "checkbox" => return has("required") && !is_checked(id),
        "radio" => {
            let name = doc.attr(id, "name").filter(|n| !n.is_empty());
            let form = doc.upwards(id).find(|n| doc.tag(*n) == Some("form")).unwrap_or(Document::ROOT);
            let is_mate = |n: &NodeId| {
                doc.tag(*n) == Some("input") && doc.attr(*n, "type") == Some("radio") && doc.attr(*n, "name") == name
            };
            if name.is_none() {
                return has("required") && !is_checked(id);
            }
            let all: Vec<NodeId> = doc.descendants(form).filter(is_mate).collect();
            return all.iter().any(|n| doc.attr(*n, "required").is_some()) && !all.into_iter().any(is_checked);
        }
        "hidden" | "submit" | "button" | "reset" | "image" => return false,
        _ if tag == "button" => return false,
        _ => {}
    }
    let value = state.value(doc, id);
    if value.is_empty() {
        return has("required") && !matches!(kind, "range" | "color");
    }
    if matches!(kind, "" | "text" | "search" | "url" | "tel" | "email" | "password")
        && let Some(p) = doc.attr(id, "pattern").filter(|_| tag == "input")
    {
        use fastshark_js::regex::{Options, Program};
        let source: Vec<u16> = format!("^(?:{p})$").encode_utf16().collect();
        let program = Options::parse("v").and_then(|o| Program::compile(&source, o).ok());
        let text: Vec<u16> = value.encode_utf16().collect();
        if program.is_some_and(|p| matches!(p.exec(&text, 0), Ok(None))) {
            return true;
        }
    }
    let is_mail = |v: &str| {
        let ok = |c: char| c.is_ascii_alphanumeric() || ".!#$%&'*+/=?^_`{|}~-".contains(c);
        v.trim().split_once('@').is_some_and(|(name, host)| {
            let label = |l: &str| {
                !l.is_empty()
                    && l.len() < 64
                    && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                    && !l.starts_with('-')
                    && !l.ends_with('-')
            };
            !name.is_empty() && name.chars().all(ok) && host.split('.').all(label)
        })
    };
    match kind {
        "email" if has("multiple") => !value.split(',').all(is_mail),
        "email" => !is_mail(&value),
        "url" => Url::parse(value.trim()).is_err(),
        "number" | "range" => {
            let number = |n: &str| doc.attr(id, n).and_then(|v| v.trim().parse::<f64>().ok());
            let step = match doc.attr(id, "step") {
                Some(s) if s.eq_ignore_ascii_case("any") => None,
                _ => Some(number("step").filter(|s| *s > 0.0).unwrap_or(1.0)),
            };
            let Ok(v) = value.trim().parse::<f64>() else { return false };
            let from = number("min").or_else(|| number("value")).unwrap_or(0.0);
            let is_between = |s: f64| ((v - from) / s - ((v - from) / s).round()).abs() > 1e-6;
            is_outside(doc, id, &value, kind) == Some(true) || step.is_some_and(is_between)
        }
        _ => is_outside(doc, id, &value, kind) == Some(true),
    }
}

/// Whether the options of a `<select>` are always there to be seen.
pub fn is_list_box(doc: &Document, id: NodeId) -> bool {
    let size = doc.attr(id, "size").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(0);
    doc.tag(id) == Some("select") && (size > 1 || doc.attr(id, "multiple").is_some())
}

/// The control that a click on `id` operates, looking through labels.
pub fn control_at(doc: &Document, id: NodeId) -> Option<(NodeId, Control)> {
    let mut n = Some(id);
    while let Some(e) = n {
        if let Some(c) = control(doc, e) {
            return Some((e, c));
        }
        if doc.tag(e) == Some("label") {
            let target = match doc.attr(e, "for") {
                Some(name) => doc.descendants(Document::ROOT).find(|n| doc.attr(*n, "id") == Some(name)),
                None => doc.descendants(e).find(|n| control(doc, *n).is_some()),
            }?;
            return Some((target, control(doc, target)?));
        }
        if doc.tag(e) == Some("a") {
            return None;
        }
        n = doc.parent(e);
    }
    None
}

/// The next text field in the page, for the Tab key.
pub fn next_field(doc: &Document, from: Option<NodeId>, backwards: bool) -> Option<NodeId> {
    let fields: Vec<NodeId> = doc
        .descendants(Document::ROOT)
        .filter(|n| matches!(control(doc, *n), Some(Control::Text { .. } | Control::Select)))
        .collect();
    let at = from.and_then(|f| fields.iter().position(|n| *n == f));
    let n = fields.len();
    let i = match (at, backwards) {
        (Some(i), false) => (i + 1) % n,
        (Some(i), true) => (i + n - 1) % n,
        (None, _) => 0,
    };
    fields.get(i).copied()
}

pub fn form_of(doc: &Document, id: NodeId) -> Option<NodeId> {
    match doc.attr(id, "form") {
        Some(name) => doc.descendants(Document::ROOT).find(|n| doc.attr(*n, "id") == Some(name)),
        None => doc.closest(id, "form"),
    }
}

impl State {
    pub fn toggle(&mut self, doc: &Document, id: NodeId, c: Control) {
        let flag = |on: bool| on.then(String::new);
        match c {
            Control::Check => {
                let on = self.attr(doc, id, "checked").is_some();
                self.set(id, "checked", flag(!on));
            }
            Control::Radio => {
                let (form, name) = (form_of(doc, id), doc.attr(id, "name"));
                let group = |n: &NodeId| {
                    control(doc, *n) == Some(Control::Radio) && doc.attr(*n, "name") == name && form_of(doc, *n) == form
                };
                for other in doc.descendants(Document::ROOT).filter(group) {
                    self.set(other, "checked", flag(other == id));
                }
            }
            Control::Summary => {
                if let Some(d) = doc.parent(id).filter(|d| doc.tag(*d) == Some("details")) {
                    let open = self.attr(doc, d, "open").is_some();
                    self.set(d, "open", flag(!open));
                }
            }
            Control::Reset => {
                let form = form_of(doc, id);
                self.attrs.retain(|(n, a), _| *a == "open" || form_of(doc, *n) != form);
            }
            Control::Select => self.select_next(doc, id, 1),
            Control::Text { .. } | Control::Submit => {}
        }
    }

    pub fn selected(&self, doc: &Document, select: NodeId) -> Option<NodeId> {
        let options = || doc.descendants(select).filter(|n| doc.tag(*n) == Some("option"));
        options().find(|n| self.attr(doc, *n, "selected").is_some()).or_else(|| options().next())
    }

    /// Moves the choice of a `<select>` by `step`, going around at the ends.
    pub fn select_next(&mut self, doc: &Document, select: NodeId, step: isize) {
        let options: Vec<NodeId> = doc.descendants(select).filter(|n| doc.tag(*n) == Some("option")).collect();
        if options.is_empty() {
            return;
        }
        let now = self.selected(doc, select).and_then(|s| options.iter().position(|o| *o == s)).unwrap_or(0);
        let next = (now as isize + step).rem_euclid(options.len() as isize) as usize;
        for (i, o) in options.iter().enumerate() {
            self.set(*o, "selected", (i == next).then(String::new));
        }
    }

    /// What submitting the form around `id` sends. `None` without a form or
    /// when only a script could handle it.
    pub fn submit(
        &self,
        doc: &Document,
        base: &Url,
        encoding: &'static encoding_rs::Encoding,
        id: NodeId,
    ) -> Option<(Url, Option<Post>)> {
        let form = form_of(doc, id)?;
        // A button may override the settings of its form.
        let button = control(doc, id) == Some(Control::Submit);
        let setting = |own: &str, name: &str| {
            doc.attr(id, own).filter(|_| button).or_else(|| doc.attr(form, name)).unwrap_or_default().trim().to_string()
        };
        let method = setting("formmethod", "method").to_ascii_lowercase();
        let mut url = base.join(&setting("formaction", "action")).ok()?;
        if method == "dialog" || !matches!(url.scheme(), "http" | "https" | "file" | "fastshark") {
            return None;
        }
        let fields = self.fields(doc, form, id);
        let encode = |s: &str| encoding.encode(s).0.into_owned();
        let pairs = || {
            let part = |s: &str| url::form_urlencoded::byte_serialize(&encode(s)).collect::<String>();
            fields.iter().map(|(n, v)| format!("{}={}", part(n), part(v))).collect::<Vec<_>>().join("&")
        };
        if method != "post" {
            url.set_fragment(None);
            let query = pairs();
            url.set_query((!query.is_empty()).then_some(&query));
            return Some((url, None));
        }
        let post = if setting("formenctype", "enctype").eq_ignore_ascii_case("multipart/form-data") {
            multipart(&fields, encode)
        } else {
            Post { content_type: "application/x-www-form-urlencoded".into(), body: pairs().into_bytes() }
        };
        Some((url, Some(post)))
    }

    /// Names and values of a form, in document order.
    fn fields(&self, doc: &Document, form: NodeId, pressed: NodeId) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for n in doc.descendants(Document::ROOT).filter(|n| form_of(doc, *n) == Some(form)) {
            let Some(name) = doc.attr(n, "name").filter(|n| !n.is_empty()) else { continue };
            let fieldset = doc.closest(n, "fieldset").is_some_and(|f| doc.attr(f, "disabled").is_some());
            let is = |kind: &str| doc.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case(kind));
            let hidden = is("hidden");
            let value = match control(doc, n) {
                _ if fieldset || doc.attr(n, "disabled").is_some() => continue,
                _ if hidden && doc.tag(n) == Some("input") => self.value(doc, n),
                None if doc.tag(n) == Some("input") && !is("button") => match self.value(doc, n) {
                    v if v.is_empty() && is("range") => "50".into(),
                    v if v.is_empty() && is("color") => "#000000".into(),
                    _ if is("file") => self.attr(doc, n, "chosen").unwrap_or_default().to_string(),
                    v => v,
                },
                Some(Control::Text { .. }) => self.value(doc, n),
                Some(Control::Check | Control::Radio) => {
                    if self.attr(doc, n, "checked").is_none() {
                        continue;
                    }
                    doc.attr(n, "value").unwrap_or("on").to_string()
                }
                Some(Control::Select) => match self.selected(doc, n) {
                    Some(o) => {
                        doc.attr(o, "value").map_or_else(|| doc.text_content(o).trim().to_string(), str::to_string)
                    }
                    None => continue,
                },
                // Only the button that was pressed counts.
                Some(Control::Submit) if n == pressed => doc.attr(n, "value").unwrap_or_default().to_string(),
                _ => continue,
            };
            // Line ends travel as CR LF.
            out.push((name.to_string(), value.replace("\r\n", "\n").replace('\n', "\r\n")));
        }
        out
    }
}

fn multipart(fields: &[(String, String)], encode: impl Fn(&str) -> Vec<u8>) -> Post {
    // The boundary must not occur in the data; its hash cannot be guessed by it.
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    fields.iter().for_each(|(n, v)| hash.update(format!("{n}\n{v}\n")));
    let hash: String = hash.finalize()[..12].iter().map(|b| format!("{b:02x}")).collect();
    let boundary = format!("----Fastshark{hash}");
    let mut body = Vec::new();
    for (n, v) in fields {
        let name = n.replace('"', "%22").replace(['\r', '\n'], "%0A");
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"").bytes());
        body.extend(encode(&name));
        body.extend(b"\"\r\n\r\n");
        body.extend(encode(v));
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").bytes());
    Post { content_type: format!("multipart/form-data; boundary={boundary}"), body }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    #[test]
    fn multipart_forms() {
        let p = multipart(&[("a\"b".into(), "é".into())], |s| s.as_bytes().to_vec());
        let b = p.content_type.split_once("boundary=").expect("boundary").1;
        let want = format!("--{b}\r\nContent-Disposition: form-data; name=\"a%22b\"\r\n\r\né\r\n--{b}--\r\n");
        assert_eq!(String::from_utf8(p.body).expect("utf-8"), want);
    }

    #[test]
    fn forms() {
        let doc = html::parse(
            "<form action='/s?old=1#x'><label for=q>K</label><input id=q name=q value=a><input type=hidden name=h value=1>
             <input type=checkbox name=c><input type=radio name=r value=1 checked><input type=radio name=r value=2 id=r2>
             <select name=s><option>x<option value=yy>y</select><button name=b value=go>OK</button><input name=no disabled></form>
             <details><summary>s</summary></details><form method=post><input id=p name=pw></form>",
        );
        let find = |f: &dyn Fn(NodeId) -> bool| doc.descendants(Document::ROOT).find(|n| f(*n)).expect("node");
        let id = |v: &str| find(&|n| doc.attr(n, "id") == Some(v));
        let tag = |v: &str| find(&|n| doc.tag(n) == Some(v));
        let base = Url::parse("https://a.com/b").expect("url");
        let mut s = State::default();
        let text = Control::Text { multiline: false };
        assert_eq!(control_at(&doc, doc.first_child(tag("label")).expect("text")), Some((id("q"), text)));
        s.set(id("q"), "value", Some("á b".into()));
        s.toggle(&doc, id("r2"), Control::Radio);
        s.toggle(&doc, tag("select"), Control::Select);
        let (url, post) = s.submit(&doc, &base, encoding_rs::UTF_8, tag("button")).expect("form");
        assert_eq!((url.as_str(), post), ("https://a.com/s?q=%C3%A1+b&h=1&r=2&s=yy&b=go", None));
        let (url, _) = s.submit(&doc, &base, encoding_rs::WINDOWS_1250, id("q")).expect("form");
        assert_eq!(url.query(), Some("q=%E1+b&h=1&r=2&s=yy"));
        s.toggle(&doc, tag("summary"), Control::Summary);
        assert_eq!(s.attr(&doc, tag("details"), "open"), Some(""));
        s.set(id("p"), "value", Some("x&\ny".into()));
        let (url, post) = s.submit(&doc, &base, encoding_rs::UTF_8, id("p")).expect("form");
        assert_eq!((url.as_str(), post.map(|p| p.body)), ("https://a.com/b", Some(b"pw=x%26%0D%0Ay".to_vec())));
        assert!(!s.is_default() && State::default().is_default());
        assert_eq!(next_field(&doc, Some(id("p")), false), Some(id("q")));
    }
}
