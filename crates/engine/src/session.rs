//! What the user does to the form fields of a page. Used directly for plain
//! pages, and by the thread of the scripts for the others.

use crate::dom::{Document, NodeId};
use crate::state::{Control, State, control_at, next_field};
use std::sync::Arc;

/// Text being edited in the address bar or in a form.
#[derive(Clone, Debug, Default)]
pub struct TextField {
    pub text: String,
    pub cursor: usize,
    pub focused: bool,
    pub all_selected: bool,
    pub multiline: bool,
}

impl TextField {
    pub fn focus(&mut self) {
        self.focused = true;
        self.all_selected = !self.text.is_empty();
        self.cursor = self.text.len();
    }

    pub fn set(&mut self, text: &str) {
        *self = TextField { text: text.to_string(), cursor: text.len(), ..Default::default() };
    }

    pub fn insert(&mut self, s: &str) {
        if std::mem::take(&mut self.all_selected) {
            self.text.clear();
            self.cursor = 0;
        }
        let s: String = s.chars().filter(|c| !c.is_control() || *c == '\n' && self.multiline).collect();
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    pub fn step(&mut self, forward: bool) {
        if std::mem::take(&mut self.all_selected) {
            self.cursor = if forward { self.text.len() } else { 0 };
            return;
        }
        self.cursor = self.neighbour(forward);
    }

    fn neighbour(&self, forward: bool) -> usize {
        if forward {
            self.cursor + self.text[self.cursor..].chars().next().map_or(0, char::len_utf8)
        } else {
            self.cursor - self.text[..self.cursor].chars().next_back().map_or(0, char::len_utf8)
        }
    }

    pub fn delete(&mut self, forward: bool) {
        if std::mem::take(&mut self.all_selected) {
            self.text.clear();
            self.cursor = 0;
            return;
        }
        let other = self.neighbour(forward);
        self.text.replace_range(self.cursor.min(other)..self.cursor.max(other), "");
        self.cursor = self.cursor.min(other);
    }
}

/// A key, named as scripts know it.
#[derive(Clone, Debug, Default)]
pub struct Key {
    /// Such as `a`, `Enter` or `ArrowLeft`.
    pub key: String,
    /// The place on the keyboard, such as `KeyA`.
    pub code: String,
    /// What it types.
    pub text: Option<String>,
    pub repeat: bool,
    pub modifiers: Modifiers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub meta: bool,
}

/// The form field the user is typing into.
#[derive(Clone, Debug)]
pub struct Field {
    pub node: NodeId,
    pub text: TextField,
}

/// What a key or click led to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Not for a form field.
    None,
    Done,
    /// The text of this field is another one now.
    Edited(NodeId),
    /// Something else was chosen in this list or box.
    Chosen(NodeId),
    Focus(Option<NodeId>),
    Submit(NodeId),
    Reset(NodeId),
}

#[derive(Default)]
pub struct Session {
    /// What the user changed in the page.
    pub state: Arc<State>,
    /// Editor of the focused form field.
    pub field: Option<Field>,
}

impl Session {
    /// The user touched the mouse, or the keyboard. Returns whether that
    /// changes how the page looks.
    pub fn used(&mut self, mouse: bool) -> bool {
        if self.state.by_mouse == mouse {
            return false;
        }
        Arc::make_mut(&mut self.state).by_mouse = mouse;
        self.state.focus.is_some()
    }

    /// Moves the text cursor. Returns whether anything changed.
    pub fn focus(&mut self, doc: &Document, node: Option<NodeId>) -> bool {
        if node == self.state.focus {
            return false;
        }
        self.field = node.and_then(|n| {
            let Some((_, Control::Text { multiline })) = control_at(doc, n).filter(|(c, _)| *c == n) else {
                return None;
            };
            let mut text = TextField { multiline, ..Default::default() };
            text.insert(&self.state.value(doc, n));
            Some(Field { node: n, text })
        });
        let state = Arc::make_mut(&mut self.state);
        state.focus = node;
        state.caret = self.field.as_ref().map_or(0, |f| f.text.cursor);
        true
    }

    /// The default action of a click on a control, without moving the focus.
    pub fn operate(&mut self, doc: &Document, node: NodeId, control: Control) -> Effect {
        match control {
            Control::Text { .. } => Effect::Focus(Some(node)),
            Control::Submit => Effect::Submit(node),
            Control::Reset => {
                Arc::make_mut(&mut self.state).toggle(doc, node, control);
                Effect::Reset(node)
            }
            c => {
                Arc::make_mut(&mut self.state).toggle(doc, node, c);
                if c == Control::Summary { Effect::Done } else { Effect::Chosen(node) }
            }
        }
    }

