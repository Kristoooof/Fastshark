//! Computed styles and the cascade.

use crate::css::anchor::{self, Tether};
use crate::css::background::Layers;
use crate::css::color::{self, Color};
use crate::css::effects::{Filter, Matrix, Shadow, Transform};
use crate::css::frame::BorderImage;
use crate::css::grid::Line;
use crate::css::motion::{Keyframes, Motion};
use crate::css::numbers::{self, Custom};
use crate::css::property::*;
use crate::css::selector::{self, Names, Pseudo, Reach, Selector, has_class};
use crate::css::shape::Clip;
use crate::css::sheet::{Rule, Stylesheet, Viewport, parse_declarations};
use crate::css::syntax::scan_until;
use crate::css::values::{Lp, UnitContext};
use crate::css::words::{Raw, Word, Words, unquoted};
use crate::dom::{Document, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::flat::Flat;
use crate::layout::restyle::Change;
use crate::motion::{self, Animator};
use crate::state::State;
use crate::text::Axes;
use std::borrow::Cow;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Counter names with a value or step.
pub type CounterList = Arc<[(Box<str>, i32)]>;

/// Custom properties. Pages may have thousands at the top and a few more in
/// many elements, so each element only holds its own and refers to the rest.
#[derive(Clone, Debug, Default)]
pub struct Vars {
    /// `None` hides one from further up.
    own: HashMap<Box<str>, Option<Arc<str>>>,
    above: Option<Arc<Vars>>,
    /// The same for equal lists, and in practice for no others. Comparing
    /// thousands of texts for every element would take too long.
    mark: u128,
}

impl PartialEq for Vars {
    fn eq(&self, o: &Vars) -> bool {
        self.mark == o.mark
    }
}

impl Vars {
    fn new(own: HashMap<Box<str>, Option<Arc<str>>>, above: Option<Arc<Vars>>) -> Vars {
        use std::hash::{Hash, Hasher};
        // The order in the table must not matter.
        let one = |seed: u64, e: (&str, &Option<Arc<str>>)| {
            let mut h = crate::fast::FastHasher::default();
            h.write_u64(seed);
            e.hash(&mut h);
            h.finish().wrapping_mul(0x9E37_79B9_7F4A_7C15)
        };
        let all = |seed| own.iter().fold(0u64, |a, e| a.wrapping_add(one(seed, (&**e.0, e.1)).rotate_left(17)));
        let above_mark = above.as_ref().map_or(1, |a| a.mark);
        let mark = (u128::from(all(0x51)) << 64 | u128::from(all(0xA7_0001)))
            ^ above_mark.rotate_left(41).wrapping_mul(0x2545_F491_4F6C_DD1D_9E37_79B9_7F4A_7C15);
        Vars { own, above, mark }
    }

    fn get(&self, name: &str) -> Option<&Arc<str>> {
        let mut at = self;
        loop {
            if let Some(v) = at.own.get(name) {
                return v.as_ref();
            }
            at = at.above.as_deref()?;
        }
    }

    /// Adds some to those that an element inherits.
    fn with(above: &Arc<Vars>, own: HashMap<Box<str>, Option<Arc<str>>>) -> Vars {
        let mut v = Vars { own, above: Some(above.clone()), mark: 0 };
        // Small layers are joined, or looking through them would take long.
        while let Some(a) = v.above.clone().filter(|a| a.own.len() <= 2 * v.own.len() + 4) {
            for (k, x) in &a.own {
                v.own.entry(k.clone()).or_insert_with(|| x.clone());
            }
            v.above.clone_from(&a.above);
        }
        Vars::new(v.own, v.above)
    }
}

/// What only few boxes have.
#[derive(Clone, Debug, PartialEq)]
pub struct Rare {
    pub bars: Bars,
    pub contained: [bool; 2],
    pub snap: Option<Snap>,
    /// Which part of it comes to rest: 0 is the start, 1 the end.
    pub snap_align: [Option<f32>; 2],
    pub snap_stop: bool,
    pub snap_padding: [Lp; 4],
    pub snap_margin: [f32; 4],
    pub tether: Option<Arc<Tether>>,
    pub fitted: bool,
}

impl Default for Rare {
    fn default() -> Rare {
        Rare {
            bars: Bars::Auto,
            contained: [false; 2],
            snap: None,
            snap_align: [None; 2],
            snap_stop: false,
            snap_padding: [Lp::ZERO; 4],
            snap_margin: [0.0; 4],
            tether: None,
            fitted: false,
        }
    }
}

/// Several columns: how many at most, how wide at least, and the line between
/// them with its width, style and colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Columns {
    pub count: Option<u16>,
    pub width: Option<f32>,
    pub rule: (f32, BorderStyle, Option<Color>),
    /// One column is filled after the other, not all alike.
    pub fills: bool,
}

impl Default for Columns {
    fn default() -> Columns {
        Columns { count: None, width: None, rule: (0.0, BorderStyle::None, None), fills: false }
    }
}

/// A line around a box that takes no room.
#[derive(Clone, Debug, PartialEq)]
pub struct Outline {
    pub width: f32,
    pub style: BorderStyle,
    /// The way the browser shows what has the focus.
    pub is_auto: bool,
    pub color: Option<Color>,
    pub offset: f32,
}

impl Default for Outline {
    fn default() -> Outline {
        Outline { width: 3.0, style: BorderStyle::None, is_auto: false, color: None, offset: 0.0 }
    }
}

impl Outline {
    /// How far it reaches out of the box.
    pub fn reach(&self) -> f32 {
        if self.style == BorderStyle::None { 0.0 } else { (self.offset + self.width.max(3.0)).max(0.0) }
    }
}

/// All computed values of one element. Identical siblings share one instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ComputedStyle {
    // Inherited.
    pub color: Color,
    pub font_family: Arc<str>,
    pub font_size: f32,
    /// The size derives from the browser default, not from an author length.
    pub default_size: bool,
    /// How large everything is painted, with what is around.
    pub zoom: f32,
    pub font_weight: u16,
    /// In percent of the ordinary width.
    pub font_width: f32,
    pub font_axes: Axes,
    pub italic: bool,
    pub line_height: LineHeight,
    pub letter_spacing: f32,
    /// Text runs from right to left.
    pub rtl: bool,
    pub text_align: TextAlign,
    pub text_indent: Lp,
    pub text_transform: TextTransform,
    pub white_space: WhiteSpace,
    pub break_word: bool,
    /// Lines of about equal length (`text-wrap: balance`).
    pub balance: bool,
    /// What few elements say, inherited or not.
    pub words: Words,
    pub list_style: ListStyle,
    /// The mark is a part of the first line.
    pub list_inside: bool,
    /// Sizes may change bit by bit to `auto`.
    pub mixes_auto: bool,
    /// Colours of the thumb and the groove of scroll bars.
    pub bar_colors: Option<(Color, Color)>,
    pub hidden: bool,
    /// The mouse goes through to what is below.
    pub untouchable: bool,
    /// Its text cannot be selected.
    pub unselectable: bool,
    pub border_collapse: bool,
    /// Sideways, and up and down.
    pub border_spacing: [f32; 2],
    pub text_shadows: Option<Arc<[Shadow]>>,
    pub pointer: Pointer,
    /// What letters have instead of `color`.
    pub letters: Option<Color>,
    /// What controls have instead of blue.
    pub accent: Option<Color>,
    /// Colours of the lines drawn by this element and its ancestors.
    pub underline_color: Option<Color>,
    pub overline_color: Option<Color>,
    pub strike_color: Option<Color>,
    /// How those lines look, and how thick they are.
    pub lines: (LineStyle, Option<f32>),
    pub underline_offset: Option<f32>,
    vars: Arc<Vars>,
    /// SVG properties, including inherited ones.
    pub svg: Option<Arc<crate::svg::Props>>,

    // Reset on every element.
    /// It has taken over something that is not inherited by itself.
    asks_parent: bool,
    pub display: Display,
    /// It would lie among text if it had not been taken out of the flow.
    pub in_line: bool,
    pub bidi: Bidi,
    pub position: Position,
    pub border_box: bool,
    /// As written, sideways and up and down.
    pub overflow: [Overflow; 2],
    /// What is outside of the box cannot be seen.
    pub clip: bool,
    /// Scripts may scroll the contents, and what is sticky sticks to it.
    pub moves: bool,
    /// Lines that are too long end in "…".
    pub ellipsis: bool,
    pub line_clamp: Option<u16>,
    /// The user may scroll the clipped content.
    pub scroll: bool,
    pub shadows: Option<Arc<[Shadow]>>,
    pub outline: Option<Arc<Outline>>,
    /// A picture instead of the border.
    pub frame: Option<Arc<BorderImage>>,
    pub rare: Option<Arc<Rare>>,
    pub filter: Option<Arc<[Filter]>>,
    pub transform: Option<Arc<Transform>>,
    pub motion: Option<Arc<Motion>>,
    pub clip_path: Option<Arc<Clip>>,
    /// What text flows around, instead of the box of a float.
    pub shape: Option<Arc<Clip>>,
    /// Rules may ask for its width, and for its height if this is true.
    pub container: Option<bool>,
    /// It scrolls slowly when a script asks for it.
    pub glides: bool,
    /// Only with a number or a width of columns.
    pub columns: Option<Arc<Columns>>,
    pub spans_columns: bool,
    pub starts_column: bool,
    /// It must not be divided between columns.
    pub unbroken: bool,
    /// The distance between columns was given.
    pub has_gap: bool,
    /// A control without its usual look.
    pub plain: bool,
    pub container_names: Option<Arc<[Box<str>]>>,
    /// The background shows only through the text.
    pub clip_text: bool,
    pub hide_content: bool,
    pub opacity: f32,
    pub z_index: Option<i32>,
    /// For each of a few properties whether it makes a stacking context, and
    /// whether it contains what is positioned.
    pub contexts: u16,
    pub blend: Blend,
    /// What is done to what lies below of it.
    pub backdrop: Option<Arc<[Filter]>>,
    /// Where the stacking context of a box that is not positioned lies.
    pub layer: Option<i32>,
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    pub max_width: Size,
    pub max_height: Size,
    pub aspect_ratio: Option<Ratio>,
    pub margin: [Size; 4],
    pub padding: [Lp; 4],
    pub inset: [Size; 4],
    pub border_width: [f32; 4],
    pub border_style: [BorderStyle; 4],
    pub border_color: [Option<Color>; 4],
    pub radius: [Lp; 4],
    /// `None` is `currentcolor`.
    pub background: Option<Color>,
    pub layers: Option<Arc<Layers>>,
    pub mask: Option<Arc<Layers>>,
    pub object_fit: ObjectFit,
    pub object_position: (Lp, Lp),
    /// SVG properties set on this very element.
    pub svg_own: Option<Arc<crate::svg::Props>>,
    pub underline: bool,
    pub overline: bool,
    pub line_through: bool,
    /// What this element says about its own lines.
    pub line_color: Option<Color>,
    pub line_look: LineStyle,
    pub line_width: Option<f32>,
    pub vertical_align: VerticalAlign,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Size,
    pub order: i32,
    pub float: Float,
    pub clear: Clear,
    pub grid: Option<Arc<Grid>>,
    /// Column start, column end, row start, row end.
    pub grid_place: Option<Arc<[Line; 4]>>,
    pub justify_items: Align,
    pub justify_self: Align,
    pub justify_content: Align,
    pub align_items: Align,
    pub align_self: Align,
    pub align_content: Align,
    pub row_gap: Lp,
    pub column_gap: Lp,
    pub content: Option<Arc<[ContentPart]>>,
    pub counter_reset: Option<CounterList>,
    pub counter_increment: Option<CounterList>,
    pub counter_set: Option<CounterList>,
}

