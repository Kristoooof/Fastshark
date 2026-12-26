//! Boxes of the form controls that are more than a line of text. Their parts
//! can be styled, as pseudo-elements with the names that Chromium has for them.

use super::boxes::{BoxKind, BoxNode, Builder, Item};
use crate::css::color::Color;
use crate::css::property::{BorderStyle, Display, Size};
use crate::css::selector::Pseudo;
use crate::css::values::Lp;
use crate::dom::NodeId;
use crate::style::ComputedStyle;
use std::sync::{Arc, OnceLock};

const BLUE: Color = Color(0xFF00_75FF);

fn len(px: f32) -> Size {
    Size::Len(Lp::px(px))
}

fn percent(pct: f32) -> Size {
    Size::Len(Lp::Linear { px: 0.0, pct })
}

/// How dates look in the fields for them, with letters for what is not known.
pub fn date_text(kind: &str, value: &str) -> Option<String> {
    let parts: &[(&str, &str)] = match kind {
        "date" => &[("éééé", ". "), ("hh", ". "), ("nn", ".")],
        "month" => &[("éééé", ". "), ("hh", ".")],
        "week" => &[("éééé", ". "), ("hh", ". hét")],
        "time" => &[("óó", ":"), ("pp", "")],
        "datetime-local" => &[("éééé", ". "), ("hh", ". "), ("nn", ". "), ("óó", ":"), ("pp", "")],
        _ => return None,
    };
    // Anything else is no date at all.
    let is_date = value.chars().all(|c| c.is_ascii_digit() || "-T:W.".contains(c)) && value.len() < 40;
    let value = if is_date { value } else { "" };
    let mut known = value.split(['-', 'T', ':', 'W']).filter(|p| !p.is_empty());
    Some(parts.iter().map(|(name, end)| format!("{}{end}", known.next().unwrap_or(name))).collect())
}

/// Gives a part with the usual blue the colour that the page wants.
fn tint(s: &mut ComputedStyle) {
    if let Some(c) = s.accent.filter(|_| s.background == Some(BLUE)) {
        s.background = Some(c);
        s.border_color.iter_mut().filter(|b| **b == Some(BLUE)).for_each(|b| *b = Some(c));
    }
}

