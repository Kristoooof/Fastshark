//! Box tree construction: anonymous boxes, form controls, lists and tables.

use super::Resources;
use super::field::Edited;
use crate::css::property::{Clear, Display, Float, ListStyle, Position, Size, TextAlign, WhiteSpace};
use crate::css::property::{LineHeight, Wide};
use crate::css::selector::{Pseudo, VIEW_NEW, VIEW_OLD};
use crate::css::values::Lp;
use crate::css::words::Word;
use crate::dom::{Document, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::image::ImageData;
use crate::style::{ComputedStyle, StyleTree};
use std::cell::RefCell;
use std::sync::{Arc, OnceLock};

/// How text that runs from top to bottom lies on the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// A quarter to the right, so that the first line is on the right.
    Right,
    /// The same with the first line on the left.
    RightFlipped,
    /// A quarter to the left.
    Left,
}

impl Way {
    /// The style for a box that is turned only after everything is in its place.
    fn turn(self, s: &ComputedStyle) -> ComputedStyle {
        let mut t = s.clone();
        // Where the top, right, bottom and left side come from.
        let from: [usize; 4] = match self {
            Way::Right => [1, 2, 3, 0],
            Way::RightFlipped => [3, 2, 1, 0],
            Way::Left => [3, 0, 1, 2],
        };
        t.padding = from.map(|i| s.padding[i].clone());
        t.border_width = from.map(|i| s.border_width[i]);
        t.border_style = from.map(|i| s.border_style[i]);
        t.border_color = from.map(|i| s.border_color[i]);
        (t.width, t.height) = (s.height.clone(), s.width.clone());
        (t.min_width, t.min_height) = (s.min_height.clone(), s.min_width.clone());
        (t.max_width, t.max_height) = (s.max_height.clone(), s.max_width.clone());
        t.margin = [const { Size::Len(Lp::ZERO) }; 4];
        t.inset = [const { Size::Auto }; 4];
        (t.position, t.float, t.z_index, t.layer) = (Position::Relative, Float::None, None, None);
        (t.transform, t.opacity) = (None, 1.0);
        t
    }
}

pub type Islands = Vec<(Arc<BoxNode>, crate::svg::Island)>;

/// What the first line of a box looks like.
pub struct FirstLine {
    pub style: Arc<ComputedStyle>,
    /// Its background.
    pub under: Arc<ComputedStyle>,
    /// The same contents as those of the box, as they look there.
    pub items: Vec<Item>,
}

pub struct BoxNode {
    pub node: NodeId,
    pub style: Arc<ComputedStyle>,
    pub kind: BoxKind,
    pub anonymous: bool,
    /// An inline element around blocks, which has no size of its own.
    pub thin: bool,
    /// Stands for the element itself, not for a part or something generated.
    pub own: bool,
    /// Text of a list marker, including its trailing gap. Empty for bullets.
    pub marker: Option<String>,
    pub center_content: bool,
    /// Holds floats that reach out of this box into its surroundings.
    pub has_floats: bool,
    /// Something in it, or itself, is a part as high as what is around.
    pub follows_height: bool,
    /// What is edited, in the focused field.
    pub caret: Option<Edited>,
    /// How wide a field is that does not say so, whatever it contains.
    pub natural: Option<f32>,
    /// What the mark in front of it looks like, if the page has said so.
    pub mark: Option<Arc<ComputedStyle>>,
    /// The title in the frame of a `<fieldset>`.
    pub legend: Option<Arc<BoxNode>>,
    pub first_line: Option<Box<FirstLine>>,
    /// The picture in front of a list item.
    pub bullet: Option<Arc<ImageData>>,
    /// Ordinary boxes in a drawing.
    pub islands: Option<Box<Islands>>,
}

pub enum BoxKind {
    Block(Vec<Arc<BoxNode>>),
    Inline(Vec<Item>),
    Flex(Vec<Arc<BoxNode>>),
    Grid(Vec<Arc<BoxNode>>),
    Table(Table),
    /// Replaced content; without data only the frame is painted.
    Image {
        data: Option<Arc<ImageData>>,
        natural: (f32, f32),
    },
    /// A part of a formula.
    Math(super::math::Math),
    /// A box in which text runs from top to bottom.
    Turned(Arc<BoxNode>, Way),
}

pub enum Item {
    Text {
        text: String,
        node: NodeId,
        style: Arc<ComputedStyle>,
        /// The words in it, once somebody has looked for them.
        words: OnceLock<super::inline::Words>,
    },
    Open {
        node: NodeId,
        style: Arc<ComputedStyle>,
    },
    Close {
        style: Arc<ComputedStyle>,
    },
    Atomic(Arc<BoxNode>),
    OutOfFlow(Arc<BoxNode>),
    Float(Arc<BoxNode>),
    /// Line break with its `clear` value.
    Break(Clear),
}

pub struct Table {
    pub captions: Vec<Arc<BoxNode>>,
    pub rows: Vec<Row>,
}

pub struct Row {
    pub node: NodeId,
    pub style: Arc<ComputedStyle>,
    pub cells: Vec<Cell>,
}

pub struct Cell {
    pub b: Arc<BoxNode>,
    pub colspan: usize,
    pub rowspan: usize,
}

/// Result of walking an element's children.
enum Piece {
    Inline(Item),
    Block(Arc<BoxNode>),
}

/// The box of an element in the last layout, and what it was made for.
pub struct KeptBox {
    style: Arc<ComputedStyle>,
    display: Display,
    is_item: bool,
    /// What it had to give to its first line and letter, and whether it did.
    first: First,
    took: (bool, bool),
    b: Arc<BoxNode>,
}

/// Both are for the first text there is, wherever that is.
#[derive(Default)]
struct First {
    line: Option<(Arc<ComputedStyle>, Arc<ComputedStyle>)>,
    letter: Option<Arc<ComputedStyle>>,
}

impl First {
    fn is_same(&self, o: &First) -> bool {
        let line = match (&self.line, &o.line) {
            (Some(a), Some(b)) => Arc::ptr_eq(&a.0, &b.0) && Arc::ptr_eq(&a.1, &b.1),
            (a, b) => a.is_none() && b.is_none(),
        };
        line && match (&self.letter, &o.letter) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        }
    }
}

impl BoxNode {
    /// Whether it has a page inside.
    pub fn is_frame(&self) -> bool {
        matches!(&self.kind, BoxKind::Image { data: Some(d), .. } if d.inner_page().is_some())
    }