impl ComputedStyle {
    pub fn initial() -> &'static Arc<ComputedStyle> {
        static INITIAL: OnceLock<Arc<ComputedStyle>> = OnceLock::new();
        INITIAL.get_or_init(|| {
            Arc::new(ComputedStyle {
                color: Color::BLACK,
                font_family: "serif".into(),
                font_size: 16.0,
                default_size: true,
                zoom: 1.0,
                font_weight: 400,
                font_width: 100.0,
                font_axes: Axes::default(),
                italic: false,
                line_height: LineHeight::Normal,
                letter_spacing: 0.0,
                rtl: false,
                text_align: TextAlign::Start,
                text_indent: Lp::ZERO,
                text_transform: TextTransform::None,
                white_space: WhiteSpace::Normal,
                break_word: false,
                balance: false,
                words: Words::default(),
                list_style: ListStyle::Disc,
                list_inside: false,
                mixes_auto: false,
                bar_colors: None,
                hidden: false,
                untouchable: false,
                unselectable: false,
                border_collapse: false,
                border_spacing: [0.0; 2],
                text_shadows: None,
                pointer: "auto",
                accent: None,
                letters: None,
                underline_color: None,
                overline_color: None,
                strike_color: None,
                lines: (LineStyle::Solid, None),
                underline_offset: None,
                vars: Arc::default(),
                svg: None,
                display: Display::Inline,
                asks_parent: false,
                in_line: false,
                bidi: Bidi::Normal,
                position: Position::Static,
                border_box: false,
                overflow: [Overflow::Visible; 2],
                clip: false,
                moves: false,
                ellipsis: false,
                line_clamp: None,
                scroll: false,
                shadows: None,
                outline: None,
                frame: None,
                rare: None,
                filter: None,
                transform: None,
                motion: None,
                clip_path: None,
                shape: None,
                container: None,
                glides: false,
                plain: false,
                columns: None,
                spans_columns: false,
                starts_column: false,
                unbroken: false,
                has_gap: false,
                container_names: None,
                clip_text: false,
                hide_content: false,
                opacity: 1.0,
                z_index: None,
                contexts: 0,
                blend: Blend::Normal,
                backdrop: None,
                layer: None,
                width: Size::Auto,
                height: Size::Auto,
                min_width: Size::Auto,
                min_height: Size::Auto,
                max_width: Size::Auto,
                max_height: Size::Auto,
                aspect_ratio: None,
                margin: [const { Size::Len(Lp::ZERO) }; 4],
                padding: [Lp::ZERO; 4],
                inset: [const { Size::Auto }; 4],
                border_width: [3.0; 4],
                border_style: [BorderStyle::None; 4],
                border_color: [None; 4],
                radius: [Lp::ZERO; 4],
                background: Some(Color::TRANSPARENT),
                layers: None,
                mask: None,
                object_fit: ObjectFit::Fill,
                object_position: (Lp::Linear { px: 0.0, pct: 50.0 }, Lp::Linear { px: 0.0, pct: 50.0 }),
                svg_own: None,
                underline: false,
                overline: false,
                line_through: false,
                line_color: None,
                line_look: LineStyle::Solid,
                line_width: None,
                vertical_align: VerticalAlign::Baseline,
                flex_direction: FlexDirection::Row,
                flex_wrap: FlexWrap::NoWrap,
                flex_grow: 0.0,
                flex_shrink: 1.0,
                flex_basis: Size::Auto,
                order: 0,
                float: Float::None,
                clear: Clear::None,
                grid: None,
                grid_place: None,
                justify_items: Align::Normal,
                justify_self: Align::Auto,
                justify_content: Align::Normal,
                align_items: Align::Normal,
                align_self: Align::Auto,
                align_content: Align::Normal,
                row_gap: Lp::ZERO,
                column_gap: Lp::ZERO,
                content: None,
                counter_reset: None,
                counter_increment: None,
                counter_set: None,
            })
        })
    }

    /// Inherited values from `self`, initial values for the rest.
    pub fn child(&self) -> ComputedStyle {
        ComputedStyle {
            color: self.color,
            font_family: self.font_family.clone(),
            font_size: self.font_size,
            default_size: self.default_size,
            zoom: self.zoom,
            font_weight: self.font_weight,
            font_width: self.font_width,
            font_axes: self.font_axes.clone(),
            italic: self.italic,
            line_height: self.line_height.clone(),
            letter_spacing: self.letter_spacing,
            rtl: self.rtl,
            text_align: self.text_align,
            text_indent: self.text_indent.clone(),
            text_transform: self.text_transform,
            white_space: self.white_space,
            break_word: self.break_word,
            balance: self.balance,
            words: self.words.for_child(),
            list_style: self.list_style,
            list_inside: self.list_inside,
            mixes_auto: self.mixes_auto,
            bar_colors: self.bar_colors,
            hidden: self.hidden,
            untouchable: self.untouchable,
            unselectable: self.unselectable,
            border_collapse: self.border_collapse,
            border_spacing: self.border_spacing,
            text_shadows: self.text_shadows.clone(),
            pointer: self.pointer,
            accent: self.accent,
            letters: self.letters,
            underline_color: self.underline_color,
            overline_color: self.overline_color,
            strike_color: self.strike_color,
            lines: self.lines,
            underline_offset: self.underline_offset,
            vars: self.vars.clone(),
            svg: self.svg.clone(),
            ..ComputedStyle::clone(Self::initial())
        }
    }

    /// Whether nothing changes for children that only take over what is
    /// inherited.
    /// Whether a box looks different at most, but has the same size and place
    /// and the same role for others.
    pub fn tether(&self) -> Option<&Tether> {
        self.rare.as_ref()?.tether.as_deref()
    }

    pub fn is_placed_like(&self, o: &ComputedStyle) -> bool {
        let role = |s: &ComputedStyle| (s.transform.is_some(), s.filter.is_some(), s.opacity < 1.0);
        let layers = match (&self.layers, &o.layers) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a.is_shifted(b),
            (a, b) => a.is_some() == b.is_some(),
        };
        let alike = || ComputedStyle {
            opacity: o.opacity,
            transform: o.transform.clone(),
            filter: o.filter.clone(),
            shadows: o.shadows.clone(),
            background: o.background,
            border_color: o.border_color,
            layers: o.layers.clone(),
            ..self.clone()
        };
        role(self) == role(o) && layers && alike() == *o
    }

    fn passes_on_the_same(&self, o: &ComputedStyle) -> bool {
        let is_shown = |s: &ComputedStyle| s.display != Display::None;
        is_shown(self) && is_shown(o) && self.child() == o.child()
    }

    /// How this text looks in the first line of a block. That has a style of its
    /// own, which goes for everything that has not said something else.
    pub fn in_first_line(self: &Arc<Self>, line: &ComputedStyle, block: &ComputedStyle) -> Arc<ComputedStyle> {
        const THERE: [&str; 13] = [
            "color",
            "font-family",
            "font-size",
            "font-weight",
            "font-stretch",
            "font-variation-settings",
            "font-style",
            "font-variant-caps",
            "line-height",
            "letter-spacing",
            "word-spacing",
            "text-transform",
            "text-shadow",
        ];
        let mut new = ComputedStyle::clone(self);
        for name in THERE {
            let mut same = ComputedStyle::clone(self);
            same.copy_from(name, Wide::Inherit, block);
            if same == **self {
                new.copy_from(name, Wide::Inherit, line);
            }
        }
        // What is drawn along the line goes for everything in it.
        new.underline_color = new.underline_color.or(line.underline_color);
        new.overline_color = new.overline_color.or(line.overline_color);
        new.strike_color = new.strike_color.or(line.strike_color);
        Arc::new(new)
    }

    pub fn copy_from(&mut self, name: &str, wide: Wide, parent: &ComputedStyle) {
        let inherited = matches!(
            name,
            "color"
                | "font-family"
                | "font-size"
                | "font-weight"
                | "font-stretch"
                | "font-variation-settings"
                | "font-style"
                | "line-height"
                | "letter-spacing"
                | "text-align"
                | "text-indent"
                | "text-transform"
                | "white-space"
                | "text-wrap"
                | "overflow-wrap"
                | "list-style-type"
                | "list-style-position"
                | "interpolate-size"
                | "scrollbar-color"
                | "visibility"
                | "pointer-events"
                | "user-select"
                | "-webkit-user-select"
                | "border-collapse"
                | "border-spacing"
                | "text-shadow"
                | "cursor"
                | "direction"
                | "accent-color"
                | "-webkit-text-fill-color"
                | "text-underline-offset"
        );
        self.asks_parent |= !inherited && matches!(wide, Wide::Inherit);
        let src: &ComputedStyle = match wide {
            Wide::Inherit => parent,
            Wide::Unset | Wide::Revert if inherited => parent,
            _ => Self::initial(),
        };
        self.take_from(name, src);
    }

    /// Takes over what one property says.
    fn take_from(&mut self, name: &str, src: &ComputedStyle) {
        macro_rules! copy {
            ($($field:ident),+) => {{ $(self.$field = src.$field.clone();)+ }};
        }
        let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|s| *s == n);
        match name {
            "color" => copy!(color),
            "font-family" => copy!(font_family),
            "font-size" => copy!(font_size, default_size),
            "font-weight" => copy!(font_weight),
            "font-stretch" | "font-width" => copy!(font_width),
            "font-variation-settings" => copy!(font_axes),
            "font-style" => copy!(italic),
            "line-height" => copy!(line_height),
            "letter-spacing" => copy!(letter_spacing),
            "direction" => copy!(rtl),
            "text-align" => copy!(text_align),
            "text-indent" => copy!(text_indent),
            "text-transform" => copy!(text_transform),
            "white-space" => copy!(white_space),
            "text-wrap" => copy!(balance),
            "overflow-wrap" => copy!(break_word),
            "list-style-type" => {
                copy!(list_style);
                let name = src.words.get(Word::ListName).to_string();
                self.words.set(Word::ListName, &name);
            }
            n if n.starts_with("animation") || n.starts_with("transition") => {
                if self.motion.is_some() || src.motion.is_some() {
                    let mut m = self.motion.as_deref().cloned().unwrap_or_default();
                    m.copy_from(n, src.motion.as_deref().unwrap_or(&Motion::default()));
                    self.motion = Some(m).filter(|m| *m != Motion::default()).map(Arc::new);
                }
            }
            "counter-reset" => copy!(counter_reset),
            "counter-increment" => copy!(counter_increment),
            "counter-set" => copy!(counter_set),
            "list-style-position" => copy!(list_inside),
            "interpolate-size" => copy!(mixes_auto),
            "scrollbar-color" => copy!(bar_colors),
            "border-image" => copy!(frame),
            // Nobody takes over only some of these.
            "scrollbar-width"
            | "scroll-snap-type"
            | "scroll-snap-align"
            | "overscroll-behavior"
            | "anchor-name"
            | "field-sizing" => {
                copy!(rare)
            }
            "visibility" => copy!(hidden),
            "pointer-events" => copy!(untouchable),
            "appearance" | "-webkit-appearance" => copy!(plain),
            "accent-color" => copy!(accent),
            "-webkit-text-fill-color" => copy!(letters),
            "columns" | "column-count" | "column-width" | "column-rule" | "column-fill" => copy!(columns),
            "column-span" => copy!(spans_columns),
            "break-before" => copy!(starts_column),
            "break-inside" => copy!(unbroken),
            "user-select" | "-webkit-user-select" => copy!(unselectable),
            "border-collapse" => copy!(border_collapse),
            "border-spacing" => copy!(border_spacing),
            "display" => copy!(display),
            "position" => copy!(position),
            "box-sizing" => copy!(border_box),
            "overflow-x" => {
                self.overflow[0] = src.overflow[0];
                self.settle_overflow();
            }
            "overflow-y" => {
                self.overflow[1] = src.overflow[1];
                self.settle_overflow();
            }
            "box-shadow" => copy!(shadows),
            "text-shadow" => copy!(text_shadows),
            "cursor" => copy!(pointer),
            "outline" => copy!(outline),
            "filter" => copy!(filter),
            "transform" => copy!(transform),
            "clip-path" => copy!(clip_path),
            "shape-outside" => copy!(shape),
            "container-type" => copy!(container),
            "scroll-behavior" => copy!(glides),
            "container-name" => copy!(container_names),
            "opacity" => copy!(opacity),
            "z-index" => copy!(z_index),
            "isolation" => copy!(contexts),
            "will-change" | "contain" | "perspective" | "transform-style" => {
                copy!(contexts);
                if let Some(w) = crate::css::words::find(name) {
                    let v = src.words.get(w).to_string();
                    self.words.set(w, &v);
                }
            }
            "mix-blend-mode" => copy!(contexts, blend),
            "backdrop-filter" => copy!(contexts, backdrop),
            "width" => copy!(width),
            "height" => copy!(height),
            "min-width" => copy!(min_width),
            "min-height" => copy!(min_height),
            "max-width" => copy!(max_width),
            "max-height" => copy!(max_height),
            "aspect-ratio" => copy!(aspect_ratio),
            "border-width" => copy!(border_width),
            "border-style" => copy!(border_style),
            "border-color" => copy!(border_color),
            "border-radius" => copy!(radius),
            "background-color" => copy!(background),
            "background-image" => copy!(layers),
            "mask-image" => copy!(mask),
            "object-fit" => copy!(object_fit),
            "text-decoration-line" => copy!(underline, overline, line_through),
            "text-decoration-color" => copy!(line_color),
            "text-decoration-style" => copy!(line_look),
            "text-decoration-thickness" => copy!(line_width),
            "text-underline-offset" => copy!(underline_offset),
            "vertical-align" => copy!(vertical_align),
            "flex-direction" => copy!(flex_direction),
            "flex-wrap" => copy!(flex_wrap),
            "flex-grow" => copy!(flex_grow),
            "flex-shrink" => copy!(flex_shrink),
            "flex-basis" => copy!(flex_basis),
            "order" => copy!(order),
            "float" => copy!(float),
            "clear" => copy!(clear),
            "grid-template" => copy!(grid),
            "grid-area" => copy!(grid_place),
            "justify-items" => copy!(justify_items),
            "justify-self" => copy!(justify_self),
            "justify-content" => copy!(justify_content),
            "align-items" => copy!(align_items),
            "align-self" => copy!(align_self),
            "align-content" => copy!(align_content),
            "row-gap" => copy!(row_gap),
            "column-gap" => copy!(column_gap),
            "content" => copy!(content),
            _ => {
                if let Some(w) = crate::css::words::find(name) {
                    let value = src.words.get(w).to_string();
                    self.words.set(w, &value);
                } else if let Some((i, what)) = name.strip_prefix("border-").and_then(|n| n.split_once('-'))
                    && let Some(i) = side(i)
                {
                    match what {
                        "width" => self.border_width[i] = src.border_width[i],
                        "style" => self.border_style[i] = src.border_style[i],
                        "color" => self.border_color[i] = src.border_color[i],
                        what => {
                            let corner = match (i, what) {
                                (0, "left-radius") => 0,
                                (0, _) => 1,
                                (_, "right-radius") => 2,
                                _ => 3,
                            };
                            self.radius[corner] = src.radius[corner].clone();
                        }
                    }
                } else if let Some(i) = name.strip_prefix("margin-").and_then(side) {
                    self.margin[i] = src.margin[i].clone();
                } else if let Some(i) = name.strip_prefix("padding-").and_then(side) {
                    self.padding[i] = src.padding[i].clone();
                } else if let Some(i) = side(name) {
                    self.inset[i] = src.inset[i].clone();
                }
            }
        }
    }

    /// Computed `overflow-x` and `overflow-y`: next to one that makes a scroll
    /// container the others do so as well.
    pub fn used_overflow(&self) -> [Overflow; 2] {
        use Overflow::{Auto, Clip, Visible};
        if self.overflow.iter().all(|o| matches!(o, Visible | Clip)) {
            return self.overflow;
        }
        self.overflow.map(|o| if o == Visible { Auto } else { o })
    }

    /// Whether its contents are a world of their own, as for the parts of
    /// controls, which only have `clip`.
    pub fn is_scroll_box(&self) -> bool {
        self.moves || self.clip && self.overflow == [Overflow::Visible; 2]
    }

    pub fn settle_overflow(&mut self) {
        use Overflow::{Auto, Clip, Scroll, Visible};
        let used = self.used_overflow();
        self.clip = used != [Visible; 2];
        self.moves = !used.iter().all(|o| matches!(o, Visible | Clip));
        self.scroll = used.iter().any(|o| matches!(o, Auto | Scroll));
    }

    /// The window does what the page or its body says about it.
    fn leave_overflow_to_window(&mut self) {
        (self.clip, self.moves, self.scroll) = (false, false, false);
    }

    /// Used border widths: zero without a style, whole pixels otherwise.
    pub fn borders(&self) -> [f32; 4] {
        std::array::from_fn(|i| match self.border_style[i] {
            BorderStyle::None => 0.0,
            _ if self.border_width[i] <= 0.0 => 0.0,
            _ => self.border_width[i].floor().max(1.0),
        })
    }

    /// `var()` references replaced by this element's values.
    pub fn resolve_vars(&self, value: &str) -> Option<String> {
        substitute(value, &self.vars, 0)
    }

    /// Value of a custom property.
    pub fn variable(&self, name: &str) -> Option<&str> {
        self.vars.get(name).map(|v| &**v)
    }

    /// The generic family alone; any fallback list turns the special size off.
    /// How wide a zero is, for lengths that count in letters. The font itself
    /// may not be there yet, so this goes by its name.
    fn zero_width(&self) -> f32 {
        let first = self.font_family.split(',').next().unwrap_or_default().trim().to_ascii_lowercase();
        let has = |l: &[&str]| l.iter().any(|n| first.contains(n));
        match () {
            () if has(&["consolas"]) => 0.55,
            () if has(&["mono", "courier", "menlo", "code", "monaco"]) => 0.6,
            () if has(&["times", "garamond"]) || first == "serif" => 0.5,
            () if has(&["inter", "verdana", "georgia"]) => 0.63,
            () => 0.556,
        }
    }

    pub fn is_monospace(&self) -> bool {
        &*self.font_family == "monospace"
    }

    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }

    /// Whether an element among text needs a box that holds all it contains.
    pub fn is_lifted(&self) -> bool {
        self.is_positioned()
            || self.layer.is_some()
            || self.opacity < 1.0
            || self.filter.is_some()
            || self.clip_path.is_some()
            || self.mask.as_ref().is_some_and(|m| m.has_image())
    }

    /// Without what does not apply to inline elements.
    pub fn in_text(&self) -> ComputedStyle {
        ComputedStyle { transform: None, clip: false, scroll: false, moves: false, ..self.clone() }
    }

    /// For the box that an inline element becomes around blocks.
    pub fn around_blocks(&self) -> ComputedStyle {
        ComputedStyle {
            display: Display::Block,
            position: self.position,
            inset: self.inset.clone(),
            z_index: self.z_index,
            layer: self.layer,
            contexts: self.contexts,
            opacity: self.opacity,
            blend: self.blend,
            filter: self.filter.clone(),
            backdrop: self.backdrop.clone(),
            clip_path: self.clip_path.clone(),
            mask: self.mask.clone(),
            ..self.child()
        }
    }

    /// Whether absolutely positioned descendants refer to this box.
    pub fn contains_absolute(&self) -> bool {
        self.is_positioned() || self.contains_fixed()
    }
    pub fn contains_fixed(&self) -> bool {
        self.transform.is_some() || self.filter.is_some() || self.contexts & 0b1010_1010_1010_1010 != 0
    }

    /// The width and height that count instead of those of the contents:
    /// `contain: size`.
    pub fn own_size(&self) -> [Option<f32>; 2] {
        let how = self.words.get(Word::Contain);
        if how == "none" {
            return [None; 2];
        }
        let has = |k: &str| how.split(' ').any(|w| w == k);
        let whole = has("size") || has("strict");
        let of = |w: Word| Some(self.words.px(w));
        [of(Word::ContainWidth).filter(|_| whole || has("inline-size")), of(Word::ContainHeight).filter(|_| whole)]
    }

    /// Whether the user may change its size.
    pub fn has_grip(&self) -> bool {
        self.clip && !self.hidden && self.words.get(Word::Resize) != "none"
    }

    /// The order among overlapping boxes.
    pub fn z(&self) -> i32 {
        (if self.is_positioned() { self.z_index } else { self.layer }).unwrap_or(0)
    }

    /// How a box of this size is moved, relative to its own corner.
    pub fn matrix(&self, w: f32, h: f32) -> Option<Matrix> {
        self.transform.as_ref()?.matrix(w, h)
    }

    /// Whether what is in it does not lie flat on it.
    pub fn is_deep(&self) -> bool {
        self.words.get(Word::TransformStyle) == "preserve-3d"
            && self.overflow == [Overflow::Visible; 2]
            && self.opacity >= 1.0
            && self.filter.is_none()
            && self.clip_path.is_none()
            && self.mask.is_none()
            && self.blend == Blend::Normal
    }

    /// How far shadows and blurs reach out of the box.
    pub fn glow(&self) -> f32 {
        let shadows = self.shadows.iter().flat_map(|s| s.iter()).filter(|s| !s.inset).map(shadow_reach);
        let texts = self.text_shadows.iter().flat_map(|s| s.iter()).map(shadow_reach);
        let line = self.outline.as_ref().map_or(0.0, |o| o.reach());
        // Beyond this nothing is visible, but layers would need the room.
        (shadows.chain(texts).fold(line, f32::max) + self.filter_reach()).min(2000.0)
    }

    /// How far filters carry pixels.
    pub fn filter_reach(&self) -> f32 {
        let filters = self.filter.iter().flat_map(|f| f.iter()).map(|f| match f {
            Filter::Blur(s) => s * 3.0,
            Filter::DropShadow(s) => shadow_reach(s),
            _ => 0.0,
        });
        filters.sum::<f32>().min(2000.0)
    }

    pub fn is_out_of_flow(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    pub fn background_color(&self) -> Color {
        self.background.unwrap_or(self.color)
    }
}