impl Builder<'_> {
    /// How far a slider, a `<progress>` or a `<meter>` is, from 0 to 1.
    fn share(&self, id: NodeId) -> f32 {
        let tag = self.doc.tag(id);
        let max = self.number(id, "max").unwrap_or(if tag == Some("input") { 100.0 } else { 1.0 });
        let min = if tag == Some("progress") { 0.0 } else { self.number(id, "min").unwrap_or(0.0) };
        let value = self.resources.state.value(self.doc, id);
        let usual = if tag == Some("input") { (min + max) / 2.0 } else { min };
        let value = value.trim().parse().ok().filter(|v: &f32| v.is_finite()).unwrap_or(usual);
        if max > min { ((value - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 }
    }

    fn part(
        &self,
        id: NodeId,
        p: Pseudo,
        change: impl FnOnce(&mut ComputedStyle),
        kind: BoxKind,
    ) -> Option<Arc<BoxNode>> {
        let mut s = ComputedStyle::clone(self.styles.pseudo(id, p)?);
        if s.display == Display::None {
            return None;
        }
        change(&mut s);
        Some(Arc::new(BoxNode::new(id, &Arc::new(s), kind)))
    }

    /// The bar of a control with its usual look.
    fn usual_bar(&self, id: NodeId, style: &ComputedStyle, share: f32, color: Color) -> Arc<BoxNode> {
        let block = |change: &dyn Fn(&mut ComputedStyle)| {
            let mut s = style.child();
            s.display = Display::Block;
            change(&mut s);
            Arc::new(s)
        };
        let round = [(); 4].map(|()| Lp::px(4.0));
        let bar = block(&|s| {
            (s.height, s.margin[0], s.margin[2]) = (len(8.0), len(4.0), len(4.0));
            (s.background, s.clip, s.border_box) = (Some(Color(0xFFEF_EFEF)), true, true);
            s.radius.clone_from(&round);
        });
        // The frame lies on top, but not where it is filled.
        let frame = block(&|s| {
            (s.height, s.border_box) = (len(8.0), true);
            (s.border_width, s.border_style) = ([1.0; 4], [BorderStyle::Solid; 4]);
            s.border_color = [Some(Color(0xFFB2_B2B2)); 4];
            s.radius.clone_from(&round);
        });
        let filled = block(&|s| {
            (s.height, s.margin[0]) = (len(8.0), len(-8.0));
            (s.width, s.background) = (percent(share * 100.0), Some(color));
            (s.radius[0], s.radius[3]) = (Lp::px(4.0), Lp::px(4.0));
        });
        let empty = |s: &Arc<ComputedStyle>| Arc::new(BoxNode::new(id, s, BoxKind::Block(Vec::new())));
        let kids = vec![empty(&frame), empty(&filled)];
        Arc::new(BoxNode::new(id, &bar, BoxKind::Block(kids)))
    }

    /// A box to tick, or one of several of which one is chosen.
    pub fn tick(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let mut s = ComputedStyle::clone(style);
        tint(&mut s);
        // Its lower edge sits on the baseline.
        let kind = BoxKind::Image { data: None, natural: (13.0, 13.0) };
        BoxNode { center_content: true, ..BoxNode::new(id, &Arc::new(s), kind) }
    }

    pub fn range(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let share = self.share(id);
        let mut kids = Vec::new();
        let mut above = 0.0;
        if !style.plain {
            kids.push(self.usual_bar(id, style, share, style.accent.unwrap_or(BLUE)));
            above = -16.0;
        }
        let place = |s: &mut ComputedStyle| {
            let w = if let Size::Len(l) = &s.width { l.resolve(0.0) } else { 0.0 };
            tint(s);
            s.margin[3] = Size::Len(Lp::Linear { px: -share * w, pct: share * 100.0 });
            if above != 0.0 {
                s.margin[0] = len(above);
            }
        };
        kids.extend(self.part(id, Pseudo::Thumb, place, BoxKind::Block(Vec::new())));
        let track = self.part(id, Pseudo::Track, |_| {}, BoxKind::Block(kids));
        let mut s = ComputedStyle::clone(style);
        s.align_items = crate::css::property::Align::Center;
        BoxNode::new(id, &Arc::new(s), BoxKind::Flex(track.into_iter().collect()))
    }

    pub fn gauge(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let share = self.share(id);
        let color = if self.doc.tag(id) == Some("meter") { self.verdict(id) } else { style.accent.unwrap_or(BLUE) };
        let bar = if style.plain {
            let filled = |s: &mut ComputedStyle| s.width = percent(share * 100.0);
            let filled = self.part(id, Pseudo::Filled, filled, BoxKind::Block(Vec::new()));
            self.part(id, Pseudo::Bar, |_| {}, BoxKind::Block(filled.into_iter().collect()))
        } else {
            Some(self.usual_bar(id, style, share, color))
        };
        // Margins stay inside.
        BoxNode { center_content: true, ..BoxNode::new(id, style, BoxKind::Block(bar.into_iter().collect())) }
    }

    /// The colour of a `<meter>`: whether its value is a good one.
    fn verdict(&self, id: NodeId) -> Color {
        let (min, max) = (self.number(id, "min").unwrap_or(0.0), self.number(id, "max").unwrap_or(1.0));
        let low = self.number(id, "low").unwrap_or(min);
        let high = self.number(id, "high").unwrap_or(max);
        let best = self.number(id, "optimum").unwrap_or((min + max) / 2.0);
        let value = self.number(id, "value").unwrap_or(min);
        let part = |v: f32| if v < low { 0i32 } else { 1 + i32::from(v > high) };
        match (part(value) - part(best)).abs() {
            0 => Color(0xFF10_7C10),
            1 => Color(0xFFFF_B900),
            _ => Color(0xFFD8_3B01),
        }
    }

    pub fn color(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let value = self.resources.state.value(self.doc, id);
        let hex = value.strip_prefix('#').filter(|h| h.len() == 6).and_then(|h| u32::from_str_radix(h, 16).ok());
        let paint = |s: &mut ComputedStyle| s.background = Some(Color(0xFF00_0000 | hex.unwrap_or(0)));
        let swatch = self.part(id, Pseudo::Swatch, paint, BoxKind::Block(Vec::new()));
        BoxNode::new(id, style, BoxKind::Block(swatch.into_iter().collect()))
    }

    fn line(&self, id: NodeId, style: Arc<ComputedStyle>, text: String) -> Item {
        Item::Text { text, node: id, style, words: OnceLock::new() }
    }

    pub fn file(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let many = self.doc.attr(id, "multiple").is_some();
        let names = self.resources.state.attr(self.doc, id, "chosen").filter(|_| {
            // Only what the user chose, not what the page says.
            self.resources.state.attrs_of(id).any(|a| a == "chosen")
        });
        let text = names.unwrap_or(if many { "Nincs fájl" } else { "Nincs fájl kiválasztva" });
        let label = if many { "Fájlok kiválasztása" } else { "Fájl kiválasztása" };
        let mut items = Vec::new();
        if let Some(s) = self.styles.pseudo(id, Pseudo::Button).filter(|s| s.display != Display::None) {
            let text = self.line(id, Arc::new(s.child()), label.into());
            items.push(Item::Atomic(Arc::new(BoxNode::new(id, s, BoxKind::Inline(vec![text])))));
        }
        items.push(self.line(id, Arc::new(style.child()), text.into()));
        BoxNode::new(id, style, BoxKind::Inline(items))
    }

    /// Text, and the mark at the right end that shows that something opens.
    /// `others` could stand there as well, so there has to be room for them.
    fn opens(&self, id: NodeId, style: &Arc<ComputedStyle>, text: Item, others: String) -> BoxNode {
        let mut s = style.child();
        (s.display, s.flex_grow, s.min_width, s.clip) = (Display::Block, 1.0, len(0.0), true);
        let mut unseen = style.child();
        (unseen.display, unseen.height, unseen.clip, unseen.hidden) = (Display::Block, len(0.0), true, true);
        let block = |s: ComputedStyle, items| Arc::new(BoxNode::new(id, &Arc::new(s), BoxKind::Inline(items)));
        let mut seen = style.child();
        seen.display = Display::Block;
        let mut lines = vec![block(seen, vec![text])];
        if !others.is_empty() {
            let text = self.line(id, Arc::new(unseen.child()), others);
            lines.push(block(unseen, vec![text]));
        }
        let mut kids = vec![Arc::new(BoxNode::new(id, &Arc::new(s), BoxKind::Block(lines)))];
        if !style.plain {
            kids.extend(self.part(id, Pseudo::Opener, |_| {}, BoxKind::Block(Vec::new())));
        }
        let mut s = ComputedStyle::clone(style);
        s.align_items = crate::css::property::Align::Center;
        BoxNode { center_content: true, ..BoxNode::new(id, &Arc::new(s), BoxKind::Flex(kids)) }
    }

    pub fn list(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let selected = self.resources.state.selected(self.doc, id);
        let name = |n: NodeId| match self.doc.attr(n, "label") {
            Some(l) if !l.is_empty() => l.to_string(),
            _ => self.doc.text_content(n).split_whitespace().collect::<Vec<_>>().join(" "),
        };
        let mut text = selected.map(name).unwrap_or_default();
        if text.is_empty() {
            text.push('\u{A0}');
        }
        let others = if style.width.is_auto() {
            let options = self.doc.descendants(id).filter(|n| self.doc.tag(*n) == Some("option"));
            let mut names: Vec<String> = options.map(name).collect();
            // The longest ones are enough to know the width.
            names.sort_by_key(|n| std::cmp::Reverse(n.chars().count()));
            names.truncate(12);
            names.join("\n")
        } else {
            String::new()
        };
        self.opens(id, style, self.line(id, Arc::new(style.child()), text), others)
    }

    pub fn date(&self, id: NodeId, style: &Arc<ComputedStyle>, kind: &str) -> BoxNode {
        let state = &self.resources.state;
        let value = state.value(self.doc, id);
        let draft = state.attrs_of(id).any(|a| a == "draft").then(|| state.attr(self.doc, id, "draft")).flatten();
        let text = match draft {
            Some(d) => d.to_string(),
            None => date_text(kind, &value).unwrap_or_default(),
        };
        self.opens(id, style, self.line(id, Arc::new(style.child()), text), String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        let text = |k, v| date_text(k, v).expect("a kind of date");
        assert_eq!(text("date", "2026-12-26"), "2026. 12. 26.");
        assert_eq!(text("date", ""), "éééé. hh. nn.");
        assert_eq!(text("datetime-local", "2026-12-26T08:05"), "2026. 12. 26. 08:05");
        assert_eq!(text("time", "08:05"), "08:05");
        assert_eq!(text("month", "2026-02"), "2026. 02.");
        assert_eq!(text("week", "2026-W07"), "2026. 07. hét");
        assert_eq!(text("week", ""), "éééé. hh. hét");
        assert_eq!(text("date", "<b>-x"), "éééé. hh. nn.");
    }
}