    pub fn key(&mut self, doc: &Document, k: &Key) -> Effect {
        if k.key == "Tab" {
            return Effect::Focus(next_field(doc, self.state.focus, k.modifiers.shift));
        }
        let Some(focus) = self.state.focus else { return Effect::None };
        let Some(f) = &mut self.field else {
            // Perhaps a focused `<select>`.
            let step = match (k.key.as_str(), doc.tag(focus)) {
                ("ArrowDown", Some("select")) => 1,
                ("ArrowUp", Some("select")) => -1,
                _ => return Effect::None,
            };
            Arc::make_mut(&mut self.state).select_next(doc, focus, step);
            return Effect::Chosen(focus);
        };
        let before = f.text.text.clone();
        match k.key.as_str() {
            "Enter" if !f.text.multiline => return Effect::Submit(focus),
            "Enter" => f.text.insert("\n"),
            "Escape" => return Effect::Focus(None),
            "Backspace" => f.text.delete(false),
            "Delete" => f.text.delete(true),
            "ArrowLeft" => f.text.step(false),
            "ArrowRight" => f.text.step(true),
            "Home" => (f.text.cursor, f.text.all_selected) = (0, false),
            "End" => (f.text.cursor, f.text.all_selected) = (f.text.text.len(), false),
            _ => match &k.text {
                Some(text) => f.text.insert(text),
                None => return Effect::None,
            },
        }
        let changed = before != f.text.text;
        self.edited();
        if changed { Effect::Edited(focus) } else { Effect::Done }
    }

    /// Copies the edited text into the page.
    pub fn edited(&mut self) {
        if let Some(f) = &self.field {
            let state = Arc::make_mut(&mut self.state);
            state.set(f.node, "value", Some(f.text.text.clone()));
            state.caret = f.text.cursor;
        }
    }

    /// Cuts or copies what is selected in the focused field. `None` means no
    /// field has the focus.
    pub fn copy(&mut self, doc: &Document, cut: bool) -> Option<Option<String>> {
        let f = self.field.as_mut()?;
        // Passwords stay in their field.
        let secret = doc.attr(f.node, "type").is_some_and(|t| t.eq_ignore_ascii_case("password"));
        if secret || !f.text.all_selected {
            return Some(None);
        }
        let text = f.text.text.clone();
        if cut {
            f.text.delete(true);
            self.edited();
        }
        Some(Some(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing() {
        let doc = crate::html::parse(
            "<input id=a value=x><select id=s><option>1<option>2</select><input id=c type=checkbox>",
        );
        let id = |s: &str| doc.by_id(s).expect("id");
        let key = |k: &str| Key { key: k.into(), text: (k.len() == 1).then(|| k.into()), ..Default::default() };
        let mut s = Session::default();
        assert_eq!(s.key(&doc, &key("a")), Effect::None);
        assert_eq!(s.key(&doc, &key("Tab")), Effect::Focus(Some(id("a"))));
        assert!(s.focus(&doc, Some(id("a"))) && !s.focus(&doc, Some(id("a"))));
        assert_eq!(s.key(&doc, &key("b")), Effect::Edited(id("a")));
        assert_eq!(s.key(&doc, &key("ArrowLeft")), Effect::Done);
        assert_eq!(s.key(&doc, &key("é")), Effect::None); // types nothing
        assert_eq!(s.key(&doc, &key("Delete")), Effect::Edited(id("a")));
        assert_eq!(s.state.value(&doc, id("a")), "x");
        assert_eq!(s.key(&doc, &key("Enter")), Effect::Submit(id("a")));
        s.focus(&doc, Some(id("s")));
        assert_eq!(s.key(&doc, &key("ArrowDown")), Effect::Chosen(id("s")));
        assert_eq!(s.operate(&doc, id("c"), Control::Check), Effect::Chosen(id("c")));
        assert_eq!(s.state.attr(&doc, id("c"), "checked"), Some(""));
    }
}

#[cfg(test)]
mod focus_tests {
    use super::*;
    use crate::css::selector::parse_list;

    #[test]
    fn frames_are_for_the_keyboard() {
        let doc = crate::html::parse("<button>a</button><input>");
        let find = |t: &str| doc.descendants(Document::ROOT).find(|n| doc.tag(*n) == Some(t)).expect("element");
        let (mut s, rule) = (Session::default(), parse_list(":focus-visible").expect("selector"));
        let on = |s: &Session, t: &str| rule.iter().any(|r| r.matches(&doc, find(t), &s.state));
        s.focus(&doc, Some(find("button")));
        assert!(on(&s, "button"));
        assert!(s.used(true) && !on(&s, "button") && !s.used(true));
        s.focus(&doc, Some(find("input")));
        assert!(on(&s, "input") && !on(&s, "button"));
        s.focus(&doc, Some(find("button")));
        assert!(s.used(false) && on(&s, "button"));
    }
}