fn shadow_reach(s: &Shadow) -> f32 {
    s.x.abs().max(s.y.abs()) + s.blur * 1.5 + s.spread.max(0.0)
}

/// Styles of a document for one viewport size.
#[derive(Clone, Debug, Default)]
pub struct StyleTree {
    /// By node index. `None` for text and for everything inside `display: none`.
    styles: Vec<Option<Arc<ComputedStyle>>>,
    pseudo: HashMap<(NodeId, Pseudo), Arc<ComputedStyle>>,
    /// Those of them that there are at all, see `Pseudo::bit`.
    kinds: u32,
    /// Text of the pseudo-elements, with counters filled in.
    generated: HashMap<(NodeId, Pseudo), Arc<str>>,
    /// Number of distinct style objects.
    pub unique: usize,
    /// The tree as shown, which the layout follows.
    pub flat: Flat,
    /// Some values depend on everything before them.
    has_counters: bool,
    /// Ways of writing numbers that the page has made up.
    pub numbers: Arc<Custom>,
    known: Known,
}

/// What is worth keeping for the next change: scripts ask for sizes all the
/// time while they build a page.
#[derive(Clone, Debug, Default)]
struct Known {
    /// The sheets of the document, the size of the window and that of the text
    /// at the top. All of it holds only as long as these stay.
    of: Option<(Vec<Arc<Stylesheet>>, Viewport, f32)>,
    /// Every sheet once, however many trees use it, and its number.
    sheets: Vec<Arc<Stylesheet>>,
    numbers: HashMap<usize, u32>,
    /// Elements with the same parent style and rules share their style.
    shared: HashMap<Same, Shared>,
    /// What is left for the children of elements with properties that they do
    /// not inherit.
    without_private: HashMap<usize, [Arc<Vars>; 2]>,
    /// Initial values of custom properties, and what the outermost element
    /// inherits from.
    base: Option<(Arc<Vars>, Arc<ComputedStyle>)>,
    /// How many shared styles it takes to look which of them are in use.
    enough: usize,
}

/// The parent style by its address, and the rules.
type Same = (usize, Box<[Match]>);

/// The style, and that of the parent, which so keeps its address.
#[derive(Clone, Debug)]
struct Shared(Arc<ComputedStyle>, #[allow(dead_code)] Arc<ComputedStyle>);

impl Known {
    /// Forgets what is not true any more, or not needed.
    fn refresh(&mut self, scopes: &Scopes, viewport: Viewport, rem: f32) {
        let holds = self.of.as_ref().is_some_and(|(l, v, r)| {
            *v == viewport
                && *r == rem
                && l.len() == scopes.document.len()
                && l.iter().zip(&scopes.document).all(|(a, b)| Arc::ptr_eq(a, b))
        });
        // Sheets that nobody uses any more should not stay for ever.
        if !holds || self.sheets.len() > 2 * (scopes.document.len() + scopes.shadows.len()) + 64 {
            *self = Known { of: Some((scopes.document.clone(), viewport, rem)), ..Known::default() };
        }
        if self.shared.len() > self.enough {
            self.shared.retain(|_, s| Arc::strong_count(&s.0) > 1);
            self.enough = self.shared.len() * 2 + 500;
        }
    }
}

impl ComputedStyle {
    fn uses_counters(&self) -> bool {
        let counts = |p: &ContentPart| matches!(p, ContentPart::Counter(..));
        self.counter_reset.is_some()
            || self.counter_increment.is_some()
            || self.counter_set.is_some()
            || self.content.as_ref().is_some_and(|c| c.iter().any(counts))
    }
}

/// All `@counter-style` rules of a page.
fn custom_numbers(scopes: &Scopes) -> Arc<Custom> {
    static NOTHING: OnceLock<Arc<Custom>> = OnceLock::new();
    let mut out = Custom::new();
    for (name, body) in scopes.document.iter().flat_map(|s| &s.numbers) {
        if let Some(n) = numbers::parse(name, body, &out) {
            out.insert(name.clone(), Arc::new(n));
        }
    }
    if out.is_empty() { NOTHING.get_or_init(Arc::default).clone() } else { Arc::new(out) }
}

impl StyleTree {
    fn opens_quote(&self, id: NodeId) -> bool {
        let opens = |p: &ContentPart| matches!(p, ContentPart::Quote(true, _));
        let before = self.pseudo.get(&(id, Pseudo::Before));
        before.and_then(|s| s.content.as_ref()).is_some_and(|c| c.iter().any(opens))
    }

    /// How many quotations an element is in.
    fn quotes_around(&self, doc: &Document, id: NodeId) -> usize {
        std::iter::successors(self.flat.parent(doc, id), |n| self.flat.parent(doc, *n))
            .filter(|n| self.opens_quote(*n))
            .count()
    }

    /// What stands in front of item number `n`: a text of its own, or the
    /// number with what belongs to it.
    pub fn mark(&self, s: &ComputedStyle, n: i32) -> String {
        let name = s.words.get(Word::ListName);
        unquoted(name).unwrap_or_else(|| {
            let (before, text, after) = numbers::format(&self.numbers, name, n);
            // Letters that run the other way must not take the rest with them.
            let mark = if crate::bidi::has_rtl(&text) { "\u{200E}" } else { "" };
            format!("{before}{mark}{text}{mark}{after}")
        })
    }

    /// For tests: both have to say the same.
    pub fn compare(&self, whole: &StyleTree, doc: &Document) {
        let name = |n: NodeId| format!("{n:?} {:?} {:?}", doc.tag(n), doc.attrs(n).collect::<Vec<_>>());
        for n in (0..doc.len() as u32).map(NodeId).filter(|n| !doc.is_free(*n)) {
            if self.get(n) != whole.get(n) {
                let (a, b) = (format!("{:?}", self.get(n)), format!("{:?}", whole.get(n)));
                let at = a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count().saturating_sub(40);
                let part = |s: &str| s.chars().skip(at).take(90).collect::<String>();
                panic!("style of {}: {:?} should be {:?}", name(n), part(&a), part(&b));
            }
            assert_eq!(self.flat.slot_of(n), whole.flat.slot_of(n), "slot of {}", name(n));
            for p in parts(doc, n) {
                let p = *p;
                assert!(self.pseudo(n, p) == whole.pseudo(n, p), "{p:?} of {}", name(n));
                assert_eq!(self.generated(n, p), whole.generated(n, p), "text at {}", name(n));
            }
        }
    }

    /// Goes on with what is animated, where `moved` has only seen time pass.
    /// Returns what is different, or `None` if that takes more than exchanging
    /// a few styles.
    pub fn advance(&self, doc: &Document, animator: &mut Animator, moved: &[motion::Key]) -> Option<Vec<Change>> {
        let mut out = Vec::new();
        for key @ (id, part) in moved {
            let old = match part {
                Some(p) => self.pseudo(*id, *p)?,
                None => self.get(*id)?,
            };
            let new = animator.again(*key)?;
            if **old == *new.style {
                continue;
            }
            let is_quiet = part.is_some()
                || (new.quiet || old.passes_on_the_same(&new.style))
                    && self.flat.children(doc, *id).all(|c| self.get(c).is_none_or(|s| !s.asks_parent));
            if !is_quiet || !old.is_placed_like(&new.style) {
                return None;
            }
            out.push(Change { key: *key, old: old.clone(), new: new.style });
        }
        Some(out)
    }

    /// Puts another style in the place of one that was there.
    pub fn exchange(&mut self, (id, part): motion::Key, new: Arc<ComputedStyle>) {
        match part {
            Some(p) => {
                self.kinds |= p.bit();
                self.pseudo.insert((id, p), new);
            }
            None => self.styles[id.0 as usize] = Some(new),
        }
    }

    /// Whether this is the style of the element or of what is generated in it.
    pub fn is_one_of(&self, id: NodeId, style: &Arc<ComputedStyle>) -> bool {
        let all = [self.get(id), self.pseudo(id, Pseudo::Before), self.pseudo(id, Pseudo::After)];
        all.into_iter().flatten().any(|s| Arc::ptr_eq(s, style))
    }

    fn clear(&mut self, doc: &Document, id: NodeId) {
        if let Some(s) = self.styles.get_mut(id.0 as usize)
            && s.take().is_some()
        {
            for p in parts(doc, id) {
                self.pseudo.remove(&(id, *p));
                self.generated.remove(&(id, *p));
            }
        }
    }

    /// Everything from here on is not shown.
    fn clear_all(&mut self, doc: &Document, flat: &Flat, id: NodeId) {
        let mut open = vec![id];
        while let Some(n) = open.pop() {
            if self.get(n).is_some() {
                self.clear(doc, n);
                open.extend(flat.children(doc, n));
            }
        }
    }

    pub fn get(&self, id: NodeId) -> Option<&Arc<ComputedStyle>> {
        self.styles.get(id.0 as usize)?.as_ref()
    }
    pub fn pseudo(&self, id: NodeId, p: Pseudo) -> Option<&Arc<ComputedStyle>> {
        if self.kinds & p.bit() == 0 {
            return None;
        }
        self.pseudo.get(&(id, p))
    }
    pub fn generated(&self, id: NodeId, p: Pseudo) -> &str {
        self.generated.get(&(id, p)).map_or("", |s| s)
    }
    pub fn all_generated(&self) -> impl Iterator<Item = &str> {
        self.generated.values().map(|s| &**s)
    }
    /// Every style in use, with the element it belongs to.
    pub fn iter(&self) -> impl Iterator<Item = (NodeId, &Arc<ComputedStyle>)> {
        let own = self.styles.iter().enumerate().filter_map(|(i, s)| Some((NodeId(i as u32), s.as_ref()?)));
        own.chain(self.pseudo.iter().map(|((n, _), s)| (*n, s)))
    }

    pub fn memory(&self) -> usize {
        self.styles.capacity() * size_of::<Option<Arc<ComputedStyle>>>()
            + self.unique * (size_of::<ComputedStyle>() + 16)
    }
}

/// Number of the layer `look` in that sheet, the first of them.
const LOOK: u16 = 0;

/// The rules are the same for light and for dark pages, but not the colours.
fn user_agent_sheet(dark: bool) -> &'static Stylesheet {
    static SHEETS: [OnceLock<Stylesheet>; 2] = [const { OnceLock::new() }; 2];
    SHEETS[usize::from(dark)]
        .get_or_init(|| Stylesheet::parse(&color::one_side(include_str!("css/html.css"), dark), None))
}

