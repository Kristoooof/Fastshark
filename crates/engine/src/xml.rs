//! XML: feeds, drawings and the answers of older services.
//!
//! Other than HTML it is read strictly: the first mistake ends it.

use crate::dom::{DomBuilder, NodeId, Ns, Odd};
use std::collections::HashMap;
use std::sync::Arc;

/// What is wrong, and in which line.
#[derive(Debug, PartialEq, Eq)]
pub struct Mistake {
    pub line: usize,
    pub what: &'static str,
}

const MAX_DEPTH: usize = 5000;
/// Entities may name each other, which grows quickly.
const MAX_TEXT: usize = 32 << 20;

pub const XHTML: &str = "http://www.w3.org/1999/xhtml";
pub const SVG: &str = "http://www.w3.org/2000/svg";
pub const MATHML: &str = "http://www.w3.org/1998/Math/MathML";
pub const XML: &str = "http://www.w3.org/XML/1998/namespace";
pub const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

pub fn ns_of(uri: &str) -> Ns {
    match uri {
        "" => Ns::None,
        XHTML => Ns::Html,
        SVG => Ns::Svg,
        MATHML => Ns::Math,
        other => Ns::Other(Arc::from(other)),
    }
}

struct Reader<'a> {
    src: &'a str,
    pos: usize,
    entities: HashMap<String, String>,
    grown: usize,
}

type Done<T> = Result<T, &'static str>;

pub fn is_name_start(c: char) -> bool {
    matches!(c, 'a'..='z' | 'A'..='Z' | '_' | ':' | '\u{C0}'..='\u{D6}' | '\u{D8}'..='\u{F6}' | '\u{F8}'..='\u{2FF}'
        | '\u{370}'..='\u{37D}' | '\u{37F}'..='\u{1FFF}' | '\u{200C}' | '\u{200D}' | '\u{2070}'..='\u{218F}'
        | '\u{2C00}'..='\u{2FEF}' | '\u{3001}'..='\u{D7FF}' | '\u{F900}'..='\u{FDCF}' | '\u{FDF0}'..='\u{FFFD}'
        | '\u{10000}'..='\u{EFFFF}')
}

pub fn is_name_part(c: char) -> bool {
    is_name_start(c) || matches!(c, '0'..='9' | '-' | '.' | '\u{B7}' | '\u{300}'..='\u{36F}' | '\u{203F}' | '\u{2040}')
}

/// Prefix and local part. `None` if there is more than one colon, or nothing on
/// one of its sides.
pub fn split_name(name: &str) -> Option<(Option<&str>, &str)> {
    match name.split_once(':') {
        None => Some((None, name)),
        Some((p, l)) if !p.is_empty() && !l.is_empty() && !l.contains(':') => Some((Some(p), l)),
        Some(_) => None,
    }
}