    pub fn new(node: NodeId, style: &Arc<ComputedStyle>, kind: BoxKind) -> Self {
        let part = |v: &Size| matches!(v, Size::Len(l) if l.has_percent());
        let inside = match &kind {
            BoxKind::Block(v) | BoxKind::Flex(v) | BoxKind::Grid(v) => v.iter().any(|b| b.follows_height),
            BoxKind::Inline(items) => items.iter().any(|i| match i {
                Item::Atomic(b) | Item::Float(b) => b.follows_height,
                _ => false,
            }),
            _ => false,
        };
        let follows_height = inside || part(&style.height) || part(&style.min_height) || part(&style.max_height);
        BoxNode {
            node,
            style: style.clone(),
            kind,
            anonymous: false,
            thin: false,
            own: false,
            marker: None,
            center_content: false,
            has_floats: false,
            follows_height,
            caret: None,
            natural: None,
            bullet: None,
            first_line: None,
            legend: None,
            mark: None,
            islands: None,
        }
    }

    /// Margins do not collapse through these.
    pub fn is_formatting_root(&self) -> bool {
        let s = &self.style;
        s.is_scroll_box()
            || self.legend.is_some()
            || s.columns.is_some()
            || s.spans_columns
            || s.is_out_of_flow()
            || self.center_content
            || s.float != Float::None
            || !matches!(s.display, Display::Block | Display::ListItem)
            || !matches!(self.kind, BoxKind::Block(_) | BoxKind::Inline(_))
    }

    pub fn marker_style(&self) -> ComputedStyle {
        let mut s = self.mark.as_ref().map_or_else(|| self.style.child(), |m| m.child());
        (s.list_style, s.display) = (self.style.list_style, Display::Block);
        s.underline_color = None;
        s.overline_color = None;
        s.strike_color = None;
        s
    }
}

pub struct Builder<'a> {
    pub doc: &'a Document,
    pub styles: &'a StyleTree,
    pub resources: &'a Resources<'a>,
    pub text: &'a dyn crate::text::TextBackend,
    pub viewport: crate::Viewport,
    /// Boxes of the last layout. Those of elements in `stale`, or with one of
    /// those inside, are wrong now.
    pub boxes: RefCell<HashMap<NodeId, KeptBox>>,
    pub stale: Option<&'a HashSet<NodeId>>,
    /// The ones that are different only because of what is around them.
    pub renewed: RefCell<HashSet<NodeId>>,
    /// The one that is not among the others of its parent.
    pub elsewhere: std::cell::Cell<Option<NodeId>>,
    /// The style for the first letter, until that has been found.
    pub first: RefCell<Option<Arc<ComputedStyle>>>,
    /// The style of the first line and of the block it was made for, until that
    /// line has been found.
    pub line: RefCell<Option<(Arc<ComputedStyle>, Arc<ComputedStyle>)>>,
    /// The one that was found, for the box that is made next.
    pub ready: RefCell<Option<Box<FirstLine>>>,
}

fn as_block(s: &ComputedStyle) -> ComputedStyle {
    let mut s = s.child();
    s.display = Display::Block;
    s
}

/// The first letter of a text with the signs around it, and what follows.
fn first_letter(t: &str) -> Option<(&str, &str)> {
    let start = t.find(|c: char| !c.is_whitespace())?;
    let is_sign = |c: char| !c.is_alphanumeric() && !c.is_whitespace() && c != '<' && !matches!(c, '-' | '$' | '+');
    let letter = start + t[start..].find(|c: char| !is_sign(c))?;
    let end = letter + t[letter..].chars().next().filter(|c| !c.is_whitespace())?.len_utf8();
    let more = t[end..].find(|c: char| !(is_sign(c) || crate::text::is_mark(c))).unwrap_or(t.len() - end);
    Some((&t[start..end + more], &t[end + more..]))
}

fn is_blank(t: &str) -> bool {
    t.bytes().all(|b| matches!(b, b' ' | b'\n' | b'\t' | b'\r' | 0x0C))
}

fn keeps_space(s: &ComputedStyle) -> bool {
    matches!(s.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap)
}