/// One matched rule. Field order is cascade order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Match {
    /// Rules from inside of the shadow tree of an element come first, then
    /// those around it, then those that reach in from further out.
    context: u8,
    layer: u16,
    specificity: u32,
    /// Place among the sheets of its tree.
    order: u32,
    sheet: u32,
    rule: u32,
}

/// Stylesheets of the document and of each shadow tree in it.
#[derive(Clone, Debug, Default)]
pub struct Scopes {
    pub document: Vec<Arc<Stylesheet>>,
    /// By the top of the tree.
    pub shadows: HashMap<NodeId, Vec<Arc<Stylesheet>>>,
}

type Found = (Option<Pseudo>, Rc<Matches>);

#[derive(Default)]
struct Matches {
    ua: Vec<Match>,
    author: Vec<Match>,
}

struct Cascade<'a> {
    doc: &'a Document,
    sheets: &'a [Arc<Stylesheet>],
    /// Numbers of the sheets by tree.
    own: &'a HashMap<NodeId, Vec<u32>>,
    flat: &'a Flat,
    /// Names around the children of the elements so far.
    around: HashMap<NodeId, Names>,
    /// The element that was looked at last, and its rules.
    found: (Option<NodeId>, Vec<Found>),
    /// All pseudo-elements that there are rules for.
    asked: u32,
    viewport: Viewport,
    state: &'a State,
    rem: f32,
    shared: RefCell<HashMap<Same, Shared>>,
    unique: usize,
    /// Custom properties that children do not inherit.
    private: HashSet<&'a str>,
    /// What is left for the children of elements with these.
    without_private: RefCell<HashMap<usize, [Arc<Vars>; 2]>>,
    defaults: Arc<Vars>,
}

/// The sheets of a document, each with a number.
struct Sheets {
    own: HashMap<NodeId, Vec<u32>>,
    known: Known,
}

impl Sheets {
    fn new(scopes: &Scopes, mut known: Known) -> Sheets {
        let mut own: HashMap<NodeId, Vec<u32>> = HashMap::default();
        let trees = scopes.shadows.iter().map(|(root, l)| (*root, l));
        for (root, list) in std::iter::once((Document::ROOT, &scopes.document)).chain(trees) {
            let mut number = |s: &Arc<Stylesheet>| {
                *known.numbers.entry(Arc::as_ptr(s) as usize).or_insert_with(|| {
                    known.sheets.push(s.clone());
                    known.sheets.len() as u32 - 1
                })
            };
            own.insert(root, list.iter().map(&mut number).collect());
        }
        Sheets { own, known }
    }

    /// Also returns what the outermost element inherits from.
    fn cascade<'a>(
        &'a mut self,
        scopes: &'a Scopes,
        doc: &'a Document,
        flat: &'a Flat,
        viewport: Viewport,
        state: &'a State,
    ) -> (Cascade<'a>, Arc<ComputedStyle>) {
        let registered = || scopes.document.iter().flat_map(|s| &s.registered);
        let private = registered().filter(|r| !r.inherits).map(|r| &*r.name).collect();
        let known = &mut self.known;
        let (defaults, root_parent) = known
            .base
            .get_or_insert_with(|| {
                // Initial values are what `var()` finds when nothing else is set.
                let own: HashMap<_, _> =
                    registered().filter_map(|r| Some((r.name.clone(), Some(r.initial.clone()?)))).collect();
                let vars = Arc::new(Vars::new(own, None));
                let top = if vars.own.is_empty() {
                    ComputedStyle::initial().clone()
                } else {
                    Arc::new(ComputedStyle { vars: vars.clone(), ..ComputedStyle::clone(ComputedStyle::initial()) })
                };
                (vars, top)
            })
            .clone();
        let asked = known.sheets.iter().fold(user_agent_sheet(false).parts, |a, s| a | s.parts);
        let c = Cascade {
            doc,
            shared: RefCell::new(std::mem::take(&mut known.shared)),
            without_private: RefCell::new(std::mem::take(&mut known.without_private)),
            sheets: &known.sheets,
            own: &self.own,
            flat,
            around: HashMap::default(),
            found: Default::default(),
            asked,
            viewport,
            state,
            rem: 16.0,
            unique: 0,
            private,
            defaults,
        };
        (c, root_parent)
    }
}

/// Elements whose style may be another one now.
#[derive(Debug, Default)]
pub struct Dirty {
    /// Everything.
    pub all: bool,
    /// The document has other sheets, which may concern few elements. Somebody
    /// has to find out which, see `reached_by_sheets`.
    pub sheets: bool,
    pub nodes: HashSet<NodeId>,
    /// With everything inside.
    pub trees: HashSet<NodeId>,
    /// Not in the document any more.
    pub gone: HashSet<NodeId>,
    /// Only time has passed for these.
    pub moving: HashSet<motion::Key>,
    /// Nodes came or went, or lie in other slots.
    pub moved: bool,
}

impl Dirty {
    pub fn is_clean(&self) -> bool {
        !self.all && self.nodes.is_empty() && self.trees.is_empty() && self.moving.is_empty() && self.gone.is_empty()
    }
}

pub fn compute(doc: &Document, sheets: &[Arc<Stylesheet>], viewport: Viewport, state: &State) -> StyleTree {
    let scopes = Scopes { document: sheets.to_vec(), ..Default::default() };
    compute_again(doc, &scopes, viewport, state, None, None).0
}

/// Like `compute`, but takes over what a change cannot have affected. Also
/// returns the elements that look different.
pub fn compute_again(
    doc: &Document,
    scopes: &Scopes,
    viewport: Viewport,
    state: &State,
    before: Option<(&StyleTree, &Dirty)>,
    mut animator: Option<&mut Animator>,
) -> (StyleTree, Vec<NodeId>) {
    let previous = before.map(|(t, _)| t);
    let before = before.filter(|(_, d)| !d.all);
    // Elements that only differ in ways their children do not see.
    let mut quiet: HashSet<NodeId> = HashSet::default();
    let mut changed = Vec::new();
    // Elements inside of a dirty tree.
    let mut forced: HashSet<NodeId> = HashSet::default();
    let flat = Flat::new(doc);
    let mut sheets = Sheets::new(scopes, Known::default());
    let (mut c, root_parent) = sheets.cascade(scopes, doc, &flat, viewport, state);
    let numbers = custom_numbers(scopes);
    let mut tree = StyleTree { styles: vec![None; doc.len()], numbers, ..Default::default() };
    let mut counters = Counters::default();
    for id in flat.walk(doc) {
        if !doc.is_element(id) {
            continue;
        }
        let above = flat.parent(doc, id);
        let parent = match above {
            Some(Document::ROOT) | None => root_parent.clone(),
            Some(p) => match tree.get(p) {
                Some(s) if s.display != Display::None => s.clone(),
                _ => continue,
            },
        };
        // Closed <details> only show their summary.
        if let Some(p) = doc.parent(id)
            && doc.tag(p) == Some("details")
            && doc.tag(id) != Some("summary")
            && c.pseudo(p, Pseudo::DetailsContent, &parent).is_some_and(|s| s.hide_content)
        {
            continue;
        }
        let is_root = doc.parent(id) == Some(Document::ROOT);
        let old = before.and_then(|(t, _)| t.get(id));
        let known = before.is_some_and(|(t, d)| {
            let up = above.unwrap_or(Document::ROOT);
            let is_forced = d.trees.contains(&id) || !forced.is_empty() && forced.contains(&up);
            if is_forced {
                forced.insert(id);
            }
            let same_parent = is_root
                || t.get(up).is_some_and(|p| Arc::ptr_eq(p, &parent))
                || quiet.contains(&up) && !t.get(id).is_some_and(|s| s.asks_parent);
            !is_forced && !d.nodes.contains(&id) && same_parent
        });
        // Rules may still say something new about the generated content.
        let is_checked = old.is_none() || !known;
        let moves = |p: Option<Pseudo>| before.is_some_and(|(_, d)| d.moving.contains(&(id, p)));
        let style = match (old.filter(|_| known), &mut animator) {
            (Some(s), None) => s.clone(),
            (Some(s), Some(a)) if moves(None) => match a.again((id, None)) {
                Some(s) => {
                    if s.quiet {
                        quiet.insert(id);
                    }
                    s.style
                }
                None => s.clone(),
            },
            (Some(s), _) => s.clone(),
            (None, _) => {
                let base = c.element(id, &parent, is_root);
                let before = previous.and_then(|t| t.get(id));
                let old = before.filter(|s| s.display != Display::None);
                let new = c.moved(&mut animator, (id, None), base, &parent, old);
                // Often nothing came of it. Then all that follows can stay.
                before.filter(|o| **o == new).cloned().unwrap_or(new)
            }
        };
        let is_same = old.is_some_and(|o| Arc::ptr_eq(o, &style));
        if before.is_some() && !is_same {
            changed.push(id);
        }
        if is_root {
            c.rem = style.font_size;
        }
        if style.display != Display::None {
            counters.visit(doc, &flat, id, above.unwrap_or(Document::ROOT), &style);
            for p in parts(doc, id).iter().copied() {
                let old = previous.and_then(|t| t.pseudo(id, p));
                let s = match before.filter(|_| is_same && !is_checked || quiet.contains(&id)) {
                    Some(_) if moves(Some(p)) => {
                        changed.push(id);
                        let new = animator.as_mut().and_then(|a| a.again((id, Some(p))));
                        new.map(|s| s.style).or_else(|| old.cloned())
                    }
                    Some(_) => old.cloned(),
                    None => {
                        let s = c.pseudo(id, p, &style).map(|s| c.moved(&mut animator, (id, Some(p)), s, &style, old));
                        if is_same && s.as_ref() == old { old.cloned() } else { s }
                    }
                };
                let both = s.as_ref().zip(old);
                if is_same && both.map_or(s.is_some() != old.is_some(), |(a, b)| !Arc::ptr_eq(a, b)) {
                    changed.push(id);
                }
                if let Some(s) = s {
                    counters.visit(doc, &flat, id, id, &s);
                    let text = counters.text(doc, id, &s, &tree);
                    if before.is_some_and(|(t, _)| is_same && t.generated(id, p) != text) {
                        changed.push(id);
                    }
                    tree.generated.insert((id, p), text.into());
                    tree.kinds |= p.bit();
                    tree.pseudo.insert((id, p), s);
                }
            }
        }
        if !is_same && doc.tag(id) != Some("details") && old.is_some_and(|o| o.passes_on_the_same(&style)) {
            quiet.insert(id);
        }
        tree.has_counters |= style.uses_counters();
        tree.styles[id.0 as usize] = Some(style);
    }
    tree.has_counters |= tree.pseudo.values().any(|s| s.uses_counters());
    if let Some(a) = animator {
        a.sweep(|(id, p)| match p {
            Some(p) => tree.pseudo(id, p).is_some(),
            None => tree.get(id).is_some_and(|s| s.display != Display::None),
        });
    }
    tree.unique = c.unique + before.map_or(0, |(t, _)| t.unique);
    let (shared, without_private, rem) = (c.shared.take(), c.without_private.take(), c.rem);
    tree.known = Known { shared, without_private, of: Some((scopes.document.clone(), viewport, rem)), ..sheets.known };
    tree.flat = flat;
    (tree, changed)
}

/// The elements that rules of sheets match which the document did not have
/// when `tree` was made, or has not any more. `None` if that is not enough to
/// know. Pages add small sheets all the time.
pub fn reached_by_sheets(
    tree: &StyleTree,
    doc: &Document,
    scopes: &Scopes,
    viewport: Viewport,
    state: &State,
) -> Option<Vec<NodeId>> {
    let (old, _, _) = tree.known.of.as_ref().filter(|k| k.1 == viewport)?;
    let holds = |l: &[Arc<Stylesheet>], s: &Arc<Stylesheet>| l.iter().any(|o| Arc::ptr_eq(o, s));
    let new = &scopes.document;
    let stay = |a: &[Arc<Stylesheet>], b: &[Arc<Stylesheet>]| -> Vec<usize> {
        a.iter().filter(|s| holds(b, s)).map(|s| Arc::as_ptr(s) as usize).collect()
    };
    // The others have to stay in the same order.
    if stay(old, new) != stay(new, old) {
        return None;
    }
    let changed: Vec<Arc<Stylesheet>> =
        old.iter().filter(|s| !holds(new, s)).chain(new.iter().filter(|s| !holds(old, s))).cloned().collect();
    if changed.iter().any(|s| !s.registered.is_empty()) {
        return None;
    }
    let few = Scopes { document: changed, ..Default::default() };
    let mut sheets = Sheets::new(&few, Known::default());
    let flat = if doc.has_shadows() { Flat::new(doc) } else { Flat::default() };
    let (mut c, _) = sheets.cascade(&few, doc, &flat, viewport, state);
    let has_keyframes = few.document.iter().any(|s| !s.keyframes.is_empty());
    let has_tries = few.document.iter().any(|s| !s.tries.is_empty());
    let moves = |s: Option<&Arc<ComputedStyle>>| s.is_some_and(|s| s.motion.is_some());
    let is_reached = |n: &NodeId| {
        has_tries && tree.get(*n).is_some_and(|s| s.tether().is_some_and(|t| !t.tries.is_empty()))
            || has_keyframes && (moves(tree.get(*n)) || parts(doc, *n).iter().any(|p| moves(tree.pseudo(*n, *p))))
            || c.find_rules(*n).iter().any(|(_, m)| !m.author.is_empty())
    };
    Some(doc.deep(Document::ROOT).into_iter().filter(|n| doc.is_element(*n)).filter(is_reached).collect())
}