impl<'a> Reader<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn eat(&mut self, s: &str) -> bool {
        let found = self.rest().starts_with(s);
        self.pos += if found { s.len() } else { 0 };
        found
    }

    fn space(&mut self) -> bool {
        let n = self.rest().len() - self.rest().trim_start_matches([' ', '\t', '\r', '\n']).len();
        self.pos += n;
        n > 0
    }

    fn until(&mut self, end: &str, what: &'static str) -> Done<&'a str> {
        let rest = self.rest();
        let n = rest.find(end).ok_or(what)?;
        self.pos += n + end.len();
        Ok(&rest[..n])
    }

    fn name(&mut self) -> Done<&'a str> {
        let rest = self.rest();
        if !rest.starts_with(is_name_start) {
            return Err("StartTag: invalid element name");
        }
        let n = rest.find(|c| !is_name_part(c)).unwrap_or(rest.len());
        self.pos += n;
        Ok(&rest[..n])
    }

    /// Replaces `&…;` and line ends.
    fn text(&mut self, raw: &str, in_attribute: bool, depth: u32, out: &mut String) -> Done<()> {
        self.grown += raw.len();
        if depth > 16 || self.grown > MAX_TEXT {
            return Err("Detected an entity reference loop");
        }
        let mut rest = raw;
        while let Some(i) = rest.find(['&', '\r', '\n', '\t', '<']) {
            out.push_str(&rest[..i]);
            let c = rest.as_bytes()[i];
            rest = &rest[i + 1..];
            match c {
                b'&' => {
                    let end = rest.find(';').ok_or("EntityRef: expecting ';'")?;
                    let name = &rest[..end];
                    rest = &rest[end + 1..];
                    if let Some(n) = name.strip_prefix('#') {
                        let code = match n.strip_prefix('x') {
                            Some(h) => u32::from_str_radix(h, 16),
                            None => n.parse(),
                        };
                        let c = code.ok().filter(|c| *c >= 32 || matches!(c, 9 | 10 | 13)).and_then(char::from_u32);
                        out.push(c.ok_or("xmlParseCharRef: invalid xmlChar value")?);
                        continue;
                    }
                    match name {
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "amp" => out.push('&'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        _ => {
                            let e = self.entities.get(name).cloned().ok_or("Entity not defined")?;
                            self.text(&e, in_attribute, depth + 1, out)?;
                        }
                    }
                }
                b'\r' => {
                    rest = rest.strip_prefix('\n').unwrap_or(rest);
                    out.push(if in_attribute { ' ' } else { '\n' });
                }
                b'<' if in_attribute => return Err("Unescaped '<' not allowed in attributes values"),
                b'<' => out.push('<'),
                c => out.push(if in_attribute { ' ' } else { char::from(c) }),
            }
        }
        out.push_str(rest);
        Ok(())
    }

    fn quoted(&mut self) -> Done<&'a str> {
        let q = if self.eat("\"") {
            "\""
        } else if self.eat("'") {
            "'"
        } else {
            return Err("AttValue: \" or ' expected");
        };
        self.until(q, "AttValue: ' expected")
    }

    fn doctype(&mut self, dom: &mut DomBuilder, to: NodeId) -> Done<()> {
        self.space();
        let name = self.name()?;
        self.space();
        let (mut public, mut system) = ("", "");
        if self.eat("PUBLIC") {
            self.space();
            public = self.quoted()?;
            self.space();
            system = self.quoted()?;
        } else if self.eat("SYSTEM") {
            self.space();
            system = self.quoted()?;
        }
        self.space();
        if self.eat("[") {
            loop {
                self.space();
                if self.eat("]") {
                    break;
                }
                if self.eat("<!--") {
                    self.until("-->", "Comment not terminated")?;
                } else if self.eat("<!ENTITY") {
                    self.space();
                    let parameter = self.eat("%");
                    self.space();
                    let name = self.name()?;
                    self.space();
                    if self.rest().starts_with(['"', '\'']) {
                        let v = self.quoted()?;
                        if !parameter && self.entities.len() < 10_000 {
                            self.entities.entry(name.into()).or_insert_with(|| v.into());
                        }
                    }
                    self.until(">", "EntityDecl: entity not terminated")?;
                } else if self.eat("<?") {
                    self.until("?>", "PI not finished")?;
                } else if self.eat("%") {
                    self.until(";", "PEReference: expecting ';'")?;
                } else if self.eat("<!") {
                    self.until(">", "internal error")?;
                } else {
                    return Err("internal subset is not finished");
                }
            }
            self.space();
        }
        if !self.eat(">") {
            return Err("DOCTYPE improperly terminated");
        }
        let d = dom
            .create_odd_comment("", Odd::Doctype { name: name.into(), public: public.into(), system: system.into() });
        dom.insert(to, d, None);
        Ok(())
    }

    fn read(&mut self, dom: &mut DomBuilder, to: NodeId) -> Done<()> {
        self.eat("\u{FEFF}");
        if self.rest().starts_with("<?xml") && self.rest()[5..].starts_with([' ', '\t', '\r', '\n']) {
            self.until("?>", "parsing XML declaration: '?>' expected")?;
        }
        // Open elements with their names, and the namespaces that hold there.
        let mut open: Vec<(NodeId, &'a str, usize)> = Vec::new();
        let mut spaces: Vec<(String, String)> = vec![("xml".into(), XML.into()), ("xmlns".into(), XMLNS.into())];
        let mut has_root = false;
        while self.pos < self.src.len() {
            let parent = open.last().map_or(to, |o| o.0);
            let rest = self.rest();
            if !rest.starts_with('<') {
                let n = rest.find('<').unwrap_or(rest.len());
                self.pos += n;
                let raw = &rest[..n];
                if open.is_empty() {
                    if !raw.trim_matches([' ', '\t', '\r', '\n']).is_empty() {
                        return Err(if has_root {
                            "Extra content at the end of the document"
                        } else {
                            "Start tag expected, '<' not found"
                        });
                    }
                    continue;
                }
                if raw.contains("]]>") {
                    return Err("Sequence ']]>' not allowed in content");
                }
                let mut t = String::with_capacity(raw.len());
                self.text(raw, false, 0, &mut t)?;
                let t = dom.create_text(&t);
                dom.insert(parent, t, None);
            } else if self.eat("<!--") {
                let t = self.until("-->", "Comment not terminated")?;
                if t.contains("--") || t.ends_with('-') {
                    return Err("Double hyphen within comment");
                }
                let c = dom.create_comment(t);
                dom.insert(parent, c, None);
            } else if self.eat("<![CDATA[") {
                if open.is_empty() {
                    return Err("StartTag: invalid element name");
                }
                let t = self.until("]]>", "CData section not finished")?;
                let c = dom.create_odd_text(t, Odd::Cdata);
                dom.insert(parent, c, None);
            } else if self.eat("<!DOCTYPE") {
                if has_root {
                    return Err("DOCTYPE after the first element");
                }
                self.doctype(dom, to)?;
            } else if self.eat("<?") {
                let target = self.name()?;
                if target.eq_ignore_ascii_case("xml") {
                    return Err("XML declaration allowed only at the start of the document");
                }
                let spaced = self.space();
                let data = self.until("?>", "PI not finished")?;
                if !spaced && !data.is_empty() {
                    return Err("ParsePI: PI space expected");
                }
                let p = dom.create_odd_comment(data, Odd::Instruction { target: target.into() });
                dom.insert(parent, p, None);
            } else if self.eat("</") {
                let name = self.name()?;
                self.space();
                if !self.eat(">") {
                    return Err("expected '>'");
                }
                let Some((_, _, known)) = open.pop().filter(|o| o.1 == name) else {
                    return Err("Opening and ending tag mismatch");
                };
                spaces.truncate(known);
            } else {
                self.pos += 1;
                if open.is_empty() && std::mem::replace(&mut has_root, true) {
                    return Err("Extra content at the end of the document");
                }
                let name = self.name()?;
                let mut attrs: Vec<(String, String)> = Vec::new();
                let known = spaces.len();
                let closed = loop {
                    let spaced = self.space();
                    if self.eat("/>") {
                        break true;
                    }
                    if self.eat(">") {
                        break false;
                    }
                    if !spaced {
                        return Err("attributes construct error");
                    }
                    let k = self.name()?;
                    self.space();
                    if !self.eat("=") {
                        return Err("Specification mandates value for attribute");
                    }
                    self.space();
                    let raw = self.quoted()?;
                    let mut v = String::with_capacity(raw.len());
                    self.text(raw, true, 0, &mut v)?;
                    if attrs.iter().any(|a| a.0 == k) {
                        return Err("Attribute redefined");
                    }
                    if k == "xmlns" {
                        spaces.push((String::new(), v.clone()));
                    } else if let Some(p) = k.strip_prefix("xmlns:") {
                        if v.is_empty() {
                            return Err("xmlns: Empty XML namespace is not allowed");
                        }
                        spaces.push((p.into(), v.clone()));
                    }
                    attrs.push((k.into(), v));
                };
                let find = |p: &str| spaces.iter().rev().find(|s| s.0 == p).map(|s| s.1.clone());
                let (prefix, local) = split_name(name).ok_or("Failed to parse QName")?;
                let uri = match prefix {
                    Some(p) => find(p).ok_or("Namespace prefix is not defined")?,
                    None => find("").unwrap_or_default(),
                };
                let e = dom.create_named(ns_of(&uri), prefix, local, &attrs);
                for (k, _) in &attrs {
                    let uri = match split_name(k).ok_or("Failed to parse QName")? {
                        (Some(p), _) => find(p).ok_or("Namespace prefix is not defined")?,
                        (None, "xmlns") => XMLNS.into(),
                        (None, _) => continue,
                    };
                    dom.name_attribute(e, k, &uri);
                }
                dom.insert(parent, e, None);
                if closed {
                    spaces.truncate(known);
                } else {
                    if open.len() >= MAX_DEPTH {
                        return Err("Excessive depth in document");
                    }
                    open.push((e, name, known));
                }
            }
        }
        match (has_root, open.is_empty()) {
            (false, _) => Err("Document is empty"),
            (true, false) => Err("Premature end of data"),
            (true, true) => Ok(()),
        }
    }
}

