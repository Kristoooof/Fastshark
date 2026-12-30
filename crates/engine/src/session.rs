//! What the user does to the form fields of a page. Used directly for plain
//! pages, and by the thread of the scripts for the others.

use crate::dom::{Document, NodeId};
use crate::state::{Control, State, control_at, next_field};
use std::ops::Range;
use std::sync::Arc;

/// Text being edited in the address bar or in a form.
#[derive(Clone, Debug, Default)]
pub struct TextField {
    pub text: String,
    pub cursor: usize,
    /// The other end of what is selected; the cursor itself if nothing is.
    pub anchor: usize,
    pub focused: bool,
    pub multiline: bool,
    /// What it was before, and what was taken back.
    done: Vec<Step>,
    undone: Vec<Step>,
    /// More typing belongs to the last step.
    typing: bool,
}

type Step = (String, usize, usize);

impl TextField {
    pub fn focus(&mut self) {
        self.focused = true;
        self.select_all();
    }

    pub fn select_all(&mut self) {
        (self.anchor, self.cursor) = (0, self.text.len());
    }

    pub fn set(&mut self, text: &str) {
        let end = text.len();
        *self = TextField {
            text: text.to_string(),
            cursor: end,
            anchor: end,
            multiline: self.multiline,
            ..Default::default()
        };
    }

    pub fn selection(&self) -> Range<usize> {
        self.cursor.min(self.anchor)..self.cursor.max(self.anchor)
    }