/// The pseudo-elements that an element may have.
pub fn parts(doc: &Document, id: NodeId) -> &'static [Pseudo] {
    const USUAL: [Pseudo; 5] = [Pseudo::Before, Pseudo::After, Pseudo::Marker, Pseudo::FirstLetter, Pseudo::FirstLine];
    const ON_TOP: [Pseudo; 5] =
        [Pseudo::Before, Pseudo::After, Pseudo::FirstLetter, Pseudo::FirstLine, Pseudo::Backdrop];
    const TOP: [&str; 3] = ["data-fastshark-modal", "data-fastshark-popover", "data-fastshark-fullscreen"];
    if doc.attrs(id).any(|a| TOP.contains(&a.0)) {
        return &ON_TOP;
    }
    match doc.tag(id) {
        Some("html" | "body") => &[Pseudo::Before, Pseudo::After, Pseudo::Selection],
        Some("input") => match doc.attr(id, "type").unwrap_or_default().to_ascii_lowercase().as_str() {
            "range" => &[Pseudo::Track, Pseudo::Thumb, Pseudo::Bar, Pseudo::Filled],
            "file" => &[Pseudo::Button],
            "color" => &[Pseudo::Swatch],
            "date" | "month" | "week" | "time" | "datetime-local" => &[Pseudo::Placeholder, Pseudo::Opener],
            "checkbox" | "radio" => &USUAL,
            _ => &[Pseudo::Placeholder],
        },
        Some("textarea") => &[Pseudo::Placeholder],
        Some("select") => &[Pseudo::Opener],
        Some("progress" | "meter") => &[Pseudo::Bar, Pseudo::Filled],
        _ => &USUAL,
    }
}

/// Brings the styles up to date where something is dirty, without looking at
/// the rest. Returns the elements that look different, or `None` if that is not
/// possible; then the tree is of no use any more.
pub fn update(
    tree: &mut StyleTree,
    doc: &Document,
    scopes: &Scopes,
    viewport: Viewport,
    state: &State,
    dirty: &Dirty,
    mut animator: Option<&mut Animator>,
) -> Option<Vec<NodeId>> {
    if dirty.all || tree.has_counters {
        return None;
    }
    if dirty.is_clean() && !dirty.moved {
        return Some(Vec::new());
    }
    let root = doc.children(Document::ROOT).find(|n| doc.is_element(*n))?;
    let rem = tree.get(root)?.font_size;
    let mut known = std::mem::take(&mut tree.known);
    known.refresh(scopes, viewport, rem);
    let mut sheets = Sheets::new(scopes, known);
    let flat = match doc.has_shadows() {
        true if dirty.moved => Flat::new(doc),
        true => std::mem::take(&mut tree.flat),
        false => Flat::default(),
    };
    let (mut c, root_parent) = sheets.cascade(scopes, doc, &flat, viewport, state);
    c.rem = rem;
    tree.styles.resize(doc.len(), None);
    for n in &dirty.gone {
        tree.clear(doc, *n);
    }
    // From the top down, so that nothing is done twice.
    let depth = |id: NodeId| {
        let mut n = 0;
        let mut at = id;
        while at != Document::ROOT {
            at = flat.parent(doc, at)?;
            n += 1;
            // Scripts can build a tree in which a slot leads to itself.
            if n > 100_000 {
                return None;
            }
        }
        Some(n)
    };
    let all = dirty.nodes.iter().chain(&dirty.trees).chain(dirty.moving.iter().map(|k| &k.0));
    // Those that scripts have made since then are not part of it yet.
    let all = all.filter(|n| (n.0 as usize) < doc.len());
    let mut todo: Vec<(Option<u32>, NodeId)> =
        all.copied().collect::<HashSet<_>>().into_iter().map(|n| (depth(n), n)).collect();
    todo.sort_unstable();
    let mut done: HashSet<NodeId> = HashSet::default();
    let mut changed = Vec::new();
    // Elements to look at, whether everything inside is to be done again, and
    // whether they inherit something else now.
    let mut open: Vec<(NodeId, bool, bool)> = Vec::new();
    for (depth, id) in todo {
        if depth.is_none() {
            // It is not shown, because no slot has it for example.
            tree.clear_all(doc, &flat, id);
            continue;
        }
        open.push((id, false, false));
        while let Some((id, is_forced, is_other)) = open.pop() {
            let is_forced = is_forced || dirty.trees.contains(&id);
            if !doc.is_element(id) || !done.insert(id) {
                continue;
            }
            let above = flat.parent(doc, id).filter(|p| *p != Document::ROOT);
            let parent = match above {
                None => Some(root_parent.clone()),
                Some(p) => tree.get(p).filter(|s| s.display != Display::None).cloned(),
            };
            // Closed <details> only show their summary.
            let is_closed = |parent: &Arc<ComputedStyle>, c: &mut Cascade| {
                doc.parent(id).is_some_and(|p| {
                    doc.tag(p) == Some("details")
                        && doc.tag(id) != Some("summary")
                        && c.pseudo(p, Pseudo::DetailsContent, parent).is_some_and(|s| s.hide_content)
                })
            };
            let Some(parent) = parent.filter(|p| !is_closed(p, &mut c)) else {
                tree.clear_all(doc, &flat, id);
                continue;
            };
            let old = tree.get(id).cloned();
            let is_new = is_forced || is_other || old.is_none() || dirty.nodes.contains(&id);
            let mut is_quiet = false;
            let style = if is_new {
                let base = c.element(id, &parent, id == root);
                let before = old.as_ref().filter(|s| s.display != Display::None);
                let new = c.moved(&mut animator, (id, None), base, &parent, before);
                // Often nothing came of it. Then all that follows can stay.
                old.clone().filter(|o| Arc::ptr_eq(o, &new) || **o == *new).unwrap_or(new)
            } else {
                let moves = dirty.moving.contains(&(id, None));
                match animator.as_mut().filter(|_| moves).and_then(|a| a.again((id, None))) {
                    Some(s) => {
                        is_quiet = s.quiet;
                        s.style
                    }
                    None => old.clone()?,
                }
            };
            let is_same = old.as_ref().is_some_and(|o| Arc::ptr_eq(o, &style));
            if !is_same {
                changed.push(id);
                is_quiet |=
                    doc.tag(id) != Some("details") && old.as_ref().is_some_and(|o| o.passes_on_the_same(&style));
            }
            // Lengths everywhere may refer to the size at the top.
            if id == root && c.rem != style.font_size || style.uses_counters() {
                return None;
            }
            for p in parts(doc, id).iter().copied() {
                let old = tree.pseudo.remove(&(id, p));
                let text = tree.generated.remove(&(id, p));
                if style.display == Display::None {
                    continue;
                }
                let s = if is_new || !is_same && !is_quiet {
                    let s =
                        c.pseudo(id, p, &style).map(|s| c.moved(&mut animator, (id, Some(p)), s, &style, old.as_ref()));
                    if is_same && s == old { old.clone() } else { s }
                } else if dirty.moving.contains(&(id, Some(p))) {
                    changed.push(id);
                    animator.as_mut().and_then(|a| a.again((id, Some(p)))).map(|s| s.style).or_else(|| old.clone())
                } else {
                    old.clone()
                };
                let both = s.as_ref().zip(old.as_ref());
                if is_same && both.map_or(s.is_some() != old.is_some(), |(a, b)| !Arc::ptr_eq(a, b)) {
                    changed.push(id);
                }
                if let Some(s) = s {
                    if s.uses_counters() {
                        return None;
                    }
                    let new = Counters::default().text(doc, id, &s, tree);
                    if is_same && text.as_deref() != Some(&*new) {
                        changed.push(id);
                    }
                    tree.generated.insert((id, p), new.into());
                    tree.kinds |= p.bit();
                    tree.pseudo.insert((id, p), s);
                }
            }
            let is_shown = style.display != Display::None;
            tree.styles[id.0 as usize] = Some(style);
            if !is_shown {
                for c in flat.children(doc, id) {
                    tree.clear_all(doc, &flat, c);
                }
            } else if is_forced || !is_same {
                let asks = |c: &NodeId| !is_quiet || is_forced || tree.get(*c).is_none_or(|s| s.asks_parent);
                open.extend(flat.children(doc, id).filter(asks).map(|c| (c, is_forced, true)));
            }
        }
    }
    if let Some(a) = animator {
        a.sweep(|(id, p)| match p {
            Some(p) => tree.pseudo(id, p).is_some(),
            None => tree.get(id).is_some_and(|s| s.display != Display::None),
        });
    }
    tree.unique += c.unique;
    let (shared, without_private) = (c.shared.take(), c.without_private.take());
    drop(c);
    tree.known = Known { shared, without_private, ..sheets.known };
    tree.flat = flat;
    Some(changed)
}

/// Styles for something that is inside of what is not shown, from the outside
/// in; `known` are those that were worked out before.
pub fn hidden_styles(
    tree: &StyleTree,
    doc: &Document,
    scopes: &Scopes,
    viewport: Viewport,
    state: &State,
    known: &mut HashMap<NodeId, Arc<ComputedStyle>>,
    id: NodeId,
) {
    let mut way = Vec::new();
    let mut at = Some(id).filter(|n| doc.is_element(*n));
    let mut parent = None;
    while let Some(n) = at {
        parent = tree.get(n).or_else(|| known.get(&n)).cloned();
        if parent.is_some() || way.len() > 10_000 {
            break;
        }
        way.push(n);
        at = tree.flat.parent(doc, n).or_else(|| doc.parent(n)).filter(|n| doc.is_element(*n));
    }
    let Some(mut parent) = parent else { return };
    let mut sheets = Sheets::new(scopes, Known::default());
    let (mut c, _) = sheets.cascade(scopes, doc, &tree.flat, viewport, state);
    c.rem = tree.known.of.as_ref().map_or(16.0, |k| k.2);
    for n in way.into_iter().rev() {
        parent = c.element(n, &parent, false);
        known.insert(n, parent.clone());
    }
}

/// How text in these elements looks where a script marks it; nothing for those
/// that no rule is about.
pub fn highlights(
    tree: &StyleTree,
    doc: &Document,
    scopes: &Scopes,
    viewport: Viewport,
    state: &State,
    wanted: impl IntoIterator<Item = (NodeId, Pseudo)>,
) -> HashMap<(NodeId, Pseudo), Arc<ComputedStyle>> {
    let mut sheets = Sheets::new(scopes, Known::default());
    let (mut c, _) = sheets.cascade(scopes, doc, &tree.flat, viewport, state);
    c.rem = tree.known.of.as_ref().map_or(16.0, |k| k.2);
    let mut out = HashMap::default();
    for (id, p) in wanted {
        if !out.contains_key(&(id, p))
            && let Some(parent) = tree.get(id)
            && let Some(s) = c.pseudo(id, p, parent)
        {
            out.insert((id, p), s);
        }
    }
    out
}

fn same(parent: &Arc<ComputedStyle>, m: &Matches, pseudo: Option<Pseudo>, room: (f32, f32)) -> Same {
    let kind = pseudo.map_or(0, |p| 1 + p.number());
    // Between both lists, so that rule numbers cannot be confused.
    let between = Match {
        context: 0,
        layer: 0,
        specificity: room.0.to_bits(),
        order: room.1.to_bits(),
        sheet: u32::MAX,
        rule: kind,
    };
    let all = m.ua.iter().chain([&between]).chain(&m.author).copied().collect();
    (Arc::as_ptr(parent) as usize, all)
}

/// The number of an item in its list.
pub fn list_index(doc: &Document, id: NodeId) -> i32 {
    let number = |n: NodeId, name: &str| doc.attr(n, name).and_then(|v| v.trim().parse::<i32>().ok());
    let is_item = |n: &NodeId| doc.tag(*n) == Some("li");
    let id = doc.upwards(id).find(is_item).unwrap_or(id);
    let list = doc.parent_element(id);
    let items = || list.into_iter().flat_map(|l| doc.children(l)).filter(is_item);
    let is_reversed = list.is_some_and(|l| doc.attr(l, "reversed").is_some());
    let step = if is_reversed { -1 } else { 1 };
    let start = list.and_then(|l| number(l, "start"));
    let start = start.unwrap_or_else(|| if is_reversed { items().count() as i32 } else { 1 });
    let mut n = start.saturating_sub(step);
    for c in items() {
        n = number(c, "value").unwrap_or_else(|| n.saturating_add(step));
        if c == id {
            break;
        }
    }
    n
}

/// The sign at the start or end of a quotation inside of `depth` others.
fn quote(doc: &Document, id: NodeId, signs: &str, depth: usize, opens: bool) -> String {
    let own;
    let all: Vec<&str> = match signs {
        "none" => return String::new(),
        "auto" => {
            let of = |n: NodeId| doc.attr(n, "lang");
            let lang = std::iter::successors(Some(id), |n| doc.parent(*n)).find_map(of).unwrap_or_default();
            let lang = lang.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
            match &*lang {
                "hu" | "pl" | "ro" => vec!["„", "”", "»", "«"],
                "de" | "cs" | "sk" | "bg" | "sl" | "is" | "et" | "lt" => vec!["„", "“", "‚", "‘"],
                "hr" => vec!["„", "“", "‚", "‘"],
                "fr" => vec!["«", "»", "«", "»"],
                "es" | "it" | "pt" | "ca" | "el" | "no" | "nb" => vec!["«", "»", "“", "”"],
                "ru" | "uk" => vec!["«", "»", "„", "“"],
                "sv" | "fi" => vec!["”", "”", "’", "’"],
                "ja" | "zh" if lang == "ja" => vec!["「", "」", "『", "』"],
                _ => vec!["“", "”", "‘", "’"],
            }
        }
        own_signs => {
            own = own_signs.split("\" \"").map(|s| s.trim_matches('"').replace("\\\"", "\"")).collect::<Vec<_>>();
            own.iter().map(|s| &**s).collect()
        }
    };
    let pair = depth.min((all.len() / 2).saturating_sub(1));
    all.get(pair * 2 + usize::from(!opens)).copied().unwrap_or_default().to_string()
}

/// CSS counters while walking the document in order.
#[derive(Default)]
struct Counters(Vec<Counter>);

struct Counter {
    name: Box<str>,
    /// The counter exists inside this element only.
    scope: NodeId,
    value: i32,
}