impl Builder<'_> {
    pub fn root(&self) -> Arc<BoxNode> {
        let html = self.doc.children(Document::ROOT).find(|c| self.doc.is_element(*c));
        match html.and_then(|h| Some((h, self.styles.get(h)?))) {
            Some((h, s)) if s.display != Display::None => self.element(h, s, s.display),
            _ => Arc::new(BoxNode::new(Document::ROOT, ComputedStyle::initial(), BoxKind::Block(Vec::new()))),
        }
    }

    pub fn number(&self, id: NodeId, name: &str) -> Option<f32> {
        self.doc.attr(id, name)?.trim().trim_end_matches("px").parse().ok().filter(|v: &f32| v.is_finite())
    }

    /// Box for an element whose outer display is already decided.
    pub(super) fn element(&self, id: NodeId, style: &Arc<ComputedStyle>, display: Display) -> Arc<BoxNode> {
        self.element_or_item(id, style, display, false)
    }

    /// The items of a flexbox or grid are blocks also by their style.
    fn element_or_item(&self, id: NodeId, style: &Arc<ComputedStyle>, display: Display, is_item: bool) -> Arc<BoxNode> {
        let numbered = display == Display::ListItem && self.doc.tag(id) != Some("summary");
        let first = First { line: self.line.borrow().clone(), letter: self.first.borrow().clone() };
        if let Some(k) = self.boxes.borrow().get(&id)
            && self.stale.is_some_and(|s| !s.contains(&id))
            && Arc::ptr_eq(&k.style, style)
            && k.display == display
            && k.is_item == is_item
        {
            let is_same = k.first.is_same(&first);
            if !is_same {
                self.renewed.borrow_mut().insert(id);
            }
            // The number depends on the neighbours.
            if is_same && (!numbered || k.b.marker == self.marker(id, style)) {
                if k.took.0 {
                    self.line.take();
                }
                if k.took.1 {
                    self.first.take();
                }
                return k.b.clone();
            }
        }
        let mut b = self.new_element(id, style, display);
        if is_item {
            b.style = blockify(&b.style);
        }
        let b = Arc::new(b);
        let took = (
            first.line.is_some() && self.line.borrow().is_none(),
            first.letter.is_some() && self.first.borrow().is_none(),
        );
        let kept = KeptBox { style: style.clone(), display, is_item, first, took, b: b.clone() };
        self.boxes.borrow_mut().insert(id, kept);
        b
    }

    /// Which way a box is turned, if the one around it is not already.
    fn turned(&self, id: NodeId, style: &ComputedStyle) -> Option<Way> {
        let of = |s: &ComputedStyle| match s.words.get(Word::WritingMode) {
            "vertical-rl" | "sideways-rl" => Some(Way::Right),
            "vertical-lr" => Some(Way::RightFlipped),
            "sideways-lr" => Some(Way::Left),
            _ => None,
        };
        let way = of(style)?;
        let around = self.styles.flat.parent(self.doc, id).and_then(|p| self.styles.get(p));
        around.is_none_or(|s| of(s).is_none()).then_some(way)
    }

    fn new_element(&self, id: NodeId, style: &Arc<ComputedStyle>, display: Display) -> BoxNode {
        let Some(way) = self.turned(id, style).filter(|_| !self.is_special(id)) else {
            return self.straight(id, style, display);
        };
        let inner = self.straight(id, &Arc::new(way.turn(style)), display);
        // What is seen of it belongs to the one inside.
        let mut s = style.child();
        (s.display, s.position, s.float, s.clear) = (style.display, style.position, style.float, style.clear);
        (s.margin, s.inset, s.z_index) = (style.margin.clone(), style.inset.clone(), style.z_index);
        (s.vertical_align, s.order) = (style.vertical_align, style.order);
        (s.align_self, s.justify_self) = (style.align_self, style.justify_self);
        (s.flex_grow, s.flex_shrink, s.flex_basis) = (style.flex_grow, style.flex_shrink, style.flex_basis.clone());
        (s.transform, s.opacity, s.layer) = (style.transform.clone(), style.opacity, style.layer);
        s.grid_place = style.grid_place.clone();
        BoxNode { own: true, ..BoxNode::new(id, &Arc::new(s), BoxKind::Turned(Arc::new(inner), way)) }
    }

    fn straight(&self, id: NodeId, style: &Arc<ComputedStyle>, display: Display) -> BoxNode {
        if let Some(mut b) = self.special(id, style) {
            b.own = true;
            if let BoxKind::Image { natural, .. } = &mut b.kind {
                *natural = (natural.0 * style.zoom, natural.1 * style.zoom);
            }
            return b;
        }
        let mut b = match display {
            _ if super::math::is_part(self.doc.tag(id))
                && matches!(display, Display::Math | Display::BlockMath | Display::TableCell) =>
            {
                self.math(id, style)
            }
            Display::Flex | Display::InlineFlex => BoxNode::new(id, style, BoxKind::Flex(self.flex_items(id, style))),
            Display::Grid | Display::InlineGrid => BoxNode::new(id, style, BoxKind::Grid(self.flex_items(id, style))),
            Display::Table | Display::InlineTable => BoxNode::new(id, style, BoxKind::Table(self.table(id, style))),
            _ if self.doc.tag(id) == Some("fieldset") => {
                let is_title = |n: &NodeId| {
                    let s = self.styles.get(*n).filter(|s| s.display != Display::None);
                    self.doc.tag(*n) == Some("legend")
                        && s.is_some_and(|s| !s.is_out_of_flow() && s.float == Float::None)
                };
                let legend = self.styles.flat.children(self.doc, id).find(is_title);
                let before = self.elsewhere.replace(legend);
                let kind = self.flow(id, style);
                self.elsewhere.set(before);
                let legend = legend.and_then(|n| Some(self.element(n, self.styles.get(n)?, Display::Block)));
                BoxNode { legend, ..BoxNode::new(id, style, kind) }
            }
            _ => {
                let kind = self.flow(id, style);
                BoxNode { first_line: self.ready.take(), ..BoxNode::new(id, style, kind) }
            }
        };
        b.has_floats = match &b.kind {
            BoxKind::Block(c) => {
                c.iter().any(|c| c.style.float != Float::None || c.has_floats && !c.is_formatting_root())
            }
            BoxKind::Inline(items) => items.iter().any(|i| matches!(i, Item::Float(_))),
            _ => false,
        };
        b.own = true;
        b.center_content = self.doc.tag(id) == Some("button");
        if display == Display::ListItem && self.doc.tag(id) != Some("summary") {
            b.marker = self.marker(id, style);
            b.mark = self.styles.pseudo(id, Pseudo::Marker).cloned();
            b.bullet = self.bullet(style).cloned();
        }
        b
    }

    fn is_special(&self, id: NodeId) -> bool {
        matches!(
            self.doc.tag(id),
            Some(
                VIEW_OLD
                    | VIEW_NEW
                    | "img"
                    | "svg"
                    | "canvas"
                    | "video"
                    | "audio"
                    | "iframe"
                    | "object"
                    | "embed"
                    | "input"
                    | "textarea"
                    | "select"
                    | "progress"
                    | "meter"
            )
        )
    }

    /// Replaced elements and form controls.
    fn special(&self, id: NodeId, style: &Arc<ComputedStyle>) -> Option<BoxNode> {
        let state = &*self.resources.state;
        let focused = state.focus == Some(id);
        let sized = |w: f32, h: f32| BoxNode::new(id, style, BoxKind::Image { data: None, natural: (w, h) });
        let label = |text: &str, placeholder: bool| {
            let mut s = style.child();
            if placeholder && let Some(p) = self.styles.pseudo(id, Pseudo::Placeholder) {
                s = p.child();
            }
            let item = Item::Text { text: text.to_string(), node: id, style: Arc::new(s), words: OnceLock::new() };
            let mut b = BoxNode::new(id, style, BoxKind::Inline(vec![item]));
            b.center_content = true;
            b
        };
        let fitted = style.rare.as_ref().is_some_and(|r| r.fitted);
        let with_width = |mut b: BoxNode, w: f32| {
            if b.style.width.is_auto() {
                let mut s = ComputedStyle::clone(&b.style);
                s.width = crate::css::property::Size::Len(crate::css::values::Lp::px(w));
                s.border_box = false;
                b.style = Arc::new(s);
            }
            b.natural = Some(w);
            b
        };
        Some(match self.doc.tag(id)? {
            VIEW_OLD | VIEW_NEW if self.doc.host(self.doc.top(id)).is_some_and(|h| self.doc.adds_to(h)) => {
                let natural = (self.number(id, "width")?, self.number(id, "height")?);
                BoxNode::new(id, style, BoxKind::Image { data: Some(super::views::holder().clone()), natural })
            }
            "img" => {
                match super::image_source(self.doc, id, self.viewport).and_then(|s| self.resources.images.get(s)) {
                    Some(i) => {
                        let dots = super::image_density(self.doc, id, self.viewport);
                        let natural = (i.width as f32 / dots, i.height as f32 / dots);
                        BoxNode::new(id, style, BoxKind::Image { data: Some(i.clone()), natural })
                    }
                    None => {
                        // Not loaded (yet): keep the announced size, else show the text.
                        let alt = self.doc.attr(id, "alt").unwrap_or_default();
                        match (self.number(id, "width"), self.number(id, "height")) {
                            (Some(w), Some(h)) => sized(w, h),
                            _ if alt.is_empty() => sized(0.0, 0.0),
                            _ => return Some(label(alt, false)),
                        }
                    }
                }
            }
            "svg" => {
                let shown = &self.resources.state.shown;
                let view: Vec<f32> = shown
                    .get(id, "viewbox")
                    .or_else(|| self.doc.attr(id, "viewbox"))
                    .unwrap_or_default()
                    .split([' ', ','])
                    .filter_map(|v| v.parse().ok())
                    .collect();
                let (vw, vh) = if let [_, _, w, h] = view[..] { (w, h) } else { (300.0, 150.0) };
                let natural = match (self.number(id, "width"), self.number(id, "height")) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) if vw > 0.0 => (w, w * vh / vw),
                    (None, Some(h)) if vh > 0.0 => (h * vw / vh, h),
                    _ => (vw, vh),
                };
                // Only the size decides the resolution, so 24×24 icons in any
                // displayed size share one source.
                let data = self.resources.vectors.and_then(|v| {
                    let size = if vw > 0.0 && vh > 0.0 { (vw, vh) } else { natural };
                    let moves =
                        |n: NodeId| !shown.of(n).is_empty() || self.styles.get(n).is_some_and(|s| s.motion.is_some());
                    let moves = moves(id) || self.doc.descendants(id).any(moves);
                    v.get(
                        crate::svg::serialize(self.doc, self.styles, self.resources, self.text, id, size),
                        moves,
                        view.len() != 4,
                    )
                });
                let mut b = BoxNode::new(id, style, BoxKind::Image { data, natural });
                let islands =
                    crate::svg::islands(self.doc, shown, self.styles, id, natural).into_iter().filter_map(|i| {
                        let s = self.styles.get(i.node)?;
                        Some((self.element(i.node, s, Display::Block), i))
                    });
                b.islands = Some(islands.collect::<Vec<_>>()).filter(|l| !l.is_empty()).map(Box::new);
                b
            }
            "canvas" => {
                let (w, h) = super::canvas_size(self.doc, id);
                let data = state.drawings.get(&id).map(|d| d.0.clone());
                BoxNode::new(id, style, BoxKind::Image { data, natural: (w as f32, h as f32) })
            }
            "video" => {
                let film = state.drawings.get(&id).map(|d| d.0.clone());
                let poster = super::image_source(self.doc, id, self.viewport)
                    .and_then(|s| self.resources.images.get(s))
                    .cloned();
                if let Some(s) = film.as_ref().and_then(|f| f.surface()) {
                    s.set_poster(poster.clone());
                }
                let data = film.or(poster);
                let size = data.as_ref().map_or((300.0, 150.0), |i| (i.width as f32, i.height as f32));
                BoxNode::new(id, style, BoxKind::Image { data, natural: size })
            }
            // Without controls there is nothing to see of it.
            "audio" => {
                let data = state.drawings.get(&id).map(|d| d.0.clone());
                BoxNode::new(id, style, BoxKind::Image { data, natural: (300.0, 54.0) })
            }
            "iframe" => {
                let data = state.drawings.get(&id).map(|d| d.0.clone());
                BoxNode::new(id, style, BoxKind::Image { data, natural: (300.0, 150.0) })
            }
            "object" | "embed" => sized(300.0, 150.0),
            "input" => match self.doc.attr(id, "type").unwrap_or("text").to_ascii_lowercase().as_str() {
                // Marked as a control: its lower edge sits on the baseline.
                // Without its usual look it is a box like any other.
                "checkbox" | "radio"
                    if style.plain
                        || crate::style::parts(self.doc, id).iter().any(|p| self.styles.pseudo(id, *p).is_some()) =>
                {
                    return None;
                }
                "range" => BoxNode { natural: Some(129.0), ..self.range(id, style) },
                "color" => self.color(id, style),
                "file" => clip(with_width(self.file(id, style), style.font_size * 18.9)),
                k @ ("date" | "month" | "week" | "time" | "datetime-local") => self.date(id, style, k),
                "checkbox" | "radio" => self.tick(id, style),
                "image" => sized(0.0, 0.0),
                "submit" => label(self.doc.attr(id, "value").unwrap_or("Submit"), false),
                "reset" => label(self.doc.attr(id, "value").unwrap_or("Reset"), false),
                "button" => label(self.doc.attr(id, "value").unwrap_or(" "), false),
                kind => {
                    let mut value = state.value(self.doc, id);
                    let is_secret = kind == "password";
                    let edited = Edited::new(&value, state.caret, state.anchor, is_secret);
                    if is_secret {
                        value.clone_from(&edited.shown);
                    }
                    let mut b = if value.is_empty() {
                        // The no-break space keeps empty fields one line tall.
                        label(self.doc.attr(id, "placeholder").unwrap_or("\u{A0}"), true)
                    } else {
                        label(&value, false)
                    };
                    b.caret = focused.then_some(edited);
                    // The text does not reach into the padding.
                    let mut s = style.child();
                    (s.display, s.clip) = (Display::Block, true);
                    (b.style, b.center_content) = (Arc::new(s), false);
                    let inner = BoxKind::Block(vec![Arc::new(b)]);
                    let b = BoxNode { center_content: true, ..BoxNode::new(id, style, inner) };
                    let columns = self.number(id, "size").unwrap_or(20.0).clamp(1.0, 500.0);
                    if fitted { clip(b) } else { clip(with_width(b, columns * style.font_size * 0.6625)) }
                }
            },
            "textarea" => {
                let text = state.value(self.doc, id);
                let edited = Edited::new(&text, state.caret, state.anchor, false);
                let b = match text.as_str() {
                    "" => label(self.doc.attr(id, "placeholder").unwrap_or("\u{A0}"), true),
                    t => label(t, false),
                };
                let (cols, rows) = (self.number(id, "cols").unwrap_or(20.0), self.number(id, "rows").unwrap_or(2.0));
                let mut b = if fitted { b } else { with_width(b, cols * style.font_size * 0.6 + 15.0) };
                b.center_content = false;
                b.caret = focused.then_some(edited);
                if b.style.height.is_auto() && !fitted {
                    let mut s = ComputedStyle::clone(&b.style);
                    let line = match s.line_height {
                        LineHeight::Normal => s.font_size * 1.15,
                        LineHeight::Factor(f) => f * s.font_size,
                        LineHeight::Px(p) => p,
                    };
                    s.height = crate::css::property::Size::Len(crate::css::values::Lp::px(rows * line.round()));
                    s.border_box = false;
                    b.style = Arc::new(s);
                }
                clip(b)
            }
            "select" if crate::state::is_list_box(self.doc, id) => return None,
            "select" => self.list(id, style),
            "progress" | "meter" => self.gauge(id, style),
            _ => return None,
        })
    }

    /// The picture that stands for the mark, once it is there.
    fn bullet(&self, style: &ComputedStyle) -> Option<&Arc<ImageData>> {
        match style.words.get(Word::ListImage) {
            "none" => None,
            u => self.resources.images.get(u),
        }
    }

    fn marker(&self, id: NodeId, style: &ComputedStyle) -> Option<String> {
        let index = || crate::style::list_index(self.doc, id);
        if self.styles.pseudo(id, Pseudo::Marker).is_some_and(|m| m.content.is_some()) {
            return Some(self.styles.generated(id, Pseudo::Marker).to_string());
        }
        if self.bullet(style).is_some() {
            return Some("\u{FFFC}".into());
        }
        Some(match style.list_style {
            ListStyle::None => return None,
            // Drawn as shapes, see `Ctx::marker`.
            ListStyle::Disc | ListStyle::Circle | ListStyle::Square => String::new(),
            ListStyle::Other => self.styles.mark(style, index()).replace(' ', "\u{A0}"),
            l => format!("{}.\u{A0}", l.format(index())),
        })
    }

    pub(super) fn flow(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxKind {
        let mut out = Vec::new();
        if style.display == Display::ListItem
            && self.doc.tag(id) == Some("summary")
            && style.list_style != ListStyle::None
        {
            let open = self.doc.parent(id).is_some_and(|d| self.resources.state.attr(self.doc, d, "open").is_some());
            let mut small = style.child();
            small.font_size *= 0.75;
            let text = if open { "▼\u{A0}" } else { "▶\u{A0}" }.to_string();
            out.push(Piece::Inline(Item::Text { text, node: id, style: Arc::new(small), words: OnceLock::new() }));
        }
        if style.list_inside
            && style.display == Display::ListItem
            && let Some(i) = self.bullet(style)
        {
            let mut s = style.child();
            s.display = Display::InlineBlock;
            s.margin[if style.rtl { 3 } else { 1 }] = Size::Len(Lp::Linear { px: 7.0, pct: 0.0 });
            let kind = BoxKind::Image { data: Some(i.clone()), natural: (i.width as f32, i.height as f32) };
            out.push(Piece::Inline(Item::Atomic(Arc::new(BoxNode::new(id, &Arc::new(s), kind)))));
        } else if style.list_inside
            && style.display == Display::ListItem
            && let Some(mark) = self.marker(id, style)
        {
            let has_own = self.styles.pseudo(id, Pseudo::Marker).is_some_and(|m| m.content.is_some());
            let text = match style.list_style {
                _ if has_own => mark,
                ListStyle::Disc => "•\u{A0}".into(),
                ListStyle::Circle => "◦\u{A0}".into(),
                ListStyle::Square => "▪\u{A0}".into(),
                _ => mark,
            };
            let own = self.styles.pseudo(id, Pseudo::Marker);
            let mut mark = own.map_or_else(|| style.child(), |m| m.child());
            if own.is_none_or(|m| m.content.is_none())
                && matches!(style.list_style, ListStyle::Disc | ListStyle::Circle | ListStyle::Square)
            {
                // As far from the text as in Chromium.
                mark.letter_spacing = mark.font_size * 0.375;
            }
            out.push(Piece::Inline(Item::Text { text, node: id, style: Arc::new(mark), words: OnceLock::new() }));
        }
        let first = self.styles.pseudo(id, Pseudo::FirstLetter).cloned();
        let has_first = first.is_some();
        let before = has_first.then(|| self.first.replace(first));
        // The own one counts more than one from outside.
        let line = self.styles.pseudo(id, Pseudo::FirstLine).map(|l| (l.clone(), style.clone()));
        let around = line.is_some().then(|| self.line.replace(line));
        self.content(id, style, &mut Vec::new(), &mut out);
        if let Some(b) = before {
            *self.first.borrow_mut() = b;
        }
        let kind = self.wrap(id, style, out);
        if let Some(a) = around {
            // There may be no line at all.
            *self.line.borrow_mut() = a.filter(|_| self.line.borrow().is_some());
        }
        kind
    }

    fn pseudo(&self, id: NodeId, p: Pseudo, open: &[(NodeId, Arc<ComputedStyle>)], out: &mut Vec<Piece>) {
        let Some(style) = self.styles.pseudo(id, p) else { return };
        let text = self.styles.generated(id, p).to_string();
        let item = Item::Text { text, node: id, style: style.clone(), words: OnceLock::new() };
        if style.display == Display::Inline {
            out.push(Piece::Inline(Item::Open { node: id, style: style.clone() }));
            out.push(Piece::Inline(item));
            out.push(Piece::Inline(Item::Close { style: style.clone() }));
        } else if style.display != Display::None {
            let has_text = !matches!(&item, Item::Text { text, .. } if text.is_empty());
            let kind = if has_text { BoxKind::Inline(vec![item]) } else { BoxKind::Block(Vec::new()) };
            self.push_box(Arc::new(BoxNode::new(id, style, kind)), open, out);
        }
    }

    /// Children of `id`, flattened: blocks inside inline elements split them.
    fn content(
        &self,
        id: NodeId,
        style: &Arc<ComputedStyle>,
        open: &mut Vec<(NodeId, Arc<ComputedStyle>)>,
        out: &mut Vec<Piece>,
    ) {
        self.pseudo(id, Pseudo::Before, open, out);
        let mut parts = Vec::new();
        for c in self.styles.flat.children(self.doc, id) {
            if self.is_shown_part(c) {
                parts.push(c);
            } else if parts.is_empty() || !self.doc.text(c).is_some_and(is_blank) {
                self.missing_table(id, style, &mut parts, open, out);
                self.child(c, style, open, out);
            }
        }
        self.missing_table(id, style, &mut parts, open, out);
        self.pseudo(id, Pseudo::After, open, out);
    }

    fn is_shown_part(&self, c: NodeId) -> bool {
        use Display::*;
        self.styles.get(c).is_some_and(|s| matches!(s.display, TableRowGroup | TableRow | TableCell))
    }

    /// Rows and cells that are in no table get one of their own.
    fn missing_table(
        &self,
        id: NodeId,
        style: &Arc<ComputedStyle>,
        parts: &mut Vec<NodeId>,
        open: &[(NodeId, Arc<ComputedStyle>)],
        out: &mut Vec<Piece>,
    ) {
        if parts.is_empty() {
            return;
        }
        let mut s = style.child();
        s.display = if open.is_empty() { Display::Table } else { Display::InlineTable };
        let s = Arc::new(s);
        let mut t = Table { captions: Vec::new(), rows: Vec::new() };
        self.collect_rows_of(id, &s, std::mem::take(parts), &mut t);
        let b = BoxNode { anonymous: true, ..BoxNode::new(id, &s, BoxKind::Table(t)) };
        self.push_box(Arc::new(b), open, out);
    }

    /// The first letter of a block, which looks different.
    fn initial(&self, node: NodeId, style: &Arc<ComputedStyle>, text: &str, out: &mut Vec<Piece>) {
        let item = |style| Item::Text { text: text.to_string(), node, style, words: OnceLock::new() };
        if style.float == Float::None {
            out.push(Piece::Inline(Item::Open { node, style: style.clone() }));
            out.push(Piece::Inline(item(style.clone())));
            out.push(Piece::Inline(Item::Close { style: style.clone() }));
        } else {
            let kind = BoxKind::Inline(vec![item(Arc::new(style.child()))]);
            out.push(Piece::Inline(Item::Float(Arc::new(BoxNode::new(node, style, kind)))));
        }
    }

    /// One node in a box with this style.
    fn child(
        &self,
        c: NodeId,
        style: &Arc<ComputedStyle>,
        open: &mut Vec<(NodeId, Arc<ComputedStyle>)>,
        out: &mut Vec<Piece>,
    ) {
        if let Some(t) = self.doc.text(c) {
            let mut text = t.to_string();
            let first = self.first.borrow().clone();
            if let Some(first) = first
                && let Some((head, rest)) = first_letter(&text)
            {
                *self.first.borrow_mut() = None;
                self.initial(c, &first, head, out);
                text = rest.to_string();
            }
            out.push(Piece::Inline(Item::Text { text, node: c, style: style.clone(), words: OnceLock::new() }));
            return;
        }
        let Some(s) = self.styles.get(c).filter(|_| self.elsewhere.get() != Some(c)) else { return };
        match s.display {
            Display::None | Display::TableColumn => {}
            Display::Contents => self.content(c, s, open, out),
            _ if self.doc.tag(c) == Some("br") => out.push(Piece::Inline(Item::Break(s.clear))),
            _ if self.doc.tag(c) == Some("wbr") => {
                out.push(Piece::Inline(Item::Text {
                    text: "\u{200B}".into(),
                    node: c,
                    style: s.clone(),
                    words: OnceLock::new(),
                }));
            }
            Display::Ruby => {
                out.push(Piece::Inline(Item::Open { node: c, style: s.clone() }));
                self.ruby(c, s, out);
                out.push(Piece::Inline(Item::Close { style: s.clone() }));
            }
            Display::Inline | Display::RubyText if !self.is_special(c) && s.is_lifted() => self.lifted(c, s, open, out),
            Display::Inline | Display::RubyText if !self.is_special(c) => {
                out.push(Piece::Inline(Item::Open { node: c, style: s.clone() }));
                open.push((c, s.clone()));
                self.content(c, s, open, out);
                open.pop();
                out.push(Piece::Inline(Item::Close { style: s.clone() }));
            }
            d => {
                // The first line is where the first text is, but never in a box
                // that goes another way.
                let is_line =
                    |p: &Piece| matches!(p, Piece::Inline(i) if has_content(i)) || matches!(p, Piece::Block(_));
                let is_aside = s.is_out_of_flow() || s.float != Float::None || d.is_inline_level();
                let is_other = self.line.borrow().is_some() && (is_aside || out.iter().any(is_line));
                let kept = is_other.then(|| self.line.take());
                let b = self.element(c, s, d);
                if let Some(k) = kept {
                    *self.line.borrow_mut() = k;
                }
                self.push_box(b, open, out);
            }
        }
    }

    /// The first line of these contents, if it looks different.
    fn first_line(&self, items: &[Item]) -> Option<Box<FirstLine>> {
        if self.line.borrow().is_none() || !items.iter().any(has_content) {
            return None;
        }
        let (style, block) = self.line.take()?;
        // Most of them have the same one.
        let mut last: Option<(Arc<ComputedStyle>, Arc<ComputedStyle>)> = None;
        let mut other = |s: &Arc<ComputedStyle>| {
            if let Some((_, n)) = last.as_ref().filter(|(o, _)| Arc::ptr_eq(o, s)) {
                return n.clone();
            }
            let new = s.in_first_line(&style, &block);
            last = Some((s.clone(), new.clone()));
            new
        };
        let items = items.iter().map(|i| match i {
            Item::Text { text, node, style, .. } => {
                Item::Text { text: text.clone(), node: *node, style: other(style), words: OnceLock::new() }
            }
            Item::Open { node, style } => Item::Open { node: *node, style: other(style) },
            Item::Close { style } => Item::Close { style: other(style) },
            Item::Atomic(b) => Item::Atomic(b.clone()),
            Item::OutOfFlow(b) => Item::OutOfFlow(b.clone()),
            Item::Float(b) => Item::Float(b.clone()),
            Item::Break(c) => Item::Break(*c),
        });
        let items = items.collect();
        // As a whole it is like an inline element with nothing but a background.
        let whole = block.in_first_line(&style, &block);
        let mut under = whole.child();
        under.display = Display::Inline;
        for name in ["background-color", "background-image"] {
            under.copy_from(name, Wide::Inherit, &style);
        }
        let under = Arc::new(under);
        Some(Box::new(FirstLine { style: whole, under, items }))
    }

    /// An inline element that is a unit for others. Around nothing but blocks it
    /// becomes one itself.
    fn lifted(
        &self,
        c: NodeId,
        s: &Arc<ComputedStyle>,
        open: &mut Vec<(NodeId, Arc<ComputedStyle>)>,
        out: &mut Vec<Piece>,
    ) {
        let mut inside = Vec::new();
        self.content(c, s, &mut vec![(c, s.clone())], &mut inside);
        let is_block = |p: &Piece| matches!(p, Piece::Block(_));
        // Without the end before each block and the beginning after it.
        let kept = |i: usize| {
            is_block(&inside[i])
                || !(inside.get(i + 1).is_some_and(is_block) || i.checked_sub(1).is_some_and(|i| is_block(&inside[i])))
        };
        let kept: Vec<bool> = (0..inside.len()).map(kept).collect();
        let mut inside: Vec<Piece> = inside.into_iter().zip(kept).filter(|p| p.1).map(|p| p.0).collect();
        let is_solid = |p: &&Piece| match p {
            Piece::Inline(i) => has_content(i),
            Piece::Block(_) => true,
        };
        let ends = [inside.iter().find(is_solid), inside.iter().rev().find(is_solid)];
        if ends.iter().all(|p| p.is_some_and(is_block)) {
            let whole = Arc::new(s.around_blocks());
            let kind = self.wrap(c, &whole, inside);
            self.push_box(Arc::new(BoxNode { thin: true, ..BoxNode::new(c, &whole, kind) }), open, out);
            return;
        }
        out.push(Piece::Inline(Item::Open { node: c, style: s.clone() }));
        open.push((c, s.clone()));
        for p in inside.drain(..) {
            match p {
                Piece::Block(b) => self.push_box(b, open, out),
                p => out.push(p),
            }
        }
        open.pop();
        out.push(Piece::Inline(Item::Close { style: s.clone() }));
    }

    fn push_box(&self, b: Arc<BoxNode>, open: &[(NodeId, Arc<ComputedStyle>)], out: &mut Vec<Piece>) {
        if b.style.is_out_of_flow() {
            out.push(Piece::Inline(Item::OutOfFlow(b)));
        } else if b.style.float != Float::None {
            out.push(Piece::Inline(Item::Float(b)));
        } else if b.style.display.is_inline_level() {
            out.push(Piece::Inline(Item::Atomic(b)));
        } else {
            // Close the surrounding inline boxes and reopen them afterwards.
            for (_, s) in open.iter().rev() {
                out.push(Piece::Inline(Item::Close { style: s.clone() }));
            }
            out.push(Piece::Block(b));
            for (n, s) in open {
                out.push(Piece::Inline(Item::Open { node: *n, style: s.clone() }));
            }
        }
    }

    fn anonymous(&self, node: NodeId, parent: &ComputedStyle, items: Vec<Item>) -> Arc<BoxNode> {
        let mut s = parent.child();
        s.display = Display::Block;
        let has_floats = items.iter().any(|i| matches!(i, Item::Float(_)));
        let first_line = self.first_line(&items);
        Arc::new(BoxNode {
            anonymous: true,
            has_floats,
            first_line,
            ..BoxNode::new(node, &Arc::new(s), BoxKind::Inline(items))
        })
    }

    fn wrap(&self, id: NodeId, style: &Arc<ComputedStyle>, pieces: Vec<Piece>) -> BoxKind {
        if !pieces.iter().any(|p| matches!(p, Piece::Block(_))) {
            let items: Vec<Item> =
                pieces.into_iter().filter_map(|p| if let Piece::Inline(i) = p { Some(i) } else { None }).collect();
            if items.iter().any(has_content) || items.iter().any(|i| matches!(i, Item::OutOfFlow(_) | Item::Float(_))) {
                *self.ready.borrow_mut() = self.first_line(&items);
                return BoxKind::Inline(items);
            }
            return BoxKind::Block(Vec::new());
        }
        *self.ready.borrow_mut() = None;
        let mut blocks = Vec::new();
        let mut run: Vec<Item> = Vec::new();
        let flush = |run: &mut Vec<Item>, blocks: &mut Vec<Arc<BoxNode>>| {
            let items = std::mem::take(run);
            if items.iter().any(has_content) || holds_boxes(&items) {
                blocks.push(self.anonymous(id, style, items));
            } else {
                blocks.extend(
                    items
                        .into_iter()
                        .filter_map(|i| if let Item::OutOfFlow(b) | Item::Float(b) = i { Some(b) } else { None }),
                );
            }
        };
        for p in pieces {
            match p {
                Piece::Inline(i) => run.push(i),
                Piece::Block(b) => {
                    flush(&mut run, &mut blocks);
                    blocks.push(b);
                }
            }
        }
        flush(&mut run, &mut blocks);
        BoxKind::Block(blocks)
    }

    fn flex_items(&self, id: NodeId, style: &Arc<ComputedStyle>) -> Vec<Arc<BoxNode>> {
        let mut items = Vec::new();
        self.collect_flex_items(id, style, &mut items);
        items.sort_by_key(|b| b.style.order);
        items
    }

    fn collect_flex_items(&self, id: NodeId, style: &Arc<ComputedStyle>, items: &mut Vec<Arc<BoxNode>>) {
        let pseudo = |p: Pseudo, items: &mut Vec<Arc<BoxNode>>| {
            if let Some(s) = self.styles.pseudo(id, p).filter(|s| s.display != Display::None) {
                let text = self.styles.generated(id, p).to_string();
                let item = Item::Text { text, node: id, style: Arc::new(s.child()), words: OnceLock::new() };
                items.push(Arc::new(BoxNode::new(id, &blockify(s), BoxKind::Inline(vec![item]))));
            }
        };
        pseudo(Pseudo::Before, items);
        for c in self.styles.flat.children(self.doc, id) {
            if let Some(t) = self.doc.text(c) {
                if !is_blank(t) {
                    let item =
                        Item::Text { text: t.to_string(), node: c, style: style.clone(), words: OnceLock::new() };
                    items.push(self.anonymous(id, style, vec![item]));
                }
                continue;
            }
            let Some(s) = self.styles.get(c) else { continue };
            match s.display {
                Display::None | Display::TableColumn => {}
                Display::Contents => self.collect_flex_items(c, s, items),
                _ if self.doc.tag(c) == Some("br") => {}
                d => items.push(self.element_or_item(c, s, d.blockified(), true)),
            }
        }
        pseudo(Pseudo::After, items);
    }

    fn table(&self, id: NodeId, style: &Arc<ComputedStyle>) -> Table {
        let mut t = Table { captions: Vec::new(), rows: Vec::new() };
        self.collect_rows(id, style, &mut t);
        t
    }

    fn collect_rows(&self, id: NodeId, style: &Arc<ComputedStyle>, t: &mut Table) {
        self.collect_rows_of(id, style, self.styles.flat.children(self.doc, id).collect(), t);
    }

    fn collect_rows_of(&self, id: NodeId, style: &Arc<ComputedStyle>, nodes: Vec<NodeId>, t: &mut Table) {
        // Cells directly inside a table share one anonymous row.
        let mut loose = false;
        let (mut has_head, mut foot) = (false, Vec::new());
        let mut others = Vec::new();
        for c in nodes.into_iter().map(Some).chain([None]) {
            if let Some(c) = c.filter(|c| !self.is_table_part(*c)) {
                others.push(c);
                continue;
            }
            // What is no part of a table shares a cell.
            if let Some(cell) = self.anonymous_cell(id, style, &mut others) {
                if !loose {
                    t.rows.push(loose_row(id, style));
                }
                if let Some(r) = t.rows.last_mut() {
                    r.cells.push(cell);
                }
                loose = true;
            }
            let Some(c) = c else { break };
            let Some(s) = self.styles.get(c) else { continue };
            match s.display {
                Display::None | Display::TableColumn => continue,
                // Wherever they are written, the head comes first and the foot last.
                Display::TableRowGroup if matches!(self.doc.tag(c), Some("thead" | "tfoot")) => {
                    let mut own = Table { captions: Vec::new(), rows: Vec::new() };
                    self.collect_rows(c, s, &mut own);
                    match self.doc.tag(c) {
                        Some("thead") if !has_head => {
                            t.rows.splice(0..0, own.rows);
                            has_head = true;
                        }
                        Some("tfoot") if foot.is_empty() => foot = own.rows,
                        _ => t.rows.extend(own.rows),
                    }
                }
                Display::TableRowGroup => self.collect_rows(c, s, t),
                Display::TableCaption => t.captions.push(self.element(c, s, Display::Block)),
                Display::TableRow => {
                    let mut row = Row { node: c, style: s.clone(), cells: Vec::new() };
                    self.collect_cells(c, &mut row);
                    t.rows.push(row);
                }
                _ => {
                    if !loose {
                        t.rows.push(loose_row(id, style));
                    }
                    if let Some(r) = t.rows.last_mut() {
                        r.cells.push(self.cell(c, s));
                    }
                    loose = true;
                    continue;
                }
            }
            loose = false;
        }
        t.rows.extend(foot);
    }

    /// Text with another one above or below of each of its parts.
    fn ruby(&self, id: NodeId, style: &Arc<ComputedStyle>, out: &mut Vec<Piece>) {
        let mut base: Vec<Piece> = Vec::new();
        let mut boxes = 0;
        for c in self.styles.flat.children(self.doc, id) {
            let note = self.styles.get(c).filter(|s| s.display == Display::RubyText);
            let Some(note) = note else {
                self.child(c, style, &mut Vec::new(), &mut base);
                continue;
            };
            let mut s = style.child();
            (s.display, s.text_align, s.white_space) = (Display::InlineBlock, TextAlign::Center, WhiteSpace::NoWrap);
            let place = if style.words.get(Word::RubyPlace) == "under" { "under" } else { "over" };
            s.words.set(Word::Spread, place);
            let s = Arc::new(s);
            // Whichever is shorter spreads over the other one.
            let spread = |s: &ComputedStyle| {
                let mut new = s.clone();
                new.words.set(Word::Spread, style.words.get(Word::RubyAlign));
                Arc::new(new)
            };
            let note = self.element(c, &spread(note), Display::Block);
            let kind = self.wrap(id, &s, std::mem::take(&mut base));
            let below = BoxNode { anonymous: true, ..BoxNode::new(id, &spread(&as_block(&s)), kind) };
            let mut both = vec![note, Arc::new(below)];
            if place == "under" {
                both.reverse();
            }
            out.push(Piece::Inline(Item::Atomic(Arc::new(BoxNode::new(id, &s, BoxKind::Block(both))))));
            boxes += 1;
        }
        // Without a note it is ordinary text.
        if boxes == 0 || base.iter().any(|p| matches!(p, Piece::Inline(Item::Text { text, .. }) if !is_blank(text))) {
            out.append(&mut base);
        }
    }

    fn collect_cells(&self, row: NodeId, out: &mut Row) {
        let style = out.style.clone();
        let mut others = Vec::new();
        for c in self.styles.flat.children(self.doc, row).map(Some).chain([None]) {
            if let Some(c) = c.filter(|c| !self.is_table_part(*c)) {
                others.push(c);
                continue;
            }
            out.cells.extend(self.anonymous_cell(row, &style, &mut others));
            if let Some(c) = c
                && let Some(s) = self.styles.get(c)
                && !matches!(s.display, Display::None | Display::TableColumn)
            {
                out.cells.push(self.cell(c, s));
            }
        }
    }

    fn is_table_part(&self, c: NodeId) -> bool {
        use Display::*;
        self.styles.get(c).is_some_and(|s| {
            matches!(s.display, None | TableColumn | TableRowGroup | TableCaption | TableRow | TableCell)
        })
    }

    /// One cell for nodes that belong into a table, but are no cells.
    fn anonymous_cell(&self, id: NodeId, style: &Arc<ComputedStyle>, nodes: &mut Vec<NodeId>) -> Option<Cell> {
        let mut s = style.child();
        s.display = Display::Block;
        let s = Arc::new(s);
        let mut out = Vec::new();
        for c in nodes.drain(..) {
            // White space alone needs none.
            if self.doc.text(c).is_none_or(|t| !out.is_empty() || !is_blank(t)) {
                self.child(c, &s, &mut Vec::new(), &mut out);
            }
        }
        let kind = self.wrap(id, &s, out);
        let is_empty = match &kind {
            BoxKind::Block(b) => b.is_empty(),
            _ => false,
        };
        let b = BoxNode { anonymous: true, ..BoxNode::new(id, &s, kind) };
        (!is_empty).then(|| Cell { b: Arc::new(b), colspan: 1, rowspan: 1 })
    }

    fn cell(&self, id: NodeId, s: &Arc<ComputedStyle>) -> Cell {
        let span = |name: &str, max: f32| self.number(id, name).unwrap_or(1.0).clamp(1.0, max) as usize;
        let is_math = self.doc.tag(id) == Some("mtd");
        let display = match s.display {
            Display::TableCell if !is_math => Display::Block,
            Display::TableCell => Display::BlockMath,
            d => d.blockified(),
        };
        Cell { b: self.element(id, s, display), colspan: span("colspan", 1000.0), rowspan: span("rowspan", 1000.0) }
    }
}

