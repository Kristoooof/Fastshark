//! Tree construction, following the insertion rules of the HTML standard that
//! matter for real pages: implied tags, active formatting elements with the
//! adoption agency algorithm, and foster parenting around tables.

use super::entities::decode_into;
use super::tokenizer::{Token, Tokenizer};
use crate::dom::{Document, DomBuilder, NodeId, Odd};

/// Same limit as Chromium: deeper markup is flattened, so later recursive
/// passes have a bounded stack.
const MAX_DEPTH: usize = 512;

struct Open {
    id: NodeId,
    tag: String,
}

struct Formatting {
    id: NodeId,
    tag: String,
    attrs: Vec<(String, String)>,
}

struct Builder {
    dom: DomBuilder,
    stack: Vec<Open>,
    /// `None` entries are markers (`<td>`, `<button>`…).
    formatting: Vec<Option<Formatting>>,
    html: Option<NodeId>,
    head: Option<NodeId>,
    body: Option<NodeId>,
    in_head: bool,
    /// Where `innerHTML` goes; there only its content is parsed.
    fragment: Option<(NodeId, String)>,
}

pub fn parse(src: &str) -> Document {
    let mut b = Builder {
        dom: DomBuilder::new(),
        stack: Vec::new(),
        formatting: Vec::new(),
        html: None,
        head: None,
        body: None,
        in_head: false,
        fragment: None,
    };
    b.dom.edit().quirks = true;
    b.read(src);
    b.ensure_body();
    b.dom.declared_shadows(Document::ROOT);
    b.dom.finish()
}

/// The content of an element with the tag `context`, as children of the
/// returned node.
pub fn parse_fragment(context: &str, src: &str) -> (Document, NodeId) {
    // Pieces of tables are often built without the table around them.
    let first = src.trim_start().get(1..).unwrap_or_default();
    let first: String = first.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_ascii_lowercase();
    let context = match context {
        "table" | "tbody" | "thead" | "tfoot" | "tr" | "colgroup" | "select" | "svg" | "math" => context,
        _ => match first.as_str() {
            "tr" => "tbody",
            "td" | "th" => "tr",
            "col" => "colgroup",
            "tbody" | "thead" | "tfoot" | "caption" | "colgroup" => "table",
            _ => "template",
        },
    };
    let mut dom = DomBuilder::new();
    let html = dom.create_element("html", &[]);
    let root = dom.create_element(context, &[]);
    dom.insert(Document::ROOT, html, None);
    dom.insert(html, root, None);
    let mut b = Builder {
        dom,
        stack: Vec::new(),
        formatting: Vec::new(),
        html: Some(html),
        head: Some(html),
        body: Some(root),
        in_head: false,
        fragment: Some((root, context.to_string())),
    };
    b.keep_fragment();
    b.read(src);
    (b.dom.finish(), root)
}

impl Builder {
    fn doctype(&mut self, decl: &str) {
        let doc = &self.dom.doc;
        if doc.children(Document::ROOT).any(|n| doc.odd(n).is_some()) {
            return;
        }
        let (name, rest) = decl.split_once(|c: char| c.is_ascii_whitespace()).unwrap_or((decl, ""));
        let mut quoted = Vec::new();
        let mut at = rest;
        while let Some(i) = at.find(['"', '\'']) {
            let end = at[i + 1..].find(&at[i..=i]).unwrap_or(at.len() - i - 1);
            quoted.push(&at[i + 1..i + 1 + end]);
            at = at.get(i + end + 2..).unwrap_or_default();
        }
        let is_system = rest.trim_start().get(..6).is_some_and(|w| w.eq_ignore_ascii_case("system"));
        let (public, system) = match quoted[..] {
            [s] if is_system => ("", s),
            [p] => (p, ""),
            [p, s, ..] => (p, s),
            [] => ("", ""),
        };
        let name = name.to_ascii_lowercase().into();
        let d = self.dom.create_odd_comment("", Odd::Doctype { name, public: public.into(), system: system.into() });
        self.dom.insert(Document::ROOT, d, None);
    }