impl Counters {
    fn visit(&mut self, doc: &Document, flat: &Flat, id: NodeId, scope: NodeId, s: &ComputedStyle) {
        while let Some(c) = self.0.last() {
            let inside = std::iter::successors(Some(id), |n| flat.parent(doc, *n)).any(|n| n == c.scope);
            if inside {
                break;
            }
            self.0.pop();
        }
        for (name, value) in s.counter_reset.iter().flat_map(|l| l.iter()) {
            self.0.retain(|c| !(c.name == *name && c.scope == scope));
            self.0.push(Counter { name: name.clone(), scope, value: *value });
        }
        for (name, by) in s.counter_increment.iter().flat_map(|l| l.iter()) {
            match self.0.iter_mut().rev().find(|c| c.name == *name) {
                Some(c) => c.value = c.value.saturating_add(*by),
                None => self.0.push(Counter { name: name.clone(), scope, value: *by }),
            }
        }
        for (name, value) in s.counter_set.iter().flat_map(|l| l.iter()) {
            match self.0.iter_mut().rev().find(|c| c.name == *name) {
                Some(c) => c.value = *value,
                None => self.0.push(Counter { name: name.clone(), scope, value: *value }),
            }
        }
    }

    fn text(&self, doc: &Document, id: NodeId, s: &ComputedStyle, tree: &StyleTree) -> String {
        let mut out = String::new();
        let (mut depth, mut opened) = (None, 0);
        for p in s.content.iter().flat_map(|c| c.iter()) {
            match p {
                ContentPart::Text(t) => out.push_str(t),
                ContentPart::Attr(a) => out.push_str(doc.attr(id, a).unwrap_or_default()),
                // Every list item counts, without a word about it.
                ContentPart::Counter(name, None, style) if &**name == "list-item" => {
                    out.push_str(&numbers::format(&tree.numbers, style, list_index(doc, id)).1);
                }
                ContentPart::Counter(name, between, style) => {
                    let mut all = self.0.iter().filter(|c| c.name == *name).map(|c| c.value);
                    let write = |v: i32| numbers::format(&tree.numbers, style, v).1;
                    match between {
                        None => out.push_str(&write(all.next_back().unwrap_or(0))),
                        Some(b) => {
                            let all: Vec<String> = all.map(write).collect();
                            out.push_str(&if all.is_empty() { write(0) } else { all.join(b) });
                        }
                    }
                }
                ContentPart::Quote(opens, shown) => {
                    let d = depth.get_or_insert_with(|| tree.quotes_around(doc, id));
                    if !opens && opened > 0 {
                        (opened, *d) = (opened - 1, *d - 1);
                    }
                    if *shown {
                        out.push_str(&quote(doc, id, s.words.get(Word::Quotes), *d, *opens));
                    }
                    if *opens {
                        (opened, *d) = (opened + 1, *d + 1);
                    }
                }
            }
        }
        out
    }
}

impl<'a> Cascade<'a> {
    /// Adds what animations do to a style, and where else the box may go.
    fn moved(
        &self,
        animator: &mut Option<&mut Animator>,
        key: motion::Key,
        base: Arc<ComputedStyle>,
        parent: &Arc<ComputedStyle>,
        old: Option<&Arc<ComputedStyle>>,
    ) -> Arc<ComputedStyle> {
        let new = self.animated(animator, key, base, parent, old);
        if new.tether().is_none_or(|t| t.tries.is_empty()) {
            return new;
        }
        let u = UnitContext::new(new.font_size, self.rem, self.viewport.width, self.viewport.height);
        let rule = |name: &str, s: &mut ComputedStyle| {
            let hit = self.sheets.iter().rev().flat_map(|s| s.tries.iter().rev()).find(|(n, _)| **n == *name);
            for (name, value) in hit.iter().flat_map(|(_, l)| l.iter()) {
                let resolved = if value.contains("var(") { new.resolve_vars(value) } else { None };
                let text = resolved.as_deref().unwrap_or(value);
                parse_declaration(name, text).iter().for_each(|p| p.apply(s, parent, &u));
            }
            hit.is_some()
        };
        anchor::with_options(new.clone(), &rule)
    }

    fn animated(
        &self,
        animator: &mut Option<&mut Animator>,
        key: motion::Key,
        base: Arc<ComputedStyle>,
        parent: &Arc<ComputedStyle>,
        old: Option<&Arc<ComputedStyle>>,
    ) -> Arc<ComputedStyle> {
        if base.motion.is_none() && animator.as_ref().is_none_or(|a| !a.has(key)) {
            return base;
        }
        // The nearest tree that knows the name.
        let find = |name: &str| {
            let mut tree = Some(self.doc.top(key.0));
            while let Some(t) = tree {
                let sheets = self.own.get(&t).into_iter().flatten().rev().map(|s| &self.sheets[*s as usize]);
                let hit = sheets.flat_map(|s| s.keyframes.iter().rev()).find(|(n, _)| **n == *name);
                if let Some((_, k)) = hit {
                    return Some(k.clone());
                }
                tree = self.doc.host(t).map(|h| self.doc.top(h));
            }
            None::<Arc<Keyframes>>
        };
        let (vw, vh) = (self.viewport.width, self.viewport.height);
        let u = UnitContext::new(base.font_size, self.rem, vw, vh);
        match animator {
            Some(a) => a.style(key, base, parent, old, &find, u),
            None => motion::at_rest(base, parent, &find, u),
        }
    }

    /// Names above an element, in its own tree.
    fn above(&mut self, id: NodeId) -> Names {
        let doc = self.doc;
        let mut open = Vec::new();
        let mut at = doc.parent_element(id);
        let mut above = Names::default();
        while let Some(p) = at {
            if let Some(a) = self.around.get(&p) {
                above = *a;
                break;
            }
            open.push(p);
            at = doc.parent_element(p);
        }
        for p in open.into_iter().rev() {
            above = above.inside(doc, p);
            self.around.insert(p, above);
        }
        above
    }

    /// The rules for an element, or for one of its pseudo-elements.
    fn collect(&mut self, id: NodeId, pseudo: Option<Pseudo>) -> Rc<Matches> {
        if self.found.0 != Some(id) {
            let found = self.find_rules(id).into_iter().map(|(p, m)| (p, Rc::new(m))).collect();
            self.found = (Some(id), found);
        }
        self.found.1.iter().find(|m| m.0 == pseudo).map(|m| m.1.clone()).unwrap_or_default()
    }

    /// Whether what is around an element has the size that a rule wants.
    fn fits(&self, sheet: &Stylesheet, rule: &Rule, id: NodeId) -> bool {
        let up = std::iter::successors(self.flat.parent(self.doc, id), |n| self.flat.parent(self.doc, *n));
        sheet.is_contained(rule, up.filter_map(|n| self.state.rooms.get(&n)))
    }

    /// Size of the container around an element, for each direction the nearest
    /// one that can tell.
    fn room(&self, id: NodeId) -> (f32, f32) {
        let window = (self.viewport.width, self.viewport.height);
        if self.state.rooms.is_empty() {
            return window;
        }
        let up = std::iter::successors(self.flat.parent(self.doc, id), |n| self.flat.parent(self.doc, *n));
        let around = || up.clone().filter_map(|n| self.state.rooms.get(&n));
        let height = around().find(|r| r.has_height).map_or(window.1, |r| r.size.height);
        (around().next().map_or(window.0, |r| r.size.width), height)
    }

    /// The rules for an element and each of its pseudo-elements.
    fn find_rules(&mut self, id: NodeId) -> Vec<(Option<Pseudo>, Matches)> {
        let above = self.above(id);
        let (doc, state) = (self.doc, self.state);
        let (mut keys, mut own) = (Vec::with_capacity(8), Names::default());
        selector::names_of(doc, id, |f| {
            if !keys.contains(&f) {
                keys.push(f);
            }
            own.add(f);
        });
        doc.attrs(id).for_each(|a| own.add(selector::feature(b'[', a.0)));
        state.attrs_of(id).for_each(|a| own.add(selector::feature(b'[', a)));
        let mut all: Vec<(Option<Pseudo>, Matches)> = vec![(None, Matches::default())];
        let place = |all: &mut Vec<(Option<Pseudo>, Matches)>, pseudo| {
            all.iter().position(|a| a.0 == pseudo).unwrap_or_else(|| {
                all.push((pseudo, Matches::default()));
                all.len() - 1
            })
        };
        let mut run = |sheet: &Stylesheet, order: usize, index: u32| {
            sheet.candidates(&keys, &own, &above, |r, s, pseudo| {
                let rule = &sheet.rules[r as usize];
                let sel = &rule.selectors[s as usize];
                if sheet.applies(rule, self.viewport) && sel.matches(doc, id, state) && self.fits(sheet, rule, id) {
                    // In the sheet of the browser, layers only have names.
                    let layer = if index == u32::MAX { u16::MAX } else { rule.layer };
                    let (specificity, order) = (sel.specificity, order as u32);
                    let i = place(&mut all, pseudo);
                    let out = if index == u32::MAX { &mut all[i].1.ua } else { &mut all[i].1.author };
                    out.push(Match { context: 1, layer, specificity, order, sheet: index, rule: r });
                }
            });
        };
        run(user_agent_sheet(false), 0, u32::MAX);
        let tree = if doc.has_shadows() { doc.top(id) } else { Document::ROOT };
        for (i, s) in self.own.get(&tree).into_iter().flatten().enumerate() {
            run(&self.sheets[*s as usize], i, *s);
        }
        if doc.has_shadows() {
            for p in [None, Some(Pseudo::DetailsContent)].into_iter().chain(parts(doc, id).iter().map(|p| Some(*p))) {
                let mut more = Vec::new();
                self.collect_crossing(id, tree, p, &mut more);
                if !more.is_empty() {
                    let i = place(&mut all, p);
                    all[i].1.author.append(&mut more);
                }
            }
        }
        for list in all.iter_mut().flat_map(|a| [&mut a.1.ua, &mut a.1.author]).filter(|l| l.len() > 1) {
            list.sort_unstable();
            // Several selectors of one rule may match: the strongest counts.
            let mut seen = Vec::with_capacity(list.len());
            list.reverse();
            list.retain(|m| {
                let new = !seen.contains(&(m.sheet, m.rule));
                seen.push((m.sheet, m.rule));
                new
            });
            list.reverse();
        }
        all
    }

    /// Rules of other trees that reach this element.
    fn collect_crossing(&self, id: NodeId, tree: NodeId, pseudo: Option<Pseudo>, out: &mut Vec<Match>) {
        let (doc, state) = (self.doc, self.state);
        let mut run = |root: NodeId, context: u8, matches: &dyn Fn(&Selector) -> bool| {
            for (order, index) in self.own.get(&root).into_iter().flatten().enumerate() {
                let sheet = &self.sheets[*index as usize];
                for (r, s) in &sheet.crossing {
                    let rule = &sheet.rules[*r as usize];
                    let sel = &rule.selectors[*s as usize];
                    if sel.pseudo == pseudo
                        && sheet.applies(rule, self.viewport)
                        && matches(sel)
                        && self.fits(sheet, rule, id)
                    {
                        let (layer, specificity, order) = (rule.layer, sel.specificity, order as u32);
                        out.push(Match { context, layer, specificity, order, sheet: *index, rule: *r });
                    }
                }
            }
        };
        if let Some(root) = doc.shadow_root(id) {
            run(root, 0, &|s| matches!(s.reach, Reach::Host) && s.matches_host(doc, id, state));
        }
        for slot in std::iter::successors(self.flat.slot_of(id), |s| self.flat.slot_of(*s)).take(64) {
            run(doc.top(slot), 0, &|s| match &s.reach {
                Reach::Slotted(l) => l.iter().any(|s| s.matches(doc, id, state)) && s.matches(doc, slot, state),
                _ => false,
            });
        }
        if let Some(host) = doc.host(tree).filter(|h| doc.adds_to(*h)) {
            let is_alone = || doc.parent(id).is_some_and(|p| doc.children(p).count() == 1);
            run(doc.top(host), 2, &|s| match &s.reach {
                Reach::View(v) => {
                    doc.tag(id) == Some(v.tag)
                        && v.name.as_ref().is_none_or(|n| doc.attr(id, "name") == Some(n))
                        && v.classes.iter().all(|c| has_class(doc.attr(id, "class").unwrap_or_default(), c))
                        && (!v.alone || is_alone())
                        && s.matches(doc, host, state)
                }
                _ => false,
            });
        }
        if let (Some(names), Some(host)) = (doc.attr(id, "part"), doc.host(tree)) {
            run(doc.top(host), 2, &|s| match &s.reach {
                Reach::Part(l) => l.iter().all(|n| has_class(names, n)) && s.matches(doc, host, state),
                _ => false,
            });
        }
    }

    fn element(&mut self, id: NodeId, parent: &Arc<ComputedStyle>, is_root: bool) -> Arc<ComputedStyle> {
        let m = self.collect(id, None);
        let hints = presentational_hints(self.doc, id);
        let inline = self.doc.attr(id, "style").map(parse_declarations).unwrap_or_default();
        let quirk_table = self.doc.quirks && self.doc.tag(id) == Some("table");
        let sharable = hints.is_empty() && inline.is_empty() && !is_root && !quirk_table;
        let room = self.room(id);
        let key = sharable.then(|| same(parent, &m, None, room));
        if let Some(s) = key.as_ref().and_then(|k| self.shared.borrow().get(k).map(|s| s.0.clone())) {
            return s;
        }
        let mut base = parent.child();
        if quirk_table {
            let i = ComputedStyle::initial();
            base.font_size = i.font_size;
            base.default_size = true;
            base.font_weight = i.font_weight;
            base.italic = i.italic;
            base.line_height = i.line_height.clone();
            base.white_space = i.white_space;
            base.text_align = i.text_align;
        }
        let mut s = self.cascade(base, &m, &hints, &inline, parent, room);
        if is_root || s.is_out_of_flow() || s.float != Float::None {
            s.in_line = s.display.is_inline();
            s.display = s.display.blockified();
        }
        if is_root || self.doc.tag(id) == Some("body") && parent.overflow == [Overflow::Visible; 2] {
            s.leave_overflow_to_window();
        }
        let s = Arc::new(s);
        self.unique += 1;
        if let Some(k) = key {
            self.shared.borrow_mut().insert(k, Shared(s.clone(), parent.clone()));
        }
        s
    }