/// A row for cells that are in none.
fn loose_row(id: NodeId, style: &ComputedStyle) -> Row {
    let mut anon = style.child();
    anon.display = Display::TableRow;
    Row { node: id, style: Arc::new(anon), cells: Vec::new() }
}

pub(super) fn blockify(s: &Arc<ComputedStyle>) -> Arc<ComputedStyle> {
    let d = s.display.blockified();
    if d == s.display {
        return s.clone();
    }
    let mut s = ComputedStyle::clone(s);
    s.display = d;
    Arc::new(s)
}

fn clip(mut b: BoxNode) -> BoxNode {
    let mut s = ComputedStyle::clone(&b.style);
    s.clip = true;
    b.style = Arc::new(s);
    b
}

/// Whether an inline element has to be there because of boxes that refer to it.
fn holds_boxes(items: &[Item]) -> bool {
    items.iter().any(|i| matches!(i, Item::OutOfFlow(_)))
        && items.iter().any(|i| matches!(i, Item::Open { style, .. } if style.is_lifted()))
}

fn has_content(i: &Item) -> bool {
    match i {
        Item::Text { text, style, .. } => !is_blank(text) || keeps_space(style) && !text.is_empty(),
        Item::Atomic(_) | Item::Break(_) => true,
        _ => false,
    }
}
