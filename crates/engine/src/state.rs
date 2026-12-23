//! What the user did to a page: hovering, focus and edited form fields. The
//! document itself stays unchanged, so other tabs can keep sharing it.

use crate::dom::{Document, NodeId};
use std::collections::HashMap;
use url::Url;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub hover: Option<NodeId>,
    pub focus: Option<NodeId>,
    /// Byte position of the text cursor in the focused field.
    pub caret: usize,
    /// Attributes that differ from the document; `None` means removed.
    attrs: HashMap<(NodeId, &'static str), Option<String>>,
}

impl State {
    pub fn is_default(&self) -> bool {
        self.hover.is_none() && self.focus.is_none() && self.attrs.is_empty()
    }

    pub fn attr<'a>(&'a self, doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
        if !self.attrs.is_empty()
            && let Some((_, v)) = self.attrs.iter().find(|((n, a), _)| *n == id && *a == name)
        {
            return v.as_deref();
        }
        doc.attr(id, name)
    }

    pub fn set(&mut self, id: NodeId, name: &'static str, value: Option<String>) {
        self.attrs.insert((id, name), value);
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

fn control(doc: &Document, id: NodeId) -> Option<Control> {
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
            "button" | "hidden" | "file" | "color" | "range" => return None,
            _ => Control::Text { multiline: false },
        },
        _ => return None,
    })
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

fn form_of(doc: &Document, id: NodeId) -> Option<NodeId> {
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

    /// Address that submitting the form of `id` leads to. `None` without a
    /// form; an error text for methods that are not supported yet.
    pub fn submit(&self, doc: &Document, base: &Url, id: NodeId) -> Option<Result<Url, String>> {
        let form = form_of(doc, id)?;
        let method = doc.attr(form, "method").unwrap_or("get");
        if !method.eq_ignore_ascii_case("get") {
            return Some(Err("Az adatok elküldése (POST) a következő lépésben készül el.".into()));
        }
        let mut url = base.join(doc.attr(form, "action").unwrap_or_default().trim()).ok()?;
        url.set_fragment(None);
        {
            let mut query = url.query_pairs_mut();
            query.clear();
            for n in doc.descendants(Document::ROOT).filter(|n| form_of(doc, *n) == Some(form)) {
                let Some(name) = doc.attr(n, "name").filter(|n| !n.is_empty()) else { continue };
                let hidden = doc.attr(n, "type").is_some_and(|t| t.eq_ignore_ascii_case("hidden"));
                let value = match control(doc, n) {
                    _ if doc.attr(n, "disabled").is_some() => continue,
                    _ if hidden => self.value(doc, n),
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
                    Some(Control::Submit) if n == id => doc.attr(n, "value").unwrap_or_default().to_string(),
                    _ => continue,
                };
                query.append_pair(name, &value);
            }
        }
        if url.query() == Some("") {
            url.set_query(None);
        }
        Some(Ok(url))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    #[test]
    fn forms() {
        let doc = html::parse(
            "<form action='/s?old=1#x'><label for=q>K</label><input id=q name=q value=a><input type=hidden name=h value=1>
             <input type=checkbox name=c><input type=radio name=r value=1 checked><input type=radio name=r value=2 id=r2>
             <select name=s><option>x<option value=yy>y</select><button name=b value=go>OK</button><input name=no disabled></form>
             <details><summary>s</summary></details><form method=post><input id=p></form>",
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
        let url = s.submit(&doc, &base, tag("button")).expect("form").expect("get");
        assert_eq!(url.as_str(), "https://a.com/s?q=%C3%A1+b&h=1&r=2&s=yy&b=go");
        s.toggle(&doc, tag("summary"), Control::Summary);
        assert_eq!(s.attr(&doc, tag("details"), "open"), Some(""));
        assert!(s.submit(&doc, &base, id("p")).expect("form").is_err());
        assert!(!s.is_default() && State::default().is_default());
        assert_eq!(next_field(&doc, Some(id("p")), false), Some(id("q")));
    }
}