    fn pseudo(&mut self, id: NodeId, p: Pseudo, parent: &Arc<ComputedStyle>) -> Option<Arc<ComputedStyle>> {
        if self.asked & p.bit() == 0 {
            return None;
        }
        // Not every box has all of them.
        let is_possible = match p {
            Pseudo::Marker => parent.display == Display::ListItem,
            Pseudo::FirstLetter | Pseudo::FirstLine => {
                use Display::*;
                matches!(parent.display, Block | ListItem | InlineBlock | TableCell | TableCaption | FlowRoot)
            }
            _ => true,
        };
        if !is_possible {
            return None;
        }
        let m = self.collect(id, Some(p));
        if m.ua.is_empty() && m.author.is_empty() {
            return None;
        }
        let room = self.room(id);
        let key = same(parent, &m, Some(p), room);
        if let Some(s) = self.shared.borrow().get(&key) {
            return Some(s.0.clone());
        }
        let mut s = self.cascade(parent.child(), &m, &[], &[], parent, room);
        if matches!(p, Pseudo::Before | Pseudo::After) {
            s.content.as_ref()?;
        }
        if s.is_out_of_flow() || s.float != Float::None {
            s.in_line = s.display.is_inline();
            s.display = s.display.blockified();
        }
        self.unique += 1;
        let s = Arc::new(s);
        self.shared.borrow_mut().insert(key, Shared(s.clone(), parent.clone()));
        Some(s)
    }

    fn cascade(
        &self,
        s: ComputedStyle,
        m: &Matches,
        hints: &[Property],
        inline: &[Declaration],
        parent: &ComputedStyle,
        room: (f32, f32),
    ) -> ComputedStyle {
        self.cascade_as(s, m, (hints, inline), parent, room, color::is_dark(parent.words.get(Word::Scheme)))
    }

    /// `dark`: whether it is on a dark page, which only turns out in here.
    fn cascade_as(
        &self,
        mut s: ComputedStyle,
        m: &Matches,
        (hints, inline): (&[Property], &[Declaration]),
        parent: &ComputedStyle,
        room: (f32, f32),
        dark: bool,
    ) -> ComputedStyle {
        let ua = user_agent_sheet(dark);
        // The usual look of controls lies in a layer of its own.
        let is_plain = |d: &Declaration| match &d.property {
            Property::Plain(p) => Some(*p),
            _ => None,
        };
        let sheets = |m: &Match| &self.sheets[m.sheet as usize].rules[m.rule as usize].declarations;
        let plain = inline.iter().rev().find_map(is_plain);
        let plain = plain.or_else(|| m.author.iter().rev().find_map(|m| sheets(m).iter().rev().find_map(is_plain)));
        let has_controls = m.ua.iter().any(|m| ua.rules[m.rule as usize].layer != u16::MAX);
        let shapes = |d: &Declaration| d.property.shapes_controls();
        let shaped =
            has_controls && (inline.iter().any(shapes) || m.author.iter().any(|m| sheets(m).iter().any(shapes)));
        let is_wanted = |m: &&Match| match ua.rules[m.rule as usize].layer {
            u16::MAX => true,
            LOOK => plain != Some(true) && !shaped,
            _ => plain != Some(true),
        };
        // The usual frame takes two pixels, but only one is painted. Pages that
        // choose the room inside do not know that.
        let pads = |d: &Declaration| matches!(d.property, Property::Padding(..));
        let is_framed = |m: &Match| {
            let r = &ua.rules[m.rule as usize];
            r.layer == LOOK && r.declarations.iter().any(pads)
        };
        let extra = has_controls
            && !shaped
            && plain != Some(true)
            && m.ua.iter().any(is_framed)
            && (inline.iter().any(pads) || m.author.iter().any(|m| sheets(m).iter().any(pads)));
        let mut order: Vec<&Property> = Vec::with_capacity(32);
        let normal = |sheet: &'a Stylesheet, m: &Match, order: &mut Vec<&'a Property>| {
            let r = &sheet.rules[m.rule as usize];
            order.extend(r.declarations.iter().filter(|d| !d.important).map(|d| &d.property));
        };
        m.ua.iter().filter(is_wanted).for_each(|m| normal(ua, m, &mut order));
        let usual = order.len();
        let mut props: Vec<&Property> = order;
        props.extend(hints);
        let mut author = Vec::new();
        m.author.iter().for_each(|m| normal(&self.sheets[m.sheet as usize], m, &mut author));
        props.extend(author);
        props.extend(inline.iter().filter(|d| !d.important).map(|d| &d.property));
        // Important declarations win in the reverse order of layers.
        let mut important: Vec<&Match> =
            m.author.iter().filter(|m| self.sheets[m.sheet as usize].rules[m.rule as usize].has_important).collect();
        important.sort_by_key(|m| (Reverse(m.context), Reverse(m.layer), m.specificity, m.order, m.rule));
        for m in important {
            let r = &self.sheets[m.sheet as usize].rules[m.rule as usize];
            props.extend(r.declarations.iter().filter(|d| d.important).map(|d| &d.property));
        }
        props.extend(inline.iter().filter(|d| d.important).map(|d| &d.property));
        for r in m.ua.iter().map(|m| &ua.rules[m.rule as usize]).filter(|r| r.has_important) {
            props.extend(r.declarations.iter().filter(|d| d.important).map(|d| &d.property));
        }

        // What has to be known before all others.
        let (mut scheme, mut zoom, mut is_open) = (None, None, false);
        for p in &props {
            match p {
                Property::Word(Word::Scheme, Raw::Text(t)) => scheme = Some(color::is_dark(t)),
                Property::Zoom(z) => zoom = Some(*z),
                Property::Unresolved(..) => is_open = true,
                _ => {}
            }
        }
        if scheme.is_some_and(|d| d != dark) {
            return self.cascade_as(s, m, (hints, inline), parent, room, !dark);
        }
        // Values of non-inherited properties end at the element that set them.
        if !self.private.is_empty() && !Arc::ptr_eq(&s.vars, &self.defaults) {
            let known = self.without_private.borrow().get(&(Arc::as_ptr(&s.vars) as usize)).map(|k| k[1].clone());
            s.vars = known.unwrap_or_else(|| {
                let differs = |p: &&&str| s.vars.get(p) != self.defaults.get(p);
                let own: HashMap<Box<str>, Option<Arc<str>>> =
                    self.private.iter().filter(differs).map(|p| ((*p).into(), self.defaults.get(p).cloned())).collect();
                let left = if own.is_empty() { s.vars.clone() } else { Arc::new(Vars::with(&s.vars, own)) };
                self.without_private.borrow_mut().insert(Arc::as_ptr(&s.vars) as usize, [s.vars.clone(), left.clone()]);
                left
            });
        }
        self.set_vars(&mut s, &props);
        let (resolved, mixed): (Vec<Cow<Property>>, Vec<Cow<Property>>);
        if is_open {
            resolved = replaced(&props, |name, value| {
                substitute(value, &s.vars, 0).map(|v| parse_declaration(name, &v)).unwrap_or_default()
            });
            props = resolved.iter().map(|p| &**p).collect();
            zoom = props.iter().rev().find_map(|p| if let Property::Zoom(z) = p { Some(*z) } else { None });
        }
        if is_open && props.iter().any(|p| matches!(p, Property::Unresolved(..))) {
            // What is left mixes with the current colour.
            let color = props.iter().rev().find_map(|p| match p {
                Property::Color(c) => Some(*c),
                Property::Unresolved(n, v) if &**n == "color" => {
                    match parse_declaration(n, &color::for_scheme(v, dark)).first() {
                        Some(Property::Color(c)) => Some(*c),
                        _ => None,
                    }
                }
                _ => None,
            });
            let color = color.flatten().unwrap_or(parent.color);
            let [r, g, b, a] = color.channels();
            let text = format!("rgb({} {} {} / {a})", r * 255.0, g * 255.0, b * 255.0);
            mixed = replaced(&props, |name, value| {
                let value = color::for_scheme(value, dark);
                parse_declaration(name, &value.replace("currentColor", &text).replace("currentcolor", &text))
            });
            props = mixed.iter().map(|p| &**p).collect();
        }
        let mut u = UnitContext::new(parent.font_size, self.rem, self.viewport.width, self.viewport.height);
        (u.cw, u.ch) = room;
        if let Some(z) = zoom {
            s.zoom = (parent.zoom * z).clamp(0.01, 100.0);
            // What comes from the parent grows as well.
            let z = s.zoom / parent.zoom;
            (s.font_size, s.letter_spacing) = (s.font_size * z, s.letter_spacing * z);
            if let LineHeight::Px(p) = &mut s.line_height {
                *p *= z;
            }
        }
        u.zoom = s.zoom;
        // What the page takes back looks as it would without the page.
        let reverts = props[usual..].iter().any(|p| matches!(p, Property::Wide(_, Wide::Revert)));
        let base = reverts.then(|| {
            let (mut b, mut u) = (s.clone(), u);
            props[..usual].iter().filter(|p| p.comes_first()).for_each(|p| p.apply(&mut b, parent, &u));
            (u.em, u.zero) = (b.font_size, b.zero_width());
            props[..usual].iter().filter(|p| !p.comes_first()).for_each(|p| p.apply(&mut b, parent, &u));
            b
        });
        let apply = |p: &Property, s: &mut ComputedStyle, u: &UnitContext| match (p, &base) {
            (Property::Wide(name, Wide::Revert), Some(b)) => s.take_from(name, b),
            _ => p.apply(s, parent, u),
        };
        props.iter().filter(|p| p.comes_first()).for_each(|p| apply(p, &mut s, &u));
        let is_size = |p: &&&Property| {
            use Property::{FontSize, FontSizeKeyword, FontSizeMath, Wide};
            matches!(p, FontSize(_) | FontSizeKeyword(_) | FontSizeMath | Wide("font-size", _))
        };
        if let Some(Property::FontSizeMath) = props.iter().rfind(is_size) {
            let depth = |s: &ComputedStyle| s.words.get(Word::MathDepth).parse::<i32>().unwrap_or(0);
            let steps = (depth(&s) - depth(parent)).clamp(-50, 50);
            s.font_size = (parent.font_size * s.zoom / parent.zoom * 0.71f32.powi(steps)).clamp(0.0, 2000.0);
            s.default_size = false;
        }
        if s.default_size && s.is_monospace() != parent.is_monospace() {
            s.font_size *= if s.is_monospace() { MONOSPACE_SCALE } else { 1.0 / MONOSPACE_SCALE };
        }
        (u.em, u.zero) = (s.font_size, s.zero_width());
        props.iter().filter(|p| !p.comes_first()).for_each(|p| apply(p, &mut s, &u));
        // `-webkit-line-clamp` comes with the flexbox of 2009, used as a block.
        if s.line_clamp.is_some() && matches!(s.display, Display::Flex | Display::InlineFlex) {
            s.display = Display::FlowRoot;
        }
        if extra {
            for p in &mut s.padding {
                if let Lp::Linear { px, .. } = p {
                    *px += 1.0;
                }
            }
        }
        // Without a number or a width there is only one, whatever else was said.
        if s.columns.as_ref().is_some_and(|c| c.width.is_none() && c.count.is_none_or(|n| n == 1)) {
            s.columns = None;
        }
        if s.contexts & 0b0101_0101_0101_0101 != 0 {
            s.layer = Some(0);
        }
        // Items of flexboxes and grids need no position for this.
        if s.z_index.is_some() && !s.is_positioned() {
            s.asks_parent = true;
            if matches!(parent.display, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid) {
                s.layer = s.z_index;
            }
        }
        let color = s.line_color.unwrap_or(s.color);
        if s.underline {
            s.underline_color = Some(color);
        }
        if s.overline {
            s.overline_color = Some(color);
        }
        if s.line_through {
            s.strike_color = Some(color);
        }
        if s.underline || s.overline || s.line_through {
            s.lines = (s.line_look, s.line_width);
        }
        // Lines are not drawn through atomic inline boxes or out of flow content.
        if s.is_out_of_flow() || matches!(s.display, Display::InlineBlock | Display::InlineFlex | Display::InlineTable)
        {
            s.underline_color = s.underline.then_some(color);
            s.overline_color = s.overline.then_some(color);
            s.strike_color = s.line_through.then_some(color);
        }
        s
    }

    fn set_vars(&self, s: &mut ComputedStyle, props: &[&Property]) {
        let mut own: Vec<(&str, &Arc<str>)> = Vec::new();
        for p in props {
            if let Property::Custom(n, v) = p {
                own.push((n, v));
            }
        }
        if own.is_empty() {
            return;
        }
        let mut new: HashMap<Box<str>, Option<Arc<str>>> = HashMap::default();
        let mut names = Vec::new();
        for (n, v) in own {
            match v.trim() {
                "initial" => drop(new.insert(n.into(), None)),
                "inherit" | "unset" => {}
                _ => {
                    new.insert(n.into(), Some(v.clone()));
                    if v.contains("var(") {
                        names.push(n);
                    }
                }
            }
        }
        // References are resolved where the property is declared, so children
        // inherit the final value.
        let mut vars = Vars { own: new, above: Some(s.vars.clone()), mark: 0 };
        let resolved: Vec<_> = names.iter().map(|n| (*n, vars.get(n).and_then(|v| substitute(v, &vars, 0)))).collect();
        for (n, v) in resolved {
            vars.own.insert(n.into(), v.map(Into::into));
        }
        let vars = Vars::with(&s.vars, vars.own);
        s.vars = Arc::new(vars);
    }
}

/// Replaces `var()` references. `None` when one is undefined without a
/// fallback, cyclic, or the result explodes in size.
/// With what `f` makes of each value that was still open.
fn replaced<'a>(props: &[&'a Property], f: impl Fn(&str, &str) -> Vec<Property>) -> Vec<Cow<'a, Property>> {
    let mut out = Vec::with_capacity(props.len());
    for p in props {
        match p {
            Property::Unresolved(name, value) => out.extend(f(name, value).into_iter().map(Cow::Owned)),
            p => out.push(Cow::Borrowed(*p)),
        }
    }
    out
}

fn substitute(value: &str, vars: &Vars, depth: u32) -> Option<String> {
    if depth > 16 {
        return None;
    }
    let mut out = String::new();
    let mut rest = value;
    while let Some(i) = rest.find("var(") {
        out.push_str(&rest[..i]);
        let start = i + 4;
        let end = scan_until(rest, start, b")");
        let inner = &rest[start..end];
        let comma = scan_until(inner, 0, b",");
        let name = inner[..comma].trim();
        let replacement = match vars.get(name) {
            Some(v) if v.contains("var(") => substitute(v, vars, depth + 1),
            Some(v) => Some(v.to_string()),
            None => None,
        };
        let replacement = match replacement {
            Some(r) => r,
            None => substitute(inner.get(comma + 1..)?.trim(), vars, depth + 1)?,
        };
        out.push_str(&replacement);
        if out.len() > 1 << 16 {
            return None;
        }
        rest = rest.get(end + 1..).unwrap_or("");
    }
    out.push_str(rest);
    Some(out)
}