    fn read(&mut self, src: &str) {
        let b = self;
        let mut tokens = Tokenizer::new(src);
        let mut text = String::new();
        while let Some(token) = tokens.next() {
            match token {
                Token::Comment(text) => b.comment(text),
                Token::Doctype { quirks, decl } => {
                    if b.html.is_none() {
                        b.doctype(decl);
                        b.dom.edit().quirks = quirks;
                    }
                }
                Token::Text { raw, decode } => {
                    text.clear();
                    if decode {
                        decode_into(raw, false, &mut text);
                    } else {
                        text.push_str(raw);
                    }
                    if text.contains(['\r', '\0']) {
                        text = text.replace("\r\n", "\n").replace('\r', "\n").replace('\0', "");
                    }
                    b.text(&text);
                }
                Token::Start { name, attrs, self_closing } => {
                    b.start(&name, attrs, self_closing);
                    if b.in_foreign_content() && name != "title" {
                        continue;
                    }
                    match name.as_str() {
                        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "noscript" => {
                            tokens.raw_text(&name, false)
                        }
                        "title" | "textarea" if !self_closing => tokens.raw_text(&name, true),
                        _ => {}
                    }
                }
                Token::End { name } => b.end(&name),
            }
            b.keep_fragment();
        }
    }

    /// End tags must not leave the place the fragment is for.
    fn keep_fragment(&mut self) {
        let (Some((root, tag)), Some(html)) = (&self.fragment, self.html) else { return };
        if self.stack.get(1).is_none_or(|o| o.id != *root) {
            self.stack = vec![Open { id: html, tag: "html".into() }, Open { id: *root, tag: tag.clone() }];
        }
    }

    fn comment(&mut self, text: &str) {
        if self.html.is_none() {
            return;
        }
        let (parent, before) = self.insertion_point(false);
        let id = self.dom.create_comment(text);
        self.dom.insert(parent, id, before);
    }

    /// Inside of `<template>` everything may appear anywhere.
    fn in_template(&self) -> bool {
        let last = self.stack.iter().rev().find(|o| o.tag == "table" || o.tag == "template");
        last.is_some_and(|o| o.tag == "template")
    }
}