    /// The same with a dot for each character.
    pub fn dots(&self) -> TextField {
        let at = |i: usize| self.text[..i].chars().count() * '•'.len_utf8();
        TextField {
            text: "•".repeat(self.text.chars().count()),
            cursor: at(self.cursor),
            anchor: at(self.anchor),
            focused: self.focused,
            ..Default::default()
        }
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection()]
    }

    /// Moves the cursor, and with it only one end of the selection.
    pub fn go(&mut self, to: usize, extend: bool) {
        self.cursor = to.min(self.text.len());
        while !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
        if !extend {
            self.anchor = self.cursor;
        }
        self.typing = false;
    }

    /// Remembers how it is now, before something changes.
    fn keep(&mut self, typing: bool) {
        if !(typing && self.typing) {
            self.done.push((self.text.clone(), self.cursor, self.anchor));
            let more = self.done.len().saturating_sub(200);
            self.done.drain(..more);
        }
        self.undone.clear();
        self.typing = typing;
    }

    pub fn undo(&mut self, again: bool) {
        let (from, to) = if again { (&mut self.undone, &mut self.done) } else { (&mut self.done, &mut self.undone) };
        if let Some(s) = from.pop() {
            let old = std::mem::replace(&mut self.text, s.0);
            to.push((old, self.cursor, self.anchor));
            (self.cursor, self.anchor, self.typing) = (s.1, s.2, false);
        }
    }

    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control() || *c == '\n' && self.multiline).collect();
        let range = self.selection();
        if s.is_empty() && range.is_empty() {
            return;
        }
        // One word is taken back at once, but not all that was typed.
        let is_letter = s.chars().count() == 1 && !s.contains([' ', '\n']);
        self.keep(range.is_empty() && is_letter);
        self.typing = is_letter;
        self.text.replace_range(range.clone(), &s);
        self.cursor = range.start + s.len();
        self.anchor = self.cursor;
    }

    /// Where one character, or one word, further is.
    pub fn neighbour(&self, from: usize, forward: bool, word: bool) -> usize {
        let one = |at: usize| {
            if forward {
                self.text[at..].chars().next().map(|c| (at + c.len_utf8(), c))
            } else {
                self.text[..at].chars().next_back().map(|c| (at - c.len_utf8(), c))
            }
        };
        if !word {
            return one(from).map_or(from, |n| n.0);
        }
        // Over the white space, and then over characters of one kind.
        let kind = |c: char| if c.is_whitespace() { 0 } else { 1 + u8::from(!c.is_alphanumeric() && c != '_') };
        let (mut at, mut first) = (from, 0);
        while let Some((next, c)) = one(at) {
            let k = kind(c);
            if first == 0 {
                first = k;
            } else if k != first {
                break;
            }
            at = next;
        }
        at
    }

    /// The word around a place, or the white space.
    pub fn word_around(&self, at: usize) -> Range<usize> {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        let here = self.text[at..].chars().next().or_else(|| self.text[..at].chars().next_back());
        let Some(here) = here.map(is_word) else { return at..at };
        let start = self.text[..at].char_indices().rev().take_while(|(_, c)| is_word(*c) == here).last();
        let end = self.text[at..].char_indices().find(|(_, c)| is_word(*c) != here);
        start.map_or(at, |s| s.0)..end.map_or(self.text.len(), |e| at + e.0)
    }

    pub fn delete(&mut self, forward: bool, word: bool) {
        let mut range = self.selection();
        if range.is_empty() {
            let other = self.neighbour(self.cursor, forward, word);
            range = self.cursor.min(other)..self.cursor.max(other);
        }
        if range.is_empty() {
            return;
        }
        self.keep(false);
        self.cursor = range.start;
        self.anchor = range.start;
        self.text.replace_range(range, "");
    }

    /// Keys that move or delete. Returns whether it was one.
    pub fn key(&mut self, name: &str, m: Modifiers) -> bool {
        let word = m.ctrl || m.alt;
        let line = |s: &TextField| {
            let start = s.text[..s.cursor].rfind('\n').map_or(0, |i| i + 1);
            (start, s.text[s.cursor..].find('\n').map_or(s.text.len(), |i| s.cursor + i))
        };
        match name {
            "ArrowLeft" | "ArrowRight" => {
                let forward = name == "ArrowRight";
                let range = self.selection();
                let to = match () {
                    // What was selected is left at one of its ends.
                    () if range.is_empty() || m.shift => self.neighbour(self.cursor, forward, word),
                    () if forward => range.end,
                    () => range.start,
                };
                self.go(to, m.shift);
            }
            "Home" => self.go(if word { 0 } else { line(self).0 }, m.shift),
            "End" => self.go(if word { self.text.len() } else { line(self).1 }, m.shift),
            "ArrowUp" => self.go(0, m.shift),
            "ArrowDown" => self.go(self.text.len(), m.shift),
            "Backspace" => self.delete(false, word),
            "Delete" => self.delete(true, word),
            "z" | "Z" if m.ctrl || m.meta => self.undo(m.shift),
            "y" | "Y" if m.ctrl => self.undo(true),
            _ => return false,
        }
        true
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
    /// The window does something with it unless the page does. It wants to hear
    /// this number then.
    pub ask: u32,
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
            text.set(&self.state.value(doc, n));
            Some(Field { node: n, text })
        });
        let state = Arc::make_mut(&mut self.state);
        state.focus = node;
        state.caret = self.field.as_ref().map_or(0, |f| f.text.cursor);
        state.anchor = state.caret;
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
            name => {
                if !f.text.key(name, k.modifiers) {
                    match &k.text {
                        Some(text) => f.text.insert(text),
                        None => return Effect::None,
                    }
                }
            }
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
            (state.caret, state.anchor) = (f.text.cursor, f.text.anchor);
        }
    }

    /// Cuts or copies what is selected in the focused field. `None` means no
    /// field has the focus.
    pub fn copy(&mut self, doc: &Document, cut: bool) -> Option<Option<String>> {
        let f = self.field.as_mut()?;
        // Passwords stay in their field.
        let secret = doc.attr(f.node, "type").is_some_and(|t| t.eq_ignore_ascii_case("password"));
        if secret || f.text.selection().is_empty() {
            return Some(None);
        }
        let text = f.text.selected().to_string();
        if cut {
            f.text.delete(true, false);
            self.edited();
        }
        Some(Some(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selecting() {
        let (shift, ctrl) =
            (Modifiers { shift: true, ..Default::default() }, Modifiers { ctrl: true, ..Default::default() });
        let mut f = TextField { multiline: true, ..Default::default() };
        f.insert("alma, körte\nszilva");
        assert!(f.key("ArrowLeft", ctrl) && f.key("ArrowLeft", shift) && f.key("ArrowLeft", shift));
        assert_eq!((f.selected(), f.cursor), ("e\n", 11));
        f.key("ArrowRight", Modifiers::default());
        assert_eq!((f.cursor, f.selection().is_empty()), (13, true));
        f.key("Home", ctrl);
        f.key("Delete", ctrl);
        assert_eq!(f.text, ", körte\nszilva");
        assert_eq!((f.word_around(3), f.word_around(0)), (2..8, 0..2));
        f.key("End", shift);
        f.insert("x");
        f.insert("y");
        assert_eq!(f.text, "xy\nszilva");
        f.key("z", ctrl);
        f.key("z", ctrl);
        assert_eq!(f.text, "alma, körte\nszilva");
        f.key("y", ctrl);
        assert_eq!(f.text, ", körte\nszilva");
        f.select_all();
        f.key("Backspace", ctrl);
        assert_eq!((f.text.as_str(), f.cursor), ("", 0));
    }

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