/// Legacy attributes that map to CSS (`width`, `bgcolor`, `align`…).
fn presentational_hints(doc: &Document, id: NodeId) -> Vec<Property> {
    let mut out = Vec::new();
    let tag = doc.tag(id).unwrap_or_default();
    let mut css = |name: &str, value: &str| out.extend(parse_declaration(name, value));
    // `width=50%` or `width=100`, tolerating a trailing unit.
    let dimension = |v: &str| {
        let v = v.trim();
        let end = v.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(v.len());
        let n: f32 = v[..end].parse().ok()?;
        Some(format!("{n}{}", if v[end..].starts_with('%') { "%" } else { "px" }))
    };
    let color = |v: &str| {
        let v = v.trim();
        let bare_hex = v.len() == 6 && v.bytes().all(|b| b.is_ascii_hexdigit());
        if bare_hex { format!("#{v}") } else { v.to_string() }
    };
    if matches!(tag.as_bytes(), [b'm', ..]) || matches!(tag, "semantics" | "none") {
        for (name, value) in doc.attrs(id) {
            let is = |v: &str| value.trim().eq_ignore_ascii_case(v);
            match name {
                "mathcolor" => css("color", value),
                "mathbackground" => css("background-color", value),
                "mathsize" => css("font-size", value),
                "dir" if is("rtl") || is("ltr") => css("direction", value),
                "displaystyle" if is("true") => css("math-style", "normal"),
                "displaystyle" if is("false") => css("math-style", "compact"),
                "scriptlevel" => match value.trim() {
                    v if v.starts_with(['+', '-']) => css("math-depth", &format!("add({})", v.trim_start_matches('+'))),
                    v => css("math-depth", v),
                },
                _ => {}
            }
        }
    }
    let is_cell = matches!(tag, "td" | "th");
    if tag == "html" {
        let metas = doc.descendants(id).take(200).filter(|n| doc.tag(*n) == Some("meta"));
        let is_scheme = |n: &NodeId| doc.attr(*n, "name").is_some_and(|v| v.eq_ignore_ascii_case("color-scheme"));
        if let Some(v) = metas.into_iter().find(is_scheme).and_then(|n| doc.attr(n, "content")) {
            css("color-scheme", v);
        }
    }
    // Pages from before the standards count on these.
    if doc.quirks {
        let is = |name: &str, v: &str| doc.attr(id, name).is_some_and(|a| a.eq_ignore_ascii_case(v));
        match tag {
            "input" if !is("type", "image") => css("box-sizing", "border-box"),
            "textarea" => css("box-sizing", "border-box"),
            "form" => css("margin-bottom", "1em"),
            "img" if is("align", "left") => css("margin-right", "3px"),
            "img" if is("align", "right") => css("margin-left", "3px"),
            _ => {}
        }
    }
    if let Some(l) = doc.attr(id, "lang").or_else(|| doc.attr(id, "xml:lang")) {
        let code = l.split(['-', '_']).next().unwrap_or_default().to_ascii_lowercase();
        let code = match code.as_str() {
            "nb" | "nn" => "no",
            c => c,
        };
        let is_known = code.as_bytes().try_into().is_ok_and(|c| hypher::Lang::from_iso(c).is_some());
        css("-lang-", if is_known { code } else { "none" });
    }
    let dir = doc.attr(id, "dir").map(str::to_ascii_lowercase).or_else(|| (tag == "bdi").then(|| "auto".to_string()));
    if let Some(d @ ("rtl" | "ltr" | "auto")) = dir.as_deref() {
        let text = || doc.descendants(id).filter_map(|n| doc.text(n)).flat_map(str::chars);
        let rtl = d == "rtl" || d == "auto" && crate::bidi::starts_rtl(text());
        css("direction", if rtl { "rtl" } else { "ltr" });
        css("unicode-bidi", if tag == "bdo" { "bidi-override" } else { "isolate" });
    }
    for (name, value) in doc.attrs(id) {
        match name {
            // Letters of drawings, where numbers need no unit.
            "font-size" | "font-family" | "font-weight" | "font-style" | "font-variant" | "letter-spacing"
            | "word-spacing" | "text-anchor" | "dominant-baseline" | "alignment-baseline" | "baseline-shift"
            | "text-decoration"
                if std::iter::successors(Some(id), |n| doc.parent(*n)).any(|n| doc.tag(n) == Some("svg")) =>
            {
                let bare = value.trim().parse::<f32>().is_ok() && name != "font-weight";
                css(name, &if bare { format!("{}px", value.trim()) } else { value.to_string() });
            }
            "width" | "height"
                if is_cell
                    || matches!(
                        tag,
                        "img" | "table" | "svg" | "video" | "iframe" | "object" | "embed" | "hr" | "tr"
                    ) =>
            {
                if let Some(v) = dimension(value) {
                    css(name, &v);
                }
            }
            "frameborder" if tag == "iframe" => {
                if matches!(value.trim(), "0" | "no" | "NO" | "No") {
                    css("border-width", "0");
                }
            }
            "bgcolor" if is_cell || matches!(tag, "table" | "tr" | "body" | "tbody" | "thead") => {
                css("background-color", &color(value));
            }
            "color" if tag == "font" => css("color", &color(value)),
            "text" if tag == "body" => css("color", &color(value)),
            "face" if tag == "font" => css("font-family", value),
            "size" if tag == "font" => {
                let n = match value.trim().as_bytes() {
                    [b'+', d @ b'0'..=b'9'] => 3 + i32::from(d - b'0'),
                    [b'-', d @ b'0'..=b'9'] => 3 - i32::from(d - b'0'),
                    _ => value.trim().parse().unwrap_or(3),
                };
                const SIZES: [&str; 7] = ["10px", "13px", "16px", "18px", "24px", "32px", "48px"];
                css("font-size", SIZES[(n - 1).clamp(0, 6) as usize]);
            }
            "size" | "multiple" if tag == "select" && (name == "multiple" || doc.attr(id, "multiple").is_none()) => {
                if crate::state::is_list_box(doc, id) {
                    let rows = doc.attr(id, "size").and_then(|v| v.trim().parse().ok()).filter(|n| *n > 0);
                    let rows: u32 = rows.unwrap_or(4);
                    css("height", &format!("calc({rows} * (1.2em + 1px) + 2px)"));
                }
            }
            "vspace" => {
                if let Some(v) = dimension(value) {
                    css("margin-block", &v);
                }
            }
            "type" if matches!(tag, "ol" | "ul" | "li") => {
                let style = match value.trim() {
                    "1" => "decimal",
                    "a" => "lower-alpha",
                    "A" => "upper-alpha",
                    "i" => "lower-roman",
                    "I" => "upper-roman",
                    v if ["disc", "circle", "square", "none"].iter().any(|k| v.eq_ignore_ascii_case(k)) => v,
                    _ => continue,
                };
                css("list-style-type", style);
            }
            "align" if tag == "img" || tag == "table" && !value.eq_ignore_ascii_case("center") => {
                match value.to_ascii_lowercase().as_str() {
                    v @ ("left" | "right") => css("float", v),
                    v @ ("middle" | "top" | "bottom") if tag == "img" => css("vertical-align", v),
                    _ => {}
                }
            }
            "clear" if tag == "br" => css("clear", if value.eq_ignore_ascii_case("all") { "both" } else { value }),
            "align" => match value.to_ascii_lowercase().as_str() {
                "center" | "middle" if tag == "table" => {
                    css("margin-left", "auto");
                    css("margin-right", "auto");
                }
                v @ ("center" | "left" | "right" | "justify") if !matches!(tag, "table" | "img") => {
                    css("text-align", if v == "center" { "-webkit-center" } else { v });
                }
                _ => {}
            },
            "valign" if is_cell || matches!(tag, "tr" | "tbody" | "thead") => css("vertical-align", value),
            "nowrap" if is_cell => css("white-space", "nowrap"),
            "cellspacing" if tag == "table" => {
                if let Some(v) = dimension(value) {
                    css("border-spacing", &v);
                }
            }
            "border" if matches!(tag, "table" | "img") => {
                if let Some(v) = dimension(if value.is_empty() { "1" } else { value }) {
                    css("border-width", &v);
                    css("border-style", if tag == "table" { "outset" } else { "solid" });
                }
            }
            "hspace" => {
                if let Some(v) = dimension(value) {
                    css("margin-inline", &v);
                }
            }
            _ => {}
        }
    }
    if is_cell && let Some(table) = doc.closest(id, "table") {
        if let Some(v) = doc.attr(table, "cellpadding").and_then(dimension) {
            css("padding", &v);
        }
        if doc.attr(table, "border").is_some_and(|b| b.trim() != "0") {
            css("border", "1px inset #808080");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::html;

    const V: Viewport = Viewport { width: 1000.0, height: 500.0 };

    fn styled(html_src: &str, css: &str) -> (Document, StyleTree) {
        let doc = html::parse(html_src);
        let t = compute(&doc, &[Arc::new(Stylesheet::parse(css, None))], V, &State::default());
        (doc, t)
    }

    fn style<'a>((doc, t): &'a (Document, StyleTree), tag: &str) -> &'a ComputedStyle {
        t.get(doc.find(tag).expect("element")).expect("styled")
    }

    #[test]
    fn cascade_order() {
        let s = styled(
            "<p id=a class=b style='width:5px'>x</p>",
            "#a{color:#010101} .b{color:#020202;width:9px;height:1px!important} p{height:3px;color:#030303}",
        );
        let p = style(&s, "p");
        assert_eq!(p.color, Color(0xFF010101));
        assert_eq!(p.width, Size::Len(Lp::px(5.0)));
        assert_eq!(p.height, Size::Len(Lp::px(1.0)));
        assert_eq!(p.display, Display::Block);
    }

    #[test]
    fn layers_lose_to_unlayered_rules() {
        let s = styled(
            "<p>x",
            "p{color:#010101} @layer a{body p{color:#020202}} @layer b{p{width:1px}} @layer a{p{width:2px}}",
        );
        assert_eq!(style(&s, "p").color, Color(0xFF010101));
        assert_eq!(style(&s, "p").width, Size::Len(Lp::px(1.0)));
    }

    #[test]
    fn inheritance_and_units() {
        let s = styled(
            "<div><p><b>x</b></p></div>",
            "html{font-size:10px} div{font-size:2em;line-height:1.5;color:red} p{font-size:50%;width:3em;height:2rem;margin:inherit}",
        );
        let p = style(&s, "p");
        assert_eq!(p.font_size, 10.0);
        assert_eq!(p.width, Size::Len(Lp::px(30.0)));
        assert_eq!(p.height, Size::Len(Lp::px(20.0)));
        assert_eq!(p.margin[0], Size::Len(Lp::ZERO));
        let b = style(&s, "b");
        assert_eq!((b.font_weight, b.color.0), (700, 0xFFFF0000));
        assert_eq!(b.line_height, LineHeight::Factor(1.5));
    }

    #[test]
    fn custom_properties() {
        let s = styled(
            "<div><p>x</p></div>",
            ":root{--a:10px;--b:calc(var(--a)*2);--c:var(--d);--d:var(--c)} div{--a:1px}
             p{width:var(--b);height:var(--none, var(--a));color:var(--c);margin:var(--a) 3px}",
        );
        let p = style(&s, "p");
        assert_eq!(p.width, Size::Len(Lp::px(20.0)));
        assert_eq!(p.height, Size::Len(Lp::px(1.0)));
        assert_eq!(p.color, Color::BLACK);
        assert_eq!(p.margin[1], Size::Len(Lp::px(3.0)));
    }

    #[test]
    fn monospace_default_size() {
        let size = |src: &str, css: &str| style(&styled(src, css), "code").font_size;
        assert_eq!(size("<code>x", ""), 13.0);
        assert_eq!(size("<pre><code>x", ""), 13.0);
        assert_eq!(size("<h1><code>x", ""), 26.0);
        assert_eq!(size("<code>x", "body{font-size:16px}"), 16.0);
        assert_eq!(size("<code>x", "code{font-family:monospace,monospace}"), 16.0);
        assert_eq!(size("<pre><code>x", "code{font-family:serif}"), 16.0);
    }

    #[test]
    fn registered_properties() {
        let s = styled(
            "<div><p>x</p></div>",
            "@property --a{syntax:'*';inherits:false;initial-value:3px} @property --b{syntax:'*';inherits:false}
             div{--a:9px;--b:9px;width:var(--a)} p{width:var(--a);height:var(--b,1px)}",
        );
        assert_eq!(style(&s, "div").width, Size::Len(Lp::px(9.0)));
        assert_eq!(style(&s, "p").width, Size::Len(Lp::px(3.0)));
        assert_eq!(style(&s, "p").height, Size::Len(Lp::px(1.0)));
    }

    #[test]
    fn color_mix() {
        let s = styled(
            "<p>x",
            "p{color:#ff0000;background:color-mix(in srgb,currentColor 50%,transparent);--c:color-mix(in oklab,#fff 20%,#000)} p{border-color:var(--c)}",
        );
        assert_eq!(style(&s, "p").background, Some(Color(0x80FF0000)));
        assert_eq!(style(&s, "p").border_color[0], Some(Color(0xFF333333)));
    }

    #[test]
    fn counters() {
        let (doc, t) = styled(
            "<ol><li>a<ol><li>b</li></ol></li><li data-x=q>c</li></ol>",
            "ol{counter-reset:n} li{counter-increment:n} li::before{content:counter(n) '/' attr(data-x)}",
        );
        let all: Vec<_> = doc
            .descendants(Document::ROOT)
            .filter(|n| doc.tag(*n) == Some("li"))
            .map(|n| t.generated(n, Pseudo::Before))
            .collect();
        assert_eq!(all, ["1/", "1/", "2/q"]);
    }

    #[test]
    fn siblings_share_their_style() {
        let (doc, t) = styled(&"<p class=x>a</p>".repeat(1000), ".x{color:red}");
        assert!(t.unique < 10, "{} styles", t.unique);
        assert!(doc.len() > 2000);
    }

    #[test]
    fn exponential_variables_are_stopped() {
        let mut css = String::from(":root{--v0:aaaaaaaaaaaaaaaa;");
        for i in 1..60 {
            css += &format!("--v{i}:var(--v{0}) var(--v{0});", i - 1);
        }
        styled("<p>x", &(css + "} p{color:var(--v59)}"));
    }
}
