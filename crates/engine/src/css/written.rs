//! The rules for an element as somebody has written them, for the inspector.
//! The cascade itself only keeps what it needs; this goes through the source.

use super::selector::{Pseudo, Reach, Selector, nested, parse_list};
use super::sheet::{MediaQuery, Viewport, supports_text};
use super::syntax::{scan_until, strip_comments};
use crate::dom::{Document, NodeId};
use crate::state::State;

/// More of them nobody can read.
const MOST: usize = 500;

#[derive(Debug, PartialEq)]
pub struct Written {
    pub selector: String,
    pub specificity: u32,
    /// The declarations.
    pub body: String,
    /// The rules around it, such as `@media (…)`, from the outside.
    pub around: Vec<String>,
    /// It is about a part of the element, such as `::before`.
    pub is_part: bool,
}

struct Walk<'a> {
    doc: &'a Document,
    state: &'a State,
    viewport: Viewport,
    id: NodeId,
    around: Vec<String>,
    out: Vec<Written>,
}

/// What a sheet says about an element, in its order.
pub fn rules_for(src: &str, doc: &Document, state: &State, viewport: Viewport, id: NodeId) -> Vec<Written> {
    let src = strip_comments(src.trim_start_matches('\u{feff}'));
    let mut w = Walk { doc, state, viewport, id, around: Vec::new(), out: Vec::new() };
    w.block(&src, None, 0);
    w.out
}

impl Walk<'_> {
    /// `parents`: the selectors of the style rule around.
    fn block(&mut self, src: &str, parents: Option<&[String]>, depth: u32) {
        if depth > 16 {
            return;
        }
        let mut pos = 0;
        let mut own = String::new();
        while pos < src.len() && self.out.len() < MOST {
            let end = scan_until(src, pos, b"{;}");
            let prelude = src[pos..end].trim();
            let prelude = prelude.trim_start_matches("<!--").trim_start_matches("-->").trim();
            // Values of custom properties may have braces.
            let is_custom = prelude.starts_with("--") && prelude.contains(':');
            if src.as_bytes().get(end) != Some(&b'{') || parents.is_some() && is_custom {
                let end = if is_custom { scan_until(src, pos, b";") } else { end };
                if !prelude.is_empty() && !prelude.starts_with('@') {
                    own += src[pos..end].trim();
                    own += "; ";
                }
                pos = end + 1;
                continue;
            }
            let close = scan_until(src, end + 1, b"}");
            let body = &src[end + 1..close];
            pos = close + 1;
            match prelude.strip_prefix('@') {
                Some(at) => self.at_rule(at, body, parents, depth),
                None => {
                    let selectors = match parents {
                        Some(p) => nested(prelude, p),
                        None => vec![prelude.to_string()],
                    };
                    self.rule(&selectors, body, depth);
                }
            }
        }
        if let Some(p) = parents {
            self.add(p, &own);
        }
    }

    fn rule(&mut self, selectors: &[String], body: &str, depth: u32) {
        if body.contains('{') {
            return self.block(body, Some(selectors), depth + 1);
        }
        self.add(selectors, body);
    }

    fn add(&mut self, selectors: &[String], body: &str) {
        let body = body.trim();
        if body.is_empty() || self.out.len() >= MOST {
            return;
        }
        let selector = selectors.join(", ");
        let Some(all) = parse_list(&selector) else { return };
        // What a rule says about the host of its tree or parts of others is missing.
        let is_shown = |s: &&Selector| s.pseudo != Some(Pseudo::Other) && matches!(s.reach, Reach::Own);
        let fits = all.iter().filter(is_shown).filter(|s| s.matches(self.doc, self.id, self.state));
        // The strongest one counts, but the element itself comes first.
        let Some(best) = fits.max_by_key(|s| (s.pseudo.is_none(), s.specificity)) else { return };
        self.out.push(Written {
            specificity: best.specificity,
            is_part: best.pseudo.is_some(),
            selector: selector.split_whitespace().collect::<Vec<_>>().join(" "),
            body: body.into(),
            around: self.around.clone(),
        });
    }

    fn at_rule(&mut self, at: &str, body: &str, parents: Option<&[String]>, depth: u32) {
        let end = at.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(at.len());
        let (name, rest) = (at[..end].to_ascii_lowercase(), at[end..].trim());
        let applies = match name.as_str() {
            "media" => MediaQuery::parse(rest).matches(self.viewport),
            "supports" => supports_text(rest),
            // Whether the size fits is not checked; the inspector shows the condition.
            "layer" | "container" | "scope" => true,
            _ => false,
        };
        if applies {
            self.around.push(format!("@{}", at.split_whitespace().collect::<Vec<_>>().join(" ")));
            self.block(body, parents, depth + 1);
            self.around.pop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(css: &str) -> Vec<Written> {
        let doc = crate::html::parse("<main class=a><p id=x class=b>hi</p></main>");
        let id = doc.descendants(Document::ROOT).find(|n| doc.attr(*n, "id") == Some("x")).expect("the paragraph");
        rules_for(css, &doc, &State::default(), Viewport { width: 800.0, height: 600.0 }, id)
    }

    #[test]
    fn what_applies() {
        let css = "/* p { color: blue } */ p { color: red } div { top: 0 } .b, #y { margin: 1px }
            @media (min-width: 700px) { #x { left: 1px } } @media (min-width: 900px) { #x { left: 2px } }
            @supports (display: none) { @layer base { main > p { right: 0 } } }
            .a { color: green; & p { top: 1px; --v: {a: b}; &.b { top: 2px } } .c { top: 3px } bottom: 1px }
            p::before { content: '}' } p::-moz-nothing { top: 0 } ::view-transition-new(x) { top: 0 }";
        let all = rules(css);
        let found: Vec<_> = all.iter().map(|r| (r.selector.as_str(), r.body.as_str(), r.around.join(" "))).collect();
        assert_eq!(
            found,
            [
                ("p", "color: red", String::new()),
                (".b, #y", "margin: 1px", String::new()),
                ("#x", "left: 1px", "@media (min-width: 700px)".into()),
                ("main > p", "right: 0", "@supports (display: none) @layer base".into()),
                (".a p.b", "top: 2px", String::new()),
                (".a p", "top: 1px; --v: {a: b};", String::new()),
                ("p::before", "content: '}'", String::new()),
            ]
        );
        assert!(all[2].specificity > all[1].specificity && all[1].specificity > all[0].specificity);
        assert!(all[6].is_part && !all[0].is_part);
    }

    #[test]
    fn strange_sheets() {
        for css in [
            "",
            "{",
            "}",
            "p{",
            "p{a:b",
            "@media",
            "@media{p{top:0",
            "p{{{{",
            "p;;;{top:0}",
            "@layer{@layer{p{",
            "\u{feff}p{é:ű}",
        ] {
            rules(css);
        }
        rules(&"p{".repeat(5000));
        assert_eq!(rules(&"p{top:0}".repeat(3000)).len(), MOST);
    }
}