fn is_heading(t: &str) -> bool {
    matches!(t, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

fn is_formatting(t: &str) -> bool {
    matches!(
        t,
        "a" | "b" | "big" | "code" | "em" | "font" | "i" | "nobr" | "s" | "small" | "strike" | "strong" | "tt" | "u"
    )
}

fn is_void(t: &str) -> bool {
    matches!(
        t,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
            | "basefont"
            | "bgsound"
            | "frame"
            | "keygen"
    )
}

/// Block-level start tags that close an open `<p>`.
fn closes_p(t: &str) -> bool {
    is_heading(t)
        || matches!(
            t,
            "address"
                | "article"
                | "aside"
                | "blockquote"
                | "center"
                | "details"
                | "dialog"
                | "dir"
                | "div"
                | "dl"
                | "fieldset"
                | "figcaption"
                | "figure"
                | "footer"
                | "form"
                | "header"
                | "hgroup"
                | "hr"
                | "main"
                | "menu"
                | "nav"
                | "ol"
                | "p"
                | "pre"
                | "search"
                | "section"
                | "summary"
                | "ul"
                | "li"
                | "dd"
                | "dt"
                | "plaintext"
                | "listing"
                | "xmp"
                | "table"
        )
}

/// Elements that generic end-tag matching must not cross.
fn is_special(t: &str) -> bool {
    closes_p(t)
        || matches!(
            t,
            "applet"
                | "area"
                | "body"
                | "br"
                | "button"
                | "caption"
                | "col"
                | "colgroup"
                | "embed"
                | "head"
                | "html"
                | "iframe"
                | "img"
                | "input"
                | "link"
                | "marquee"
                | "meta"
                | "object"
                | "script"
                | "select"
                | "style"
                | "tbody"
                | "td"
                | "template"
                | "textarea"
                | "tfoot"
                | "th"
                | "thead"
                | "title"
                | "tr"
        )
}

/// Boundaries of the "has an element in scope" checks.
fn is_scope(t: &str) -> bool {
    matches!(t, "applet" | "caption" | "html" | "table" | "td" | "th" | "marquee" | "object" | "template")
}

fn is_table_part(t: &str) -> bool {
    matches!(t, "table" | "tbody" | "thead" | "tfoot" | "tr")
}

fn is_metadata(t: &str) -> bool {
    matches!(t, "base" | "link" | "meta" | "title" | "style" | "script" | "template" | "noscript" | "basefont")
}

impl Builder {
    fn current(&self) -> Option<&Open> {
        self.stack.last()
    }

    fn current_tag(&self) -> &str {
        self.current().map_or("", |o| o.tag.as_str())
    }

    fn in_foreign_content(&self) -> bool {
        self.stack.iter().rev().take_while(|o| o.tag != "foreignobject").any(|o| o.tag == "svg" || o.tag == "math")
    }

    fn ensure_html(&mut self) -> NodeId {
        if let Some(h) = self.html {
            return h;
        }
        let h = self.dom.create_element("html", &[]);
        self.dom.insert(Document::ROOT, h, None);
        self.stack.push(Open { id: h, tag: "html".into() });
        self.html = Some(h);
        h
    }

    fn ensure_head(&mut self) -> NodeId {
        if let Some(h) = self.head {
            return h;
        }
        let html = self.ensure_html();
        let h = self.dom.create_element("head", &[]);
        self.dom.insert(html, h, None);
        self.head = Some(h);
        h
    }

    fn enter_head(&mut self) {
        let h = self.ensure_head();
        self.stack.push(Open { id: h, tag: "head".into() });
        self.in_head = true;
    }

    fn leave_head(&mut self) {
        if self.in_head {
            self.stack.truncate(1);
            self.in_head = false;
        }
    }

    fn ensure_body(&mut self) {
        if self.body.is_some() {
            return;
        }
        self.ensure_head();
        self.leave_head();
        let html = self.ensure_html();
        let b = self.dom.create_element("body", &[]);
        self.dom.insert(html, b, None);
        self.stack.push(Open { id: b, tag: "body".into() });
        self.body = Some(b);
    }

    /// Parent and following sibling for the next node. Content that is not
    /// allowed directly in a table goes in front of that table.
    fn insertion_point(&self, foster: bool) -> (NodeId, Option<NodeId>) {
        let cur = self.current().map_or(Document::ROOT, |o| o.id);
        if foster
            && is_table_part(self.current_tag())
            && let Some(i) = self.stack.iter().rposition(|o| o.tag == "table")
        {
            let table = self.stack[i].id;
            return match self.dom.doc.parent(table) {
                Some(p) => (p, Some(table)),
                None => (self.stack[i.saturating_sub(1)].id, None),
            };
        }
        (cur, None)
    }

    fn insert_element(&mut self, tag: &str, attrs: &[(String, String)], push: bool, foster: bool) -> NodeId {
        let id = self.dom.create_element(tag, attrs);
        let (parent, before) = self.insertion_point(foster);
        self.dom.insert(parent, id, before);
        if push && self.stack.len() < MAX_DEPTH {
            self.stack.push(Open { id, tag: tag.into() });
        }
        id
    }

    fn text(&mut self, text: &str) {
        let blank = text.bytes().all(|b| b.is_ascii_whitespace());
        if self.body.is_none() {
            let in_head_child = self.in_head && self.stack.len() > 2;
            if !in_head_child {
                // Space before the content belongs to the head, or lies
                // between it and the body.
                let rest = text.trim_start_matches(|c: char| c.is_ascii_whitespace());
                let space = &text[..text.len() - rest.len()];
                if let Some(o) = self.current().filter(|_| !space.is_empty() && self.head.is_some()) {
                    let at = o.id;
                    self.dom.insert_text(at, space, None);
                }
                if blank {
                    return;
                }
                self.ensure_body();
                return self.text(rest);
            }
        }
        // Whitespace is allowed inside tables, everything else is moved out.
        if !blank {
            self.reconstruct_formatting();
        }
        let (parent, before) = self.insertion_point(!blank);
        // A newline directly after <pre>/<textarea> is dropped.
        let mut text = text;
        if matches!(self.current_tag(), "pre" | "textarea" | "listing") && self.dom.doc.first_child(parent).is_none() {
            text = text.strip_prefix('\n').unwrap_or(text);
        }
        if !text.is_empty() {
            self.dom.insert_text(parent, text, before);
        }
    }

    fn in_scope(&self, tag: &str, extra: &[&str]) -> bool {
        for o in self.stack.iter().rev() {
            if o.tag == tag {
                return true;
            }
            if is_scope(&o.tag) || extra.contains(&o.tag.as_str()) {
                return false;
            }
        }
        false
    }

    fn pop_until(&mut self, tag: &str) {
        while let Some(o) = self.stack.pop() {
            if o.tag == tag {
                break;
            }
        }
    }

    fn generate_implied_end_tags(&mut self, except: &str) {
        while matches!(
            self.current_tag(),
            "dd" | "dt" | "li" | "optgroup" | "option" | "p" | "rb" | "rp" | "rt" | "rtc"
        ) && self.current_tag() != except
        {
            self.stack.pop();
        }
    }

    fn close_p(&mut self) {
        if self.in_scope("p", &["button"]) {
            self.generate_implied_end_tags("p");
            self.pop_until("p");
        }
    }

    fn clear_formatting_to_marker(&mut self) {
        while let Some(Some(_)) = self.formatting.pop() {}
    }

    fn reconstruct_formatting(&mut self) {
        let on_stack = |s: &Self, f: &Option<Formatting>| match f {
            None => true,
            Some(f) => s.stack.iter().any(|o| o.id == f.id),
        };
        let start = self.formatting.iter().rposition(|f| on_stack(self, f)).map_or(0, |i| i + 1);
        for i in start..self.formatting.len() {
            let Some(f) = &self.formatting[i] else { continue };
            let (tag, attrs) = (f.tag.clone(), f.attrs.clone());
            let id = self.insert_element(&tag, &attrs, true, true);
            if let Some(f) = &mut self.formatting[i] {
                f.id = id;
            }
        }
    }

    fn push_formatting(&mut self, id: NodeId, tag: &str, attrs: Vec<(String, String)>) {
        // "Noah's Ark": at most three identical entries since the last marker.
        let same: Vec<usize> = self
            .formatting
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, f)| f.is_some())
            .filter(|(_, f)| f.as_ref().is_some_and(|f| f.tag == tag && f.attrs == attrs))
            .map(|(i, _)| i)
            .collect();
        if same.len() >= 3 {
            self.formatting.remove(same[same.len() - 1]);
        }
        self.formatting.push(Some(Formatting { id, tag: tag.into(), attrs }));
    }

    fn start(&mut self, tag: &str, attrs: Vec<(String, String)>, self_closing: bool) {
        match tag {
            "html" => {
                let h = self.ensure_html();
                self.dom.merge_attrs(h, &attrs);
                return;
            }
            "head" => {
                if self.head.is_none() {
                    self.enter_head();
                    if let Some(h) = self.head {
                        self.dom.merge_attrs(h, &attrs);
                    }
                }
                return;
            }
            "body" => {
                self.ensure_body();
                if let Some(b) = self.body {
                    self.dom.merge_attrs(b, &attrs);
                }
                return;
            }
            "frameset" => return,
            _ => {}
        }
        if self.body.is_none() && !self.in_template() {
            if is_metadata(tag) {
                if !self.in_head {
                    self.enter_head();
                }
                self.insert_element(tag, &attrs, !is_void(tag), false);
                return;
            }
            // <noscript> in the head may only hold metadata.
            self.ensure_body();
        }
        if self.in_foreign_content() {
            self.insert_element(tag, &attrs, !self_closing, false);
            return;
        }
        if is_metadata(tag) {
            self.insert_element(tag, &attrs, !is_void(tag), false);
            return;
        }
        if self.table_start(tag, &attrs) {
            return;
        }
        if closes_p(tag) && !(tag == "table" && self.dom.doc.quirks) {
            self.close_p();
        }
        match tag {
            "li" => self.close_item(&["li"]),
            "dd" | "dt" => self.close_item(&["dd", "dt"]),
            "option" if self.current_tag() == "option" => {
                self.stack.pop();
            }
            "optgroup" => self.generate_implied_end_tags(""),
            "button" if self.in_scope("button", &[]) => {
                self.generate_implied_end_tags("");
                self.pop_until("button");
            }
            "rp" | "rt" => self.generate_implied_end_tags("rtc"),
            "a" => {
                let open = self.formatting.iter().rev().take_while(|f| f.is_some()).flatten().any(|f| f.tag == "a");
                if open {
                    self.adoption_agency("a");
                    if let Some(i) = self.formatting.iter().rposition(|f| f.as_ref().is_some_and(|f| f.tag == "a")) {
                        self.formatting.remove(i);
                    }
                }
            }
            "nobr" if self.in_scope("nobr", &[]) => self.adoption_agency("nobr"),
            _ if is_heading(tag) && is_heading(self.current_tag()) => {
                self.stack.pop();
            }
            _ => {}
        }
        if !is_special(tag) || matches!(tag, "img" | "br" | "input" | "button" | "select") {
            self.reconstruct_formatting();
        }
        let foreign_leaf = self_closing && (tag == "svg" || tag == "math");
        let id = self.insert_element(tag, &attrs, !is_void(tag) && !foreign_leaf, true);
        if is_formatting(tag) {
            self.push_formatting(id, tag, attrs);
        } else if matches!(tag, "applet" | "marquee" | "object") {
            self.formatting.push(None);
        }
    }

    /// Closes an open list item unless a nested list is in between.
    fn close_item(&mut self, tags: &[&str]) {
        for i in (0..self.stack.len()).rev() {
            let t = self.stack[i].tag.as_str();
            if tags.contains(&t) {
                self.stack.truncate(i);
                return;
            }
            if is_special(t) && !matches!(t, "address" | "div" | "p") {
                return;
            }
        }
    }

    /// Pops until the current node is one of `tags` (or the root is reached).
    fn clear_to(&mut self, tags: &[&str]) {
        while self.stack.len() > 2 && !tags.contains(&self.current_tag()) {
            self.stack.pop();
        }
    }

    fn close_cell(&mut self) {
        if let Some(i) = self.stack.iter().rposition(|o| o.tag == "td" || o.tag == "th") {
            let table = self.stack.iter().rposition(|o| o.tag == "table").unwrap_or(0);
            if i > table {
                self.stack.truncate(i);
                self.clear_formatting_to_marker();
            }
        }
    }

    fn table_start(&mut self, tag: &str, attrs: &[(String, String)]) -> bool {
        if !matches!(tag, "caption" | "colgroup" | "col" | "tbody" | "thead" | "tfoot" | "tr" | "td" | "th") {
            return false;
        }
        if self.in_template() || self.fragment.is_some() {
            // Without the table around, missing parts are not added.
            self.close_cell();
            let last: &[&str] = match tag {
                "tr" => &["tbody", "thead", "tfoot", "table", "template"],
                "td" | "th" => &["tr", "template"],
                "col" => &["colgroup", "table", "template"],
                _ => &["table", "template"],
            };
            let found = self.stack.iter().rposition(|o| last.contains(&o.tag.as_str()));
            if let Some(i) = found.filter(|i| self.stack[*i].tag != "table" || tag != "tr") {
                self.stack.truncate(i + 1);
                self.insert_element(tag, attrs, tag != "col", false);
                if matches!(tag, "td" | "th" | "caption") {
                    self.formatting.push(None);
                }
                return true;
            }
        }
        if !self.stack.iter().any(|o| o.tag == "table") {
            return true; // stray table markup is ignored
        }
        self.close_cell();
        match tag {
            "caption" | "colgroup" | "col" | "tbody" | "thead" | "tfoot" => {
                if tag == "col" && self.current_tag() == "colgroup" {
                    self.insert_element(tag, attrs, false, false);
                    return true;
                }
                self.clear_to(&["table"]);
                self.insert_element(tag, attrs, tag != "col", false);
                if tag == "caption" {
                    self.formatting.push(None);
                }
            }
            "tr" => {
                self.clear_to(&["tbody", "thead", "tfoot", "table"]);
                if self.current_tag() == "table" {
                    self.insert_element("tbody", &[], true, false);
                }
                self.insert_element("tr", attrs, true, false);
            }
            _ => {
                self.clear_to(&["tr", "tbody", "thead", "tfoot", "table"]);
                if self.current_tag() == "table" {
                    self.insert_element("tbody", &[], true, false);
                }
                if self.current_tag() != "tr" {
                    self.insert_element("tr", &[], true, false);
                }
                self.insert_element(tag, attrs, true, false);
                self.formatting.push(None);
            }
        }
        true
    }

    fn end(&mut self, tag: &str) {
        if self.body.is_none() {
            match tag {
                "head" => self.leave_head(),
                _ if self.in_head && self.stack.len() > 2 && self.stack[2..].iter().any(|o| o.tag == tag) => {
                    self.pop_until(tag);
                }
                "body" | "html" | "br" => self.ensure_body(),
                _ => {}
            }
            return;
        }
        match tag {
            "body" | "html" | "head" => {}
            "br" => {
                self.insert_element("br", &[], false, true);
            }
            "p" => {
                if !self.in_scope("p", &["button"]) {
                    self.insert_element("p", &[], true, true);
                }
                self.close_p();
            }
            "li" | "dd" | "dt" => {
                if self.in_scope(tag, if tag == "li" { &["ol", "ul"] } else { &[] }) {
                    self.generate_implied_end_tags(tag);
                    self.pop_until(tag);
                }
            }
            "td" | "th" => {
                if self.in_table_scope(tag) {
                    self.pop_until(tag);
                    self.clear_formatting_to_marker();
                }
            }
            "table" | "tbody" | "thead" | "tfoot" | "tr" | "caption" => {
                if self.in_table_scope(tag) {
                    if tag != "caption" {
                        self.close_cell();
                    }
                    self.pop_until(tag);
                    if tag == "caption" {
                        self.clear_formatting_to_marker();
                    }
                }
            }
            _ if is_heading(tag) => {
                if self.stack.iter().rev().take_while(|o| !is_scope(&o.tag)).any(|o| is_heading(&o.tag)) {
                    while let Some(o) = self.stack.pop() {
                        if is_heading(&o.tag) {
                            break;
                        }
                    }
                }
            }
            _ if is_formatting(tag) => self.adoption_agency(tag),
            _ if is_special(tag) => {
                if self.in_scope(tag, &[]) {
                    self.generate_implied_end_tags(tag);
                    self.pop_until(tag);
                    if matches!(tag, "applet" | "marquee" | "object") {
                        self.clear_formatting_to_marker();
                    }
                }
            }
            _ => self.any_other_end(tag),
        }
    }

    fn in_table_scope(&self, tag: &str) -> bool {
        self.stack.iter().rev().take_while(|o| o.tag != "table" || tag == "table").any(|o| o.tag == tag)
    }

    fn any_other_end(&mut self, tag: &str) {
        for i in (0..self.stack.len()).rev() {
            if self.stack[i].tag == tag {
                self.stack.truncate(i);
                return;
            }
            if is_special(&self.stack[i].tag) {
                return;
            }
        }
    }

    /// Repairs misnested formatting such as `<b><p>x</b>y</p>`.
    fn adoption_agency(&mut self, tag: &str) {
        for _ in 0..8 {
            let Some(fi) = self
                .formatting
                .iter()
                .enumerate()
                .rev()
                .take_while(|(_, f)| f.is_some())
                .find(|(_, f)| f.as_ref().is_some_and(|f| f.tag == tag))
                .map(|(i, _)| i)
            else {
                self.any_other_end(tag);
                return;
            };
            let Some(entry) = &self.formatting[fi] else { return };
            let (fmt_id, fmt_attrs) = (entry.id, entry.attrs.clone());
            let Some(si) = self.stack.iter().position(|o| o.id == fmt_id) else {
                self.formatting.remove(fi);
                return;
            };
            if self.stack[si + 1..].iter().any(|o| is_scope(&o.tag)) {
                return;
            }
            let Some(furthest) = (si + 1..self.stack.len()).find(|i| is_special(&self.stack[*i].tag)) else {
                self.stack.truncate(si);
                self.formatting.remove(fi);
                return;
            };
            let ancestor = self.stack[si - 1].id;
            let block = self.stack[furthest].id;
            let mut bookmark = fi + 1;
            let mut last = block;
            let mut i = furthest;
            let mut inner = 0;
            while i > si + 1 {
                i -= 1;
                inner += 1;
                let node = self.stack[i].id;
                let pos = self.formatting.iter().position(|f| f.as_ref().is_some_and(|f| f.id == node));
                let Some(pos) = pos.filter(|_| inner <= 3) else {
                    if let Some(p) = pos {
                        self.formatting.remove(p);
                        bookmark -= usize::from(p < bookmark);
                    }
                    self.stack.remove(i);
                    continue;
                };
                let copy = self.dom.clone_element(node);
                self.stack[i].id = copy;
                if let Some(f) = &mut self.formatting[pos] {
                    f.id = copy;
                }
                if last == block {
                    bookmark = pos + 1;
                }
                self.dom.insert(copy, last, None);
                last = copy;
            }
            // Place the chain into the common ancestor (honouring tables).
            let ancestor_tag = self.dom.doc.tag(ancestor).unwrap_or_default().to_string();
            let table = self.stack[..si].iter().rev().find(|o| o.tag == "table").map(|o| o.id);
            match table.filter(|_| is_table_part(&ancestor_tag)) {
                Some(t) if self.dom.doc.parent(t).is_some() => {
                    let p = self.dom.doc.parent(t).unwrap_or(ancestor);
                    self.dom.insert(p, last, Some(t));
                }
                _ => self.dom.insert(ancestor, last, None),
            }
            let copy = self.dom.clone_element(fmt_id);
            while let Some(child) = self.dom.doc.first_child(block) {
                self.dom.insert(copy, child, None);
            }
            self.dom.insert(block, copy, None);
            let entry = Some(Formatting { id: copy, tag: tag.into(), attrs: fmt_attrs });
            self.formatting.remove(fi);
            bookmark -= usize::from(fi < bookmark);
            self.formatting.insert(bookmark.min(self.formatting.len()), entry);
            self.stack.retain(|o| o.id != fmt_id);
            if let Some(b) = self.stack.iter().position(|o| o.id == block) {
                self.stack.insert(b + 1, Open { id: copy, tag: tag.into() });
            }
        }
    }
}