/// Reads a document into `to`.
pub fn parse(dom: &mut DomBuilder, to: NodeId, src: &str) -> Result<(), Mistake> {
    let mut r = Reader { src, pos: 0, entities: HashMap::new(), grown: 0 };
    r.read(dom, to).map_err(|what| {
        let at = r.pos.min(src.len());
        Mistake { line: src.as_bytes()[..at].iter().filter(|b| **b == b'\n').count() + 1, what }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom::Document;

    fn read(s: &str) -> (DomBuilder, Result<(), Mistake>) {
        let mut d = DomBuilder::new();
        let r = parse(&mut d, Document::ROOT, s);
        (d, r)
    }

    #[test]
    fn names_and_entities() {
        let s = "<?xml version='1.0'?>\n<!DOCTYPE r [<!ENTITY x 'a&#98;'>]>\n<r xmlns='u:r' xmlns:p='u:p' p:k='&x;&lt;'>\
                 <link>http://a/</link><p:Q/><![CDATA[<b>]]><?do it?></r>";
        let (d, r) = read(s);
        assert_eq!(r, Ok(()));
        let doc = &d.doc;
        let root = doc.children(Document::ROOT).find(|n| doc.is_element(*n)).expect("root");
        assert_eq!(doc.attr(root, "p:k"), Some("ab<"));
        assert_eq!(doc.attribute_ns(root, "p:k"), Some("u:p"));
        let kids: Vec<NodeId> = doc.children(root).collect();
        assert_eq!((kids.len(), doc.text_content(kids[0]).as_str(), doc.text(kids[2])), (4, "http://a/", Some("<b>")));
        let Some(Odd::Element { ns, prefix, local }) = doc.odd(kids[1]) else { panic!("no name") };
        assert_eq!((ns, prefix.as_deref(), &**local), (&Ns::Other("u:p".into()), Some("p"), "Q"));
    }

    #[test]
    fn mistakes() {
        for s in [
            "",
            "x",
            "<a>",
            "<a></b>",
            "<a b=c/>",
            "<a b='1' b='2'/>",
            "<a>&nope;</a>",
            "<a/><b/>",
            "<p:a/>",
            "<a b='<'/>",
            "<a>]]></a>",
            "<a><!-- -- --></a>",
            "<a",
            "<a b",
            "<a b='",
            "<!DOCTYPE",
            "<!DOCTYPE a [",
            "<?",
            "<a:/>",
            "<:a/>",
        ] {
            assert!(read(s).1.is_err(), "{s}");
        }
        assert_eq!(read("<a>\n\n</b>").1.expect_err("wrong").line, 3);
        // Ten entities, each ten times the one before.
        let mut s = String::from("<!DOCTYPE a [<!ENTITY e0 'xxxxxxxxxx'>");
        for i in 1..10 {
            s += &format!("<!ENTITY e{i} '{}'>", format!("&e{};", i - 1).repeat(10));
        }
        s += "]><a>&e9;</a>";
        assert!(read(&s).1.is_err());
        assert!(read(&"<a>".repeat(100_000)).1.is_err());
    }

    /// Whatever arrives, it must not end the process.
    #[test]
    fn nonsense() {
        let sample = "<?xml version='1.0'?><!DOCTYPE r [<!ENTITY x 'é'>]><r xmlns:p='u' p:a=\"&x;&#65;\"><p:b/>t<![CDATA[x]]><!--c--><?p d?></r>";
        let mut seed = 7u32;
        let mut random = |n: usize| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) as usize % n.max(1)
        };
        for _ in 0..20_000 {
            let mut b: Vec<char> = sample.chars().collect();
            for _ in 0..=random(4) {
                if b.is_empty() {
                    break;
                }
                let at = random(b.len());
                match random(3) {
                    0 => b[at] = ['<', '>', '&', ';', '"', ':', ' ', 'é', '\0', '?', '!', ']'][random(12)],
                    1 => drop(b.remove(at)),
                    _ => b.truncate(at.max(1)),
                }
            }
            let _ = read(&b.into_iter().collect::<String>());
        }
    }
}
