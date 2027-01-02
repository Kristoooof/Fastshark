//! Property declarations: parsing, shorthand expansion and application to a
//! [`ComputedStyle`].

use super::anchor::has_edges;
use super::background;
use super::color::{self, Color};
use super::effects;
use super::frame;
use super::grid;
use super::shape::{self, Clip};
use super::syntax::{Cv, parse_values, split_commas, trim, words};
use super::values::{Calc, Lp, UnitContext, length, number};
use super::words as small;
use crate::style::ComputedStyle;
use crate::text::Axes;
use std::sync::Arc;

/// `aspect-ratio`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ratio {
    pub w: f32,
    pub h: f32,
    /// Pictures keep their own.
    pub natural: bool,
}

macro_rules! keywords {
    ($(#[$m:meta])* $name:ident { $($var:ident = $first:literal $(| $kw:literal)*),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name { $($var),+ }
        impl $name {
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($first $(| $kw)* => Some(Self::$var),)+ _ => None }
            }
            pub fn text(self) -> &'static str {
                match self { $(Self::$var => $first),+ }
            }
        }
    };
}

keywords!(Display {
    None = "none",
    Contents = "contents",
    Block = "block",
    FlowRoot = "flow-root",
    Grid = "grid",
    InlineGrid = "inline-grid",
    Inline = "inline",
    Ruby = "ruby",
    RubyText = "ruby-text",
    Math = "math",
    BlockMath = "block math",
    InlineBlock = "inline-block",
    ListItem = "list-item",
    Flex = "flex" | "-webkit-flex" | "-webkit-box" | "-ms-flexbox",
    InlineFlex = "inline-flex" | "-webkit-inline-flex" | "-webkit-inline-box",
    Table = "table",
    InlineTable = "inline-table",
    TableRowGroup = "table-row-group" | "table-header-group" | "table-footer-group",
    TableRow = "table-row",
    TableCell = "table-cell",
    TableCaption = "table-caption",
    TableColumn = "table-column" | "table-column-group",
});
keywords!(Overflow { Visible = "visible", Clip = "clip", Hidden = "hidden", Auto = "auto" | "overlay", Scroll = "scroll" });
keywords!(Position { Static = "static", Relative = "relative", Absolute = "absolute", Fixed = "fixed", Sticky = "sticky" | "-webkit-sticky" });
/// How the mouse looks; the names are those of CSS.
pub type Pointer = &'static str;
pub const POINTERS: [Pointer; 36] = [
    "auto",
    "default",
    "none",
    "pointer",
    "text",
    "vertical-text",
    "context-menu",
    "help",
    "progress",
    "wait",
    "cell",
    "crosshair",
    "alias",
    "copy",
    "move",
    "no-drop",
    "not-allowed",
    "grab",
    "grabbing",
    "all-scroll",
    "col-resize",
    "row-resize",
    "n-resize",
    "e-resize",
    "s-resize",
    "w-resize",
    "ne-resize",
    "nw-resize",
    "se-resize",
    "sw-resize",
    "ew-resize",
    "ns-resize",
    "nesw-resize",
    "nwse-resize",
    "zoom-in",
    "zoom-out",
];

keywords!(/** How colours are mixed with those below. */ Blend {
    Normal = "normal",
    Multiply = "multiply",
    Screen = "screen",
    Overlay = "overlay",
    Darken = "darken",
    Lighten = "lighten",
    Dodge = "color-dodge",
    Burn = "color-burn",
    Hard = "hard-light",
    Soft = "soft-light",
    Difference = "difference",
    Exclusion = "exclusion",
    Hue = "hue",
    Saturation = "saturation",
    Color = "color",
    Luminosity = "luminosity",
    Plus = "plus-lighter",
});

/// Something about several columns.
#[derive(Clone, Debug, PartialEq)]
pub enum ColumnPart {
    Count(Option<u16>),
    Width(Option<Calc>),
    RuleWidth(Calc),
    RuleStyle(BorderStyle),
    RuleColor(Option<Color>),
    Fills(bool),
}

keywords!(/** The bars of a box that can be scrolled. */ Bars { Auto = "auto", Thin = "thin", None = "none" });

/// Something that few boxes have.
#[derive(Clone, Debug, PartialEq)]
pub enum RarePart {
    Bars(Bars),
    /// `overscroll-behavior` sideways, and up and down: what is left of a
    /// scroll does not go on to the box around.
    Contained([Option<bool>; 2]),
    Snap(Option<Snap>),
    SnapAlign([Option<f32>; 2]),
    SnapStop(bool),
    SnapPadding(usize, Calc),
    SnapMargin(usize, Calc),
    Tether(super::anchor::TetherPart),
    /// A field is as large as the text in it.
    Fitted(bool),
}

/// Where the contents may come to rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Snap {
    /// Sideways, and up and down.
    pub axes: [bool; 2],
    /// Not only when it is near.
    pub always: bool,
}

/// A part of the line around a box.
#[derive(Clone, Debug, PartialEq)]
pub enum OutlinePart {
    Width(Calc),
    /// The browser decides how it looks if there is none.
    Style(Option<BorderStyle>),
    Color(Option<Color>),
    Offset(Calc),
}

keywords!(LineStyle { Solid = "solid", Double = "double", Dotted = "dotted", Dashed = "dashed", Wavy = "wavy" });

keywords!(BorderStyle { None = "none" | "hidden", Solid = "solid", Dashed = "dashed", Dotted = "dotted", Double = "double", Inset = "inset", Outset = "outset", Groove = "groove", Ridge = "ridge" });
keywords!(Bidi { Normal = "normal" | "embed" | "plaintext", Isolate = "isolate", Override = "bidi-override" | "isolate-override" });
keywords!(TextAlign { Start = "start", End = "end", Left = "left", Right = "right", Center = "center", /* `<center>`: also moves block children. */ BlockCenter = "-webkit-center", Justify = "justify" });
keywords!(TextTransform { None = "none", Upper = "uppercase", Lower = "lowercase", Capitalize = "capitalize", /* Single letters are variables. */ Math = "math-auto" });
keywords!(WhiteSpace { Normal = "normal" | "wrap", NoWrap = "nowrap", Pre = "pre", PreWrap = "pre-wrap" | "break-spaces", PreLine = "pre-line" });
keywords!(/** What becomes of spaces and line breaks. */ Spaces { Collapse = "collapse", Preserve = "preserve" | "break-spaces", Breaks = "preserve-breaks" });
keywords!(FlexDirection { Row = "row", RowReverse = "row-reverse", Column = "column", ColumnReverse = "column-reverse" });
keywords!(FlexWrap { NoWrap = "nowrap", Wrap = "wrap", WrapReverse = "wrap-reverse" });
keywords!(Align {
    Auto = "auto",
    Normal = "normal",
    Stretch = "stretch",
    Start = "flex-start" | "start" | "self-start" | "left",
    End = "flex-end" | "end" | "self-end" | "right",
    Center = "center",
    /* Of the box it is tied to. */
    AnchorCenter = "anchor-center",
    Baseline = "baseline",
    SpaceBetween = "space-between",
    SpaceAround = "space-around",
    SpaceEvenly = "space-evenly",
});
keywords!(ObjectFit { Fill = "fill", Contain = "contain", Cover = "cover", None = "none", ScaleDown = "scale-down" });
keywords!(Float { None = "none", Left = "left" | "inline-start", Right = "right" | "inline-end" });
keywords!(Clear { None = "none", Left = "left" | "inline-start", Right = "right" | "inline-end", Both = "both" });
keywords!(ListStyle { None = "none", Disc = "disc", Circle = "circle", Square = "square", Decimal = "decimal", LowerAlpha = "lower-alpha" | "lower-latin", UpperAlpha = "upper-alpha" | "upper-latin", LowerRoman = "lower-roman", UpperRoman = "upper-roman", /* A text, or one of `numbers`: see `Word::ListName`. */ Other = "-other-" });

impl WhiteSpace {
    /// The same with another half.
    pub fn with(self, spaces: Option<Spaces>, wraps: Option<bool>) -> WhiteSpace {
        use WhiteSpace::*;
        let own = match self {
            Normal | NoWrap => Spaces::Collapse,
            Pre | PreWrap => Spaces::Preserve,
            PreLine => Spaces::Breaks,
        };
        match (spaces.unwrap_or(own), wraps.unwrap_or(!matches!(self, NoWrap | Pre))) {
            (Spaces::Collapse, true) => Normal,
            (Spaces::Collapse, false) => NoWrap,
            (Spaces::Preserve, true) => PreWrap,
            (Spaces::Preserve, false) => Pre,
            // Without wrapping there is no name for it here.
            (Spaces::Breaks, _) => PreLine,
        }
    }

    pub fn halves(self) -> (&'static str, &'static str) {
        match self {
            WhiteSpace::Normal => ("collapse", "wrap"),
            WhiteSpace::NoWrap => ("collapse", "nowrap"),
            WhiteSpace::Pre => ("preserve", "nowrap"),
            WhiteSpace::PreWrap => ("preserve", "wrap"),
            WhiteSpace::PreLine => ("preserve-breaks", "wrap"),
        }
    }
}

impl Display {
    pub fn is_inline_level(self) -> bool {
        matches!(
            self,
            Display::Inline
                | Display::Math
                | Display::Ruby
                | Display::RubyText
                | Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::InlineTable
        )
    }

    /// Display of a flex item or absolutely positioned box.
    pub fn is_inline(self) -> bool {
        matches!(
            self,
            Display::Inline
                | Display::Ruby
                | Display::RubyText
                | Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::InlineTable
        )
    }

    pub fn blockified(self) -> Display {
        match self {
            Display::Inline | Display::Ruby | Display::RubyText | Display::InlineBlock => Display::Block,
            Display::Math => Display::BlockMath,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            Display::TableRowGroup | Display::TableRow | Display::TableCell | Display::TableCaption => Display::Block,
            d => d,
        }
    }
}

/// `width`-like values. `Auto` doubles as `none` for the `max-*` properties.
#[derive(Clone, Debug, PartialEq)]
pub enum Size<T = Lp> {
    Auto,
    Len(T),
    MinContent,
    MaxContent,
    FitContent,
    /// On the way to `auto`: a length, and how much of the automatic size.
    Mix(T, f32),
}

impl<T> Size<T> {
    pub fn is_auto(&self) -> bool {
        matches!(self, Size::Auto)
    }
}

impl Size<Lp> {
    /// Length, if it is one and its percentage base is known.
    pub fn resolve(&self, base: Option<f32>) -> Option<f32> {
        match self {
            Size::Len(l) => l.resolve_opt(base),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Sub,
    Super,
    Middle,
    Top,
    Bottom,
    /// As high as the letters around.
    TextTop,
    TextBottom,
    Shift(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Factor(f32),
    Px(f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Counting {
    Reset,
    Increment,
    Set,
}

/// A piece of generated text.
#[derive(Clone, Debug, PartialEq)]
pub enum ContentPart {
    Text(Box<str>),
    Attr(Box<str>),
    /// Its name, what stands between those of nested lists if all are meant,
    /// and how it is written.
    Counter(Box<str>, Option<Box<str>>, Box<str>),
    /// The start or end of a quotation, and whether it can be seen.
    Quote(bool, bool),
}

impl ListStyle {
    /// Number `n` in this style, without punctuation. Empty for bullets.
    pub fn format(self, n: i32) -> String {
        let alpha = |base: u8| {
            let mut n = n.max(1) as u32;
            let mut s = Vec::new();
            while n > 0 {
                n -= 1;
                s.push(base + (n % 26) as u8);
                n /= 26;
            }
            s.iter().rev().map(|b| *b as char).collect::<String>()
        };
        match self {
            ListStyle::None | ListStyle::Disc | ListStyle::Circle | ListStyle::Square | ListStyle::Other => {
                String::new()
            }
            ListStyle::Decimal => n.to_string(),
            ListStyle::LowerAlpha => alpha(b'a'),
            ListStyle::UpperAlpha => alpha(b'A'),
            ListStyle::LowerRoman => roman(n).to_lowercase(),
            ListStyle::UpperRoman => roman(n),
        }
    }
}

fn roman(n: i32) -> String {
    if !(1..4000).contains(&n) {
        return n.to_string();
    }
    const T: [(i32, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut n = n;
    let mut s = String::new();
    for (v, r) in T {
        while n >= v {
            s.push_str(r);
            n -= v;
        }
    }
    s
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wide {
    Inherit,
    Initial,
    Unset,
    /// As if the page had said nothing.
    Revert,
}

/// Browsers default to 13px for monospace text instead of 16px.
pub const MONOSPACE_SCALE: f32 = 13.0 / 16.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridList {
    Columns,
    Rows,
    AutoColumns,
    AutoRows,
}

/// Properties of a grid container.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Grid {
    pub columns: grid::Tracks,
    pub rows: grid::Tracks,
    pub auto_columns: grid::Tracks,
    pub auto_rows: grid::Tracks,
    pub areas: grid::Areas,
    pub flow_column: bool,
    pub dense: bool,
}

/// One longhand declaration.
#[derive(Clone, Debug, PartialEq)]
pub enum Property {
    Display(Display),
    Position(Position),
    BorderBox(bool),
    /// Sideways, and up and down.
    Overflow([Option<Overflow>; 2]),
    Hidden(bool),
    Untouchable(bool),
    /// `user-select: none`
    Unselectable(bool),
    /// The usual look of a control is not wanted.
    Plain(bool),
    Opacity(f32),
    ZIndex(Option<i32>),
    /// Which of `CONTEXTS`, whether it makes a stacking context, and whether it
    /// contains even what is fixed.
    Context(u8, bool, bool),
    Zoom(f32),
    Width(Size<Calc>),
    Height(Size<Calc>),
    MinWidth(Size<Calc>),
    MinHeight(Size<Calc>),
    MaxWidth(Size<Calc>),
    MaxHeight(Size<Calc>),
    AspectRatio(Option<Ratio>),
    Margin(usize, Size<Calc>),
    Padding(usize, Calc),
    Inset(usize, Size<Calc>),
    BorderWidth(usize, Calc),
    BorderStyle(usize, BorderStyle),
    BorderColor(usize, Option<Color>),
    Radius(usize, Calc),
    BorderCollapse(bool),
    BorderSpacing(Box<[Calc; 2]>),
    Color(Option<Color>),
    Background(Option<Color>),
    Layers {
        mask: bool,
        part: background::Part,
    },
    ObjectFit(ObjectFit),
    ObjectPosition(Box<(Calc, Calc)>),
    /// One that [`crate::svg::property`] knows.
    Svg(&'static str, Arc<str>),
    FontFamily(Arc<str>),
    FontSize(Calc),
    FontSizeKeyword(f32),
    /// Smaller with every step of `math-depth`.
    FontSizeMath,
    FontWeight(Weight),
    FontWidth(f32),
    FontAxes(Axes),
    Italic(bool),
    LineHeight(LineHeightValue),
    LetterSpacing(Calc),
    Rtl(bool),
    Bidi(Bidi),
    /// A property of the left or right side, meant for the start or end of a
    /// line and so for the other side where text runs from right to left.
    Flow(Box<Property>),
    TextAlign(TextAlign),
    TextIndent(Calc),
    /// Below, above and through the letters.
    Underline([bool; 3]),
    TextTransform(TextTransform),
    WhiteSpace(WhiteSpace),
    VerticalAlign(VerticalAlign),
    VerticalShift(Calc),
    BreakWord(bool),
    ListStyle(ListStyle),
    FlexDirection(FlexDirection),
    FlexWrap(FlexWrap),
    Grow(f32),
    Shrink(f32),
    Basis(Size<Calc>),
    Order(i32),
    JustifyContent(Align),
    AlignItems(Align),
    AlignSelf(Align),
    AlignContent(Align),
    RowGap(Calc),
    ColumnGap(Calc),
    Content(Option<Arc<[ContentPart]>>),
    Counters {
        kind: Counting,
        list: Arc<[(Box<str>, i32)]>,
    },
    Balance(bool),
    /// The two halves of `white-space`.
    Spaces(Spaces),
    Wraps(bool),
    /// See `super::words`.
    Word(small::Word, small::Raw),
    /// `font` sets back what it cannot say.
    PlainFont,
    Ellipsis(bool),
    LineClamp(Option<u16>),
    Shadows(Arc<[effects::Shadow<Calc>]>),
    TextShadows(Arc<[effects::Shadow<Calc>]>),
    Outline(OutlinePart),
    Frame(Box<frame::FramePart>),
    Rare(RarePart),
    ListInside(bool),
    /// `interpolate-size`
    MixesAuto(bool),
    BarColors(Option<(Color, Color)>),
    Columns(ColumnPart),
    Accent(Option<Color>),
    LineColor(Option<Color>),
    LineLook(LineStyle),
    /// Automatic if there is none.
    LineWidth(Option<Calc>),
    UnderlineOffset(Option<Calc>),
    Letters(Option<Color>),
    SpansColumns(bool),
    StartsColumn(bool),
    Unbroken(bool),
    Pointer(Pointer),
    Glides(bool),
    Blend(Blend),
    Backdrop(Arc<[effects::Filter<Calc>]>),
    Container(Option<bool>),
    ContainerNames(Option<Arc<[Box<str>]>>),
    Filters(Arc<[effects::Filter<Calc>]>),
    Transform(Box<effects::TransformPart>),
    Motion(super::motion::MotionPart),
    ClipPath(Option<Box<Clip<Calc>>>),
    ShapeOutside(Option<Box<Clip<Calc>>>),
    ClipText(bool),
    HideContent(bool),
    Float(Float),
    Clear(Clear),
    GridTracks(GridList, grid::Tracks<Calc>),
    GridAreas(grid::Areas),
    GridFlow {
        column: bool,
        dense: bool,
    },
    /// Column start, column end, row start, row end.
    GridLine(usize, grid::Line),
    JustifyItems(Align),
    JustifySelf(Align),
    Wide(&'static str, Wide),
    /// Custom property `--name: value`.
    Custom(Box<str>, Arc<str>),
    /// Holds `var()`; parsed once the custom properties are known.
    Unresolved(Box<str>, Box<str>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weight {
    Absolute(u16),
    Bolder,
    Lighter,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LineHeightValue {
    Normal,
    Factor(f32),
    Len(Calc),
}

/// Large style sheets have a hundred thousand of these.
#[derive(Clone, Debug)]
pub struct Declaration {
    pub property: Property,
    pub important: bool,
}

/// Longhands grouped by shorthand; also the list of names `inherit` & co. accept.
#[rustfmt::skip]
const GROUPS: &[(&str, &[&str])] = &[
    ("margin", &["margin-top", "margin-right", "margin-bottom", "margin-left"]),
    ("padding", &["padding-top", "padding-right", "padding-bottom", "padding-left"]),
    ("inset", &["top", "right", "bottom", "left"]),
    ("border", &["border-width", "border-style", "border-color"]),
    ("background", &["background-color", "background-image"]),
    ("font", &["font-family", "font-size", "font-weight", "font-style", "font-stretch", "font-variation-settings", "line-height"]),
    ("flex", &["flex-grow", "flex-shrink", "flex-basis"]),
    ("flex-flow", &["flex-direction", "flex-wrap"]),
    ("gap", &["row-gap", "column-gap"]),
    ("list-style", &["list-style-type", "list-style-position"]),
    ("animation", &["animation-name", "animation-duration", "animation-delay", "animation-timing-function",
                   "animation-iteration-count", "animation-direction", "animation-fill-mode", "animation-play-state",
                   "animation-composition", "animation-timeline", "animation-range"]),
    ("transition", &["transition-property", "transition-duration", "transition-delay", "transition-timing-function"]),
    ("text-decoration", &["text-decoration-line", "text-decoration-color", "text-decoration-style", "text-decoration-thickness"]),
    ("overflow", &["overflow-x", "overflow-y"]),
    ("", &["display", "position", "box-sizing", "visibility", "pointer-events", "user-select", "-webkit-user-select", "counter-reset", "counter-increment", "counter-set", "opacity", "z-index", "isolation", "will-change", "contain", "perspective", "transform-style", "mix-blend-mode", "backdrop-filter", "width", "height", "min-width",
           "min-height", "max-width", "max-height", "aspect-ratio", "border-radius", "border-collapse",
           "border-spacing", "color", "letter-spacing", "text-wrap", "text-align", "text-indent", "text-transform", "white-space",
           "vertical-align", "overflow-wrap", "order", "justify-content", "align-items", "align-self",
           "align-content", "content", "mask-image", "object-fit",
           "box-shadow", "text-underline-offset", "accent-color", "-webkit-text-fill-color", "text-shadow", "outline", "cursor", "columns", "column-span", "break-before", "break-inside", "appearance", "-webkit-appearance", "container-type", "container-name", "scroll-behavior", "scrollbar-width", "scrollbar-color", "scroll-snap-type", "scroll-snap-align", "overscroll-behavior", "anchor-name", "field-sizing", "border-image", "filter", "transform", "clip-path", "shape-outside", "float", "clear", "grid-template", "grid-area", "justify-items", "justify-self"]),
];

/// The names under which `inherit` & co. find what only has another name or is
/// a part of something here.
pub fn physical(name: &str) -> &[&'static str] {
    const SIDE: [&str; 4] = ["border-top", "border-right", "border-bottom", "border-left"];
    let border = |what: &str| -> &'static [&'static str] {
        match what {
            "border-top" | "border-block-start" => &["border-top-width", "border-top-style", "border-top-color"],
            "border-right" | "border-inline-end" => &["border-right-width", "border-right-style", "border-right-color"],
            "border-bottom" | "border-block-end" => {
                &["border-bottom-width", "border-bottom-style", "border-bottom-color"]
            }
            _ => &["border-left-width", "border-left-style", "border-left-color"],
        }
    };
    match name {
        "inset-inline-start" => &["left"],
        "inset-inline-end" => &["right"],
        "inset-block-start" => &["top"],
        "inset-block-end" => &["bottom"],
        "inset-inline" => &["left", "right"],
        "inset-block" => &["top", "bottom"],
        "margin-inline-start" => &["margin-left"],
        "margin-inline-end" => &["margin-right"],
        "margin-block-start" => &["margin-top"],
        "margin-block-end" => &["margin-bottom"],
        "margin-inline" => &["margin-left", "margin-right"],
        "margin-block" => &["margin-top", "margin-bottom"],
        "padding-inline-start" => &["padding-left"],
        "padding-inline-end" => &["padding-right"],
        "padding-block-start" => &["padding-top"],
        "padding-block-end" => &["padding-bottom"],
        "padding-inline" => &["padding-left", "padding-right"],
        "padding-block" => &["padding-top", "padding-bottom"],
        "inline-size" => &["width"],
        "block-size" => &["height"],
        "min-inline-size" => &["min-width"],
        "min-block-size" => &["min-height"],
        "max-inline-size" => &["max-width"],
        "max-block-size" => &["max-height"],
        "border-inline-start-width" => &["border-left-width"],
        "border-inline-end-width" => &["border-right-width"],
        "border-block-start-width" => &["border-top-width"],
        "border-block-end-width" => &["border-bottom-width"],
        "border-inline-start-style" => &["border-left-style"],
        "border-inline-end-style" => &["border-right-style"],
        "border-block-start-style" => &["border-top-style"],
        "border-block-end-style" => &["border-bottom-style"],
        "border-inline-start-color" => &["border-left-color"],
        "border-inline-end-color" => &["border-right-color"],
        "border-block-start-color" => &["border-top-color"],
        "border-block-end-color" => &["border-bottom-color"],
        "border-inline-width" => &["border-left-width", "border-right-width"],
        "border-block-width" => &["border-top-width", "border-bottom-width"],
        "border-inline-style" => &["border-left-style", "border-right-style"],
        "border-block-style" => &["border-top-style", "border-bottom-style"],
        "border-inline-color" => &["border-left-color", "border-right-color"],
        "border-block-color" => &["border-top-color", "border-bottom-color"],
        "border-inline" => &[
            "border-left-width",
            "border-left-style",
            "border-left-color",
            "border-right-width",
            "border-right-style",
            "border-right-color",
        ],
        "border-block" => &[
            "border-top-width",
            "border-top-style",
            "border-top-color",
            "border-bottom-width",
            "border-bottom-style",
            "border-bottom-color",
        ],
        "border-block-start" | "border-block-end" | "border-inline-start" | "border-inline-end" => border(name),
        "border-start-start-radius" => &["border-top-left-radius"],
        "border-start-end-radius" => &["border-top-right-radius"],
        "border-end-end-radius" => &["border-bottom-right-radius"],
        "border-end-start-radius" => &["border-bottom-left-radius"],
        "word-wrap" => &["overflow-wrap"],
        "font-width" => &["font-stretch"],
        "grid-gap" => &["row-gap", "column-gap"],
        "grid-row-gap" => &["row-gap"],
        "grid-column-gap" => &["column-gap"],
        "page-break-inside" => &["break-inside"],
        "text-wrap-style" => &["text-wrap"],
        n if SIDE.contains(&n) => border(n),
        _ => &[],
    }
}

/// Longhands that are copied on their own, though they are written together
/// here most of the time.
const ALONE: [&str; 16] = [
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
];

fn wide(name: &str, w: Wide, out: &mut Vec<Property>) {
    for n in physical(name) {
        out.push(Property::Wide(n, w));
    }
    if let Some(n) = ALONE.iter().find(|n| **n == name) {
        out.push(Property::Wide(n, w));
    }
    let short = match name {
        "font-variant" => "font-variant-",
        "font-synthesis" => "font-synthesis-",
        "text-emphasis" => "text-emphasis-",
        "text-box" => "text-box-",
        "text-decoration-inset" => "-decoration-inset-",
        "shape-outside" => "-shape-image-",
        "-webkit-text-stroke" => "-webkit-text-stroke-",
        _ => name,
    };
    let is_meant = |n: &str| name == "all" || n == name || short != name && n.starts_with(short);
    out.extend(small::names().filter(|n| is_meant(n)).map(|n| Property::Wide(n, w)));
    if name == "all" {
        for (_, l) in GROUPS {
            out.extend(l.iter().map(|l| Property::Wide(l, w)));
        }
    }
    for (short, longs) in GROUPS {
        if *short == name {
            out.extend(longs.iter().map(|l| Property::Wide(l, w)));
        } else if let Some(l) = longs.iter().find(|l| **l == name) {
            out.push(Property::Wide(l, w));
        }
    }
}

pub fn mixes_current_color(value: &str) -> bool {
    value.contains("color-mix(") && value.to_ascii_lowercase().contains("currentcolor")
}

/// Parses one declaration into longhands. Empty means unknown or invalid.
/// Old names that pages still carry around, as the compatibility standard
/// lists them.
pub fn without_prefix(name: &str) -> &str {
    let Some(n) = name.strip_prefix("-webkit-") else { return name };
    match n {
        "padding-start" => "padding-inline-start",
        "padding-end" => "padding-inline-end",
        "padding-before" => "padding-block-start",
        "padding-after" => "padding-block-end",
        "margin-start" => "margin-inline-start",
        "margin-end" => "margin-inline-end",
        "margin-before" => "margin-block-start",
        "margin-after" => "margin-block-end",
        "border-start" => "border-inline-start",
        "border-end" => "border-inline-end",
        "mask-box-image" => "mask-border",
        n if n.starts_with("animation")
            || n.starts_with("transition")
            || n.starts_with("column")
            || n.starts_with("flex")
            || n.starts_with("border-") && n.ends_with("radius")
            || n.starts_with("mask-") && n != "mask-composite"
            || matches!(
                n,
                "order"
                    | "align-items"
                    | "align-self"
                    | "align-content"
                    | "justify-content"
                    | "box-sizing"
                    | "box-shadow"
                    | "background-size"
                    | "background-clip"
                    | "background-origin"
                    | "border-image"
                    | "line-clamp"
                    | "mask"
                    | "filter"
                    | "backdrop-filter"
                    | "transform"
                    | "transform-origin"
                    | "transform-style"
                    | "perspective"
                    | "perspective-origin"
                    | "backface-visibility"
                    | "clip-path"
                    | "opacity"
                    | "appearance"
                    | "user-select"
                    | "text-decoration"
                    | "text-size-adjust"
                    | "writing-mode"
                    | "shape-outside"
            ) =>
        {
            n
        }
        _ => name,
    }
}

pub fn parse_declaration(name: &str, value: &str) -> Vec<Property> {
    let mut out = Vec::new();
    let name = without_prefix(name);
    if name.starts_with("--") {
        out.push(Property::Custom(name.into(), value.trim().into()));
        return out;
    }
    // Mixing with `currentcolor` has to wait until that colour is known.
    if value.contains("var(") || mixes_current_color(value) || color::depends_on_scheme(name, value) {
        out.push(Property::Unresolved(name.into(), value.into()));
        return out;
    }
    if name == "marker" {
        return ["marker-start", "marker-mid", "marker-end"].iter().flat_map(|n| parse_declaration(n, value)).collect();
    }
    // Another name for the same, or with other words.
    match name {
        "overflow-inline" => return parse_declaration("overflow-x", value),
        "overflow-block" => return parse_declaration("overflow-y", value),
        "page-break-before" | "page-break-after" => {
            let known = ["auto", "always", "avoid", "left", "right", "inherit", "initial", "unset", "revert"];
            let Some(v) = known.iter().find(|k| value.trim().eq_ignore_ascii_case(k)) else { return out };
            return parse_declaration(&name[5..], if *v == "always" { "page" } else { v });
        }
        _ => {}
    }
    if let Some(name) = crate::svg::property(name, value) {
        out.extend(crate::svg::value(name, value).map(|v| Property::Svg(name, v)));
        return out;
    }
    let v = parse_values(value);
    if let [Cv::Ident(k)] = v.as_slice() {
        let w = match k.to_ascii_lowercase().as_str() {
            "inherit" => Some(Wide::Inherit),
            "initial" => Some(Wide::Initial),
            "unset" | "revert-layer" => Some(Wide::Unset),
            "revert" => Some(Wide::Revert),
            _ => None,
        };
        if let Some(w) = w {
            wide(name, w, &mut out);
            return out;
        }
    }
    if parse_into(name, &v, &mut out).is_none() {
        out.clear();
    }
    let corner = name.starts_with("border-") && name.ends_with("-radius") && !name.contains("left");
    if name.contains("inline") || corner && (name.contains("start") || name.contains("end")) {
        for p in &mut out {
            if p.has_side() {
                *p = Property::Flow(Box::new(p.clone()));
            }
        }
    }
    out
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

fn keyword(v: &Cv) -> Option<String> {
    v.ident().map(str::to_ascii_lowercase)
}

fn size(v: &Cv) -> Option<Size<Calc>> {
    if let Some(k) = v.ident() {
        return Some(match k.to_ascii_lowercase().as_str() {
            "auto" | "none" => Size::Auto,
            "min-content" | "-webkit-min-content" | "-moz-min-content" => Size::MinContent,
            "max-content" | "-webkit-max-content" | "-moz-max-content" | "intrinsic" => Size::MaxContent,
            "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => Size::FitContent,
            "-webkit-fill-available" | "stretch" | "-moz-available" => Size::Auto,
            _ => return None,
        });
    }
    match v {
        Cv::Func(n, _) if n == "fit-content" => Some(Size::FitContent),
        _ => length(v).map(Size::Len),
    }
}

/// Expands 1–4 values to top/right/bottom/left.
fn sides<T: Clone>(v: Vec<T>) -> Option<[T; 4]> {
    let g = |i: usize| v.get(i).cloned();
    let t = g(0)?;
    if v.len() > 4 {
        return None;
    }
    let r = g(1).unwrap_or_else(|| t.clone());
    let b = g(2).unwrap_or_else(|| t.clone());
    let l = g(3).unwrap_or_else(|| r.clone());
    Some([t, r, b, l])
}

fn border_width(v: &Cv) -> Option<Calc> {
    match v.ident() {
        Some("thin") => Some(Calc::Px(1.0)),
        Some("medium") => Some(Calc::Px(3.0)),
        Some("thick") => Some(Calc::Px(5.0)),
        Some(_) => None,
        None => length(v),
    }
}

fn container_type(k: &str) -> Option<Option<bool>> {
    match k {
        "normal" | "scroll-state" => Some(None),
        "inline-size" => Some(Some(false)),
        "size" => Some(Some(true)),
        _ => None,
    }
}

fn container_names(w: &[&Cv]) -> Option<Option<Arc<[Box<str>]>>> {
    if matches!(w, [c] if c.is("none")) {
        return Some(None);
    }
    w.iter().map(|c| c.ident().map(Into::into)).collect::<Option<Vec<_>>>().map(|v| Some(v.into()))
}

fn outline_style(k: &str) -> Option<Option<BorderStyle>> {
    if k == "auto" { Some(None) } else { BorderStyle::parse(k).map(Some) }
}

fn outline_color(c: &Cv) -> Option<Option<Color>> {
    if c.is("invert") || c.is("-webkit-focus-ring-color") { Some(None) } else { color::parse(c) }
}

fn border(w: &[&Cv], sides: std::ops::Range<usize>, out: &mut Vec<Property>) -> Option<()> {
    let (mut width, mut style, mut color) = (Calc::Px(3.0), BorderStyle::None, None);
    for c in w {
        if let Some(bw) = border_width(c) {
            width = bw;
        } else if let Some(s) = keyword(c).and_then(|k| BorderStyle::parse(&k)) {
            style = s;
        } else {
            color = color::parse(c)?;
        }
    }
    for i in sides {
        out.push(Property::BorderWidth(i, width.clone()));
        out.push(Property::BorderStyle(i, style));
        out.push(Property::BorderColor(i, color));
    }
    Some(())
}

fn family(v: &[Cv]) -> Option<Property> {
    let mut list = String::new();
    for f in split_commas(v) {
        let name = match f {
            [Cv::Str(s)] => s.clone(),
            _ => words(f).iter().map(|c| c.ident()).collect::<Option<Vec<_>>>()?.join(" "),
        };
        if name.is_empty() {
            return None;
        }
        if !list.is_empty() {
            list.push(',');
        }
        list.push_str(&name.to_lowercase());
    }
    Some(Property::FontFamily(list.into()))
}

/// The address of a picture in front of a list item.
fn list_image(v: &Cv) -> Option<Arc<str>> {
    if v.is("none") {
        return Some("none".into());
    }
    match background::image(v)? {
        background::Image::Url(u) => Some(u),
        // Painted by the browser itself, which is only done for boxes.
        _ => Some("none".into()),
    }
}

/// A mark in front of a list item, which may be any text or have any name.
fn list_style(v: &Cv) -> Option<[Property; 2]> {
    let (style, name) = match v {
        Cv::Str(s) => (ListStyle::Other, format!("\"{}\"", s.replace('"', "\\\""))),
        v => match ListStyle::parse(&keyword(v)?) {
            Some(ListStyle::Other) => return None,
            Some(s) => (s, "none".into()),
            None => (ListStyle::Other, v.ident()?.into()),
        },
    };
    Some([Property::ListStyle(style), Property::Word(small::Word::ListName, small::Raw::Text(name.into()))])
}

fn font_size(v: &Cv) -> Option<Property> {
    let Some(k) = v.ident() else { return length(v).map(Property::FontSize) };
    Some(match k.to_ascii_lowercase().as_str() {
        "xx-small" => Property::FontSizeKeyword(9.0),
        "x-small" => Property::FontSizeKeyword(10.0),
        "small" => Property::FontSizeKeyword(13.0),
        "medium" => Property::FontSizeKeyword(16.0),
        "large" => Property::FontSizeKeyword(18.0),
        "x-large" => Property::FontSizeKeyword(24.0),
        "xx-large" => Property::FontSizeKeyword(32.0),
        "xxx-large" => Property::FontSizeKeyword(48.0),
        "math" => Property::FontSizeMath,
        "smaller" => Property::FontSize(Calc::Unit(1.0 / 1.2, super::values::Unit::Em)),
        "larger" => Property::FontSize(Calc::Unit(1.2, super::values::Unit::Em)),
        _ => return None,
    })
}

fn font_weight(v: &Cv) -> Option<Weight> {
    match v {
        Cv::Ident(k) => Some(match k.to_ascii_lowercase().as_str() {
            "normal" => Weight::Absolute(400),
            "bold" => Weight::Absolute(700),
            "bolder" => Weight::Bolder,
            "lighter" => Weight::Lighter,
            _ => return None,
        }),
        _ => number(v).filter(|n| (1.0..=1000.0).contains(n)).map(|n| Weight::Absolute(n as u16)),
    }
}

fn line_height(v: &Cv) -> Option<LineHeightValue> {
    if v.is("normal") {
        return Some(LineHeightValue::Normal);
    }
    number(v).map(LineHeightValue::Factor).or_else(|| length(v).map(LineHeightValue::Len))
}

/// `font-stretch` in percent.
pub(super) fn font_width(v: &Cv) -> Option<f32> {
    const NAMES: [(&str, f32); 9] = [
        ("ultra-condensed", 50.0),
        ("extra-condensed", 62.5),
        ("condensed", 75.0),
        ("semi-condensed", 87.5),
        ("normal", 100.0),
        ("semi-expanded", 112.5),
        ("expanded", 125.0),
        ("extra-expanded", 150.0),
        ("ultra-expanded", 200.0),
    ];
    match v {
        Cv::Percent(p) => Some(*p).filter(|p| *p >= 0.0),
        v => NAMES.iter().find(|n| v.is(n.0)).map(|n| n.1),
    }
}

/// `"wdth" 25, "wght" 600`: the settings of variable fonts.
fn font_axes(v: &[Cv]) -> Option<Axes> {
    if matches!(v, [c] if c.is("normal")) {
        return Some(Axes::default());
    }
    let one = |v: &[Cv]| match *words(v) {
        [Cv::Str(name), n] => Some((u32::from_be_bytes(name.as_bytes().try_into().ok()?), number(n)?.to_bits())),
        _ => None,
    };
    split_commas(v).map(one).collect()
}

fn font(v: &[Cv], out: &mut Vec<Property>) -> Option<()> {
    let first_family = v.iter().position(|c| *c == Cv::Comma).unwrap_or(v.len());
    let head = &v[..first_family];
    let mut items = head.iter().enumerate().filter(|(_, c)| **c != Cv::Space);
    if let [c] = &*words(v)
        && ["caption", "icon", "menu", "message-box", "small-caption", "status-bar"].iter().any(|k| c.is(k))
    {
        // What the system uses for its own windows.
        let size = if cfg!(windows) { 12.0 } else { 13.333 };
        out.extend([Property::PlainFont, Property::FontFamily("system-ui".into()), Property::FontSize(Calc::Px(size))]);
        out.extend([Property::FontWeight(Weight::Absolute(400)), Property::Italic(false), Property::FontWidth(100.0)]);
        out.push(Property::LineHeight(LineHeightValue::Normal));
        return Some(());
    }
    let (mut weight, mut italic, mut width, mut caps) = (Weight::Absolute(400), false, 100.0, false);
    let (size_at, size_prop) = loop {
        let (i, c) = items.next()?;
        if matches!(c.ident(), Some("italic" | "oblique")) {
            italic = true;
        } else if let Some(w) = font_weight(c) {
            weight = w;
        } else if let Some(w) = font_width(c).filter(|_| c.ident().is_some()) {
            width = w;
        } else if let Some(s) = font_size(c) {
            break (i, s);
        } else if c.is("small-caps") {
            caps = true;
        } else {
            return None;
        }
    };
    let mut rest = trim(&v[size_at + 1..]);
    let first = out.len();
    out.push(Property::PlainFont);
    out.extend(caps.then(|| Property::Word(small::Word::Caps, small::Raw::Text("small-caps".into()))));
    let mut lh = LineHeightValue::Normal;
    if let [Cv::Slash, tail @ ..] = rest {
        let tail = trim(tail);
        lh = line_height(tail.first()?)?;
        rest = trim(&tail[1..]);
    }
    out.push(family(rest)?);
    out.push(size_prop);
    out.push(Property::FontWeight(weight));
    out.push(Property::Italic(italic));
    out.push(Property::FontWidth(width));
    out.push(Property::FontAxes(Axes::default()));
    out.push(Property::LineHeight(lh));
    // The usual ones first.
    out[first..].rotate_left(1 + usize::from(caps));
    Some(())
}

fn column_count(v: &Cv) -> Option<Option<u16>> {
    if v.is("auto") {
        return Some(None);
    }
    number(v).filter(|n| *n >= 1.0 && n.fract() == 0.0).map(|n| Some(n.min(1000.0) as u16))
}

fn column_width(v: &Cv) -> Option<Option<Calc>> {
    if v.is("auto") { Some(None) } else { length(v).map(Some) }
}

fn gap(v: &Cv) -> Option<Calc> {
    if v.is("normal") { Some(Calc::Px(0.0)) } else { length(v) }
}

fn align(w: &[&Cv]) -> Option<Align> {
    // `first baseline`, `safe center`…: the last word decides.
    Align::parse(&keyword(w.last()?)?)
}

/// `inline-start-width` → left side, `width`. Text runs left to right here.
fn logical_border(rest: &str) -> Option<(&'static [usize], &str)> {
    const TABLE: [(&str, &[usize]); 6] = [
        ("inline-start", &[3]),
        ("inline-end", &[1]),
        ("block-start", &[0]),
        ("block-end", &[2]),
        ("inline", &[3, 1]),
        ("block", &[0, 2]),
    ];
    let (name, sides) = TABLE.iter().find(|(n, _)| rest.starts_with(n))?;
    let what = &rest[name.len()..];
    let what = if what.is_empty() { what } else { what.strip_prefix('-')? };
    matches!(what, "" | "width" | "style" | "color").then_some((*sides, what))
}

fn parse_into(name: &str, v: &[Cv], out: &mut Vec<Property>) -> Option<()> {
    let w = words(v);
    let first = *w.first()?;
    if has_edges(v) && !(matches!(name, "top" | "right" | "bottom" | "left") || name.starts_with("inset")) {
        return None;
    }
    let kw = keyword(first);
    let k = kw.as_deref();
    let one = if w.len() == 1 { Some(first) } else { None };
    if let Some(side) = name.strip_prefix("margin-").and_then(|s| SIDES.iter().position(|x| *x == s)) {
        out.push(Property::Margin(side, size(one?)?));
        return Some(());
    }
    if let Some(side) = name.strip_prefix("padding-").and_then(|s| SIDES.iter().position(|x| *x == s)) {
        out.push(Property::Padding(side, length(one?)?));
        return Some(());
    }
    if let Some(side) = SIDES.iter().position(|x| *x == name) {
        out.push(Property::Inset(side, size(one?)?));
        return Some(());
    }
    if let Some(rest) = name.strip_prefix("border-") {
        let (side, what) = rest.split_once('-').unwrap_or((rest, ""));
        if let Some(i) = SIDES.iter().position(|x| *x == side) {
            match what {
                "" => border(&w, i..i + 1, out)?,
                "width" => out.push(Property::BorderWidth(i, border_width(one?)?)),
                "style" => out.push(Property::BorderStyle(i, BorderStyle::parse(k?)?)),
                "color" => out.push(Property::BorderColor(i, color::parse(one?)?)),
                "left-radius" | "right-radius" => {
                    let corner = match (side, what) {
                        ("top", "left-radius") => 0,
                        ("top", _) => 1,
                        ("bottom", "right-radius") => 2,
                        _ => 3,
                    };
                    out.push(Property::Radius(corner, length(first)?));
                }
                _ => return None,
            }
            return Some(());
        }
    }
    if let Some(rest) = name.strip_prefix("border-")
        && let Some((sides, what)) = logical_border(rest)
    {
        for i in sides {
            match what {
                "" => border(&w, *i..*i + 1, out)?,
                "width" => out.push(Property::BorderWidth(*i, border_width(first)?)),
                "style" => out.push(Property::BorderStyle(*i, BorderStyle::parse(k?)?)),
                _ => out.push(Property::BorderColor(*i, color::parse(first)?)),
            }
        }
        return Some(());
    }
    let p = match name {
        "border-start-start-radius" => Property::Radius(0, length(first)?),
        "border-start-end-radius" => Property::Radius(1, length(first)?),
        "border-end-end-radius" => Property::Radius(2, length(first)?),
        "border-end-start-radius" => Property::Radius(3, length(first)?),
        "inset-inline-start" => Property::Inset(3, size(one?)?),
        "inset-inline-end" => Property::Inset(1, size(one?)?),
        "inset-block-start" => Property::Inset(0, size(one?)?),
        "inset-block-end" => Property::Inset(2, size(one?)?),
        "display" if w.len() == 2 && w.iter().any(|c| c.is("math")) => {
            let is_line = w.iter().any(|c| c.is("inline"));
            if !is_line && !w.iter().any(|c| c.is("block")) {
                return None;
            }
            Property::Display(if is_line { Display::Math } else { Display::BlockMath })
        }
        "display" => Property::Display(Display::parse(k?)?),
        "position" => Property::Position(Position::parse(k?)?),
        "box-sizing" => Property::BorderBox(k? == "border-box"),
        "overflow" | "overflow-x" | "overflow-y" => {
            let x = Overflow::parse(&keyword(first)?)?;
            let y = w.get(1).map_or(Some(x), |c| Overflow::parse(&keyword(c)?))?;
            Property::Overflow([(name != "overflow-y").then_some(x), (name != "overflow-x").then_some(y)])
        }
        n if (n.contains("animation") || n.contains("transition") || n.contains("timeline"))
            && !n.starts_with("view-transition") =>
        {
            let parts = super::motion::parse(n.strip_prefix("-webkit-").unwrap_or(n), v)?;
            out.extend(parts.into_iter().map(Property::Motion));
            return Some(());
        }
        "visibility" => Property::Hidden(k? != "visible"),
        "pointer-events" => Property::Untouchable(k? == "none"),
        "appearance" | "-webkit-appearance" => Property::Plain(k? == "none"),
        "user-select" | "-webkit-user-select" => Property::Unselectable(k? == "none"),
        "opacity" => Property::Opacity(match one? {
            Cv::Percent(p) => p / 100.0,
            v => number(v)?,
        }),
        "zoom" => Property::Zoom(match one? {
            Cv::Percent(p) => p / 100.0,
            v if v.is("normal") => 1.0,
            v => number(v)?,
        })
        .filter_zoom()?,
        "contain-intrinsic-width"
        | "contain-intrinsic-height"
        | "contain-intrinsic-inline-size"
        | "contain-intrinsic-block-size"
        | "contain-intrinsic-size" => {
            // `auto` remembers a size, but nothing is ever left out here.
            let all: Vec<&Cv> = w.iter().copied().filter(|c| !c.is("auto")).collect();
            let raw = |c: &Cv| match c {
                c if c.is("none") => Some(small::Raw::Text("none".into())),
                c => length(c).map(small::Raw::Length),
            };
            let (a, b) = (raw(all.first()?)?, all.get(1).map_or_else(|| raw(all[0]), |c| raw(c))?);
            if !matches!(name, "contain-intrinsic-height" | "contain-intrinsic-block-size") {
                out.push(Property::Word(small::Word::ContainWidth, a.clone()));
            }
            if !matches!(name, "contain-intrinsic-width" | "contain-intrinsic-inline-size") {
                out.push(Property::Word(small::Word::ContainHeight, if name.ends_with("-size") { b } else { a }));
            }
            return Some(());
        }
        "view-transition-name" => {
            out.extend(small::parse(name, &w)?.into_iter().map(|(w, r)| Property::Word(w, r)));
            // The document has this name, and needs nothing of the sort.
            Property::Context(7, k.is_none_or(|k| k != "none" && k != "root"), false)
        }
        "isolation" => Property::Context(0, k? == "isolate", false),
        "will-change" => {
            out.extend(small::parse(name, &w)?.into_iter().map(|(w, r)| Property::Word(w, r)));
            let any = |names: &[&str]| v.iter().any(|c| keyword(c).is_some_and(|k| names.contains(&&*k)));
            let contains =
                any(&["transform", "translate", "rotate", "scale", "perspective", "filter", "backdrop-filter"]);
            let stacks = any(&["opacity", "z-index", "clip-path", "mask", "mask-image", "isolation", "mix-blend-mode"]);
            Property::Context(1, contains || stacks, contains)
        }
        "contain" => {
            out.extend(small::parse(name, &w)?.into_iter().map(|(w, r)| Property::Word(w, r)));
            let names = ["layout", "paint", "strict", "content"];
            let contains = v.iter().any(|c| keyword(c).is_some_and(|k| names.contains(&&*k)));
            Property::Context(2, contains, contains)
        }
        "mix-blend-mode" => {
            let b = Blend::parse(k?)?;
            out.push(Property::Blend(b));
            Property::Context(3, b != Blend::Normal, false)
        }
        "backdrop-filter" | "-webkit-backdrop-filter" => {
            let l = effects::filters(&w)?;
            let any = !l.is_empty();
            out.push(Property::Backdrop(l.into()));
            Property::Context(4, any, any)
        }
        "z-index" => Property::ZIndex(if k == Some("auto") { None } else { Some(number(one?)? as i32) }),
        "width" | "inline-size" => Property::Width(size(one?)?),
        "height" | "block-size" => Property::Height(size(one?)?),
        "min-width" | "min-inline-size" => Property::MinWidth(size(one?)?),
        "min-height" | "min-block-size" => Property::MinHeight(size(one?)?),
        "max-width" | "max-inline-size" => Property::MaxWidth(size(one?)?),
        "max-height" | "max-block-size" => Property::MaxHeight(size(one?)?),
        "aspect-ratio" => {
            let n: Vec<f32> = w.iter().filter_map(|c| number(c)).collect();
            let natural = w.iter().any(|c| keyword(c).is_some_and(|k| k == "auto"));
            Property::AspectRatio(match n.as_slice() {
                [a] => Some(Ratio { w: *a, h: 1.0, natural }),
                [a, b] => Some(Ratio { w: *a, h: *b, natural }),
                _ => None,
            })
        }
        "margin" | "inset" => {
            let s = sides(w.iter().map(|c| size(c)).collect::<Option<Vec<_>>>()?)?;
            for (i, s) in s.into_iter().enumerate() {
                out.push(if name == "margin" { Property::Margin(i, s) } else { Property::Inset(i, s) });
            }
            return Some(());
        }
        "margin-inline" | "margin-block" | "inset-inline" | "inset-block" => {
            let base = if name.ends_with("inline") { [3, 1] } else { [0, 2] };
            for (n, i) in base.into_iter().enumerate() {
                let s = size(w.get(n).unwrap_or(&first))?;
                out.push(if name.starts_with("margin") { Property::Margin(i, s) } else { Property::Inset(i, s) });
            }
            return Some(());
        }
        "margin-inline-start" => Property::Margin(3, size(one?)?),
        "margin-inline-end" => Property::Margin(1, size(one?)?),
        "margin-block-start" => Property::Margin(0, size(one?)?),
        "margin-block-end" => Property::Margin(2, size(one?)?),
        "padding" => {
            let s = sides(w.iter().map(|c| length(c)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::Padding(i, s)));
            return Some(());
        }
        "padding-inline" | "padding-block" => {
            let base = if name.ends_with("inline") { [3, 1] } else { [0, 2] };
            for (n, i) in base.into_iter().enumerate() {
                out.push(Property::Padding(i, length(w.get(n).unwrap_or(&first))?));
            }
            return Some(());
        }
        "padding-inline-start" => Property::Padding(3, length(one?)?),
        "padding-inline-end" => Property::Padding(1, length(one?)?),
        "padding-block-start" => Property::Padding(0, length(one?)?),
        "padding-block-end" => Property::Padding(2, length(one?)?),
        "border" => {
            out.push(Property::Frame(Box::new(frame::FramePart::Source(background::Image::None))));
            return border(&w, 0..4, out);
        }
        "border-width" => {
            let s = sides(w.iter().map(|c| border_width(c)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::BorderWidth(i, s)));
            return Some(());
        }
        "border-style" => {
            let s = sides(w.iter().map(|c| BorderStyle::parse(&keyword(c)?)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::BorderStyle(i, s)));
            return Some(());
        }
        "border-color" => {
            let s = sides(w.iter().map(|c| color::parse(c)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::BorderColor(i, s)));
            return Some(());
        }
        "border-radius" | "-webkit-border-radius" => {
            let horizontal: Vec<&Cv> = w.iter().copied().take_while(|c| **c != Cv::Slash).collect();
            let s = sides(horizontal.into_iter().map(length).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::Radius(i, s)));
            return Some(());
        }
        "border-image" => {
            out.extend(frame::shorthand(v)?.into_iter().map(|p| Property::Frame(Box::new(p))));
            return Some(());
        }
        n if n.starts_with("border-image-") => {
            Property::Frame(Box::new(frame::longhand(&n["border-image-".len()..], v)?))
        }
        "scrollbar-width" => Property::Rare(RarePart::Bars(Bars::parse(k?)?)),
        "scrollbar-color" if k == Some("auto") => Property::BarColors(None),
        "scrollbar-color" => {
            let [thumb, track] = w[..] else { return None };
            let of = |c| Some(color::parse(c)?.unwrap_or(Color::BLACK));
            Property::BarColors(Some((of(thumb)?, of(track)?)))
        }
        "overscroll-behavior" | "overscroll-behavior-x" | "overscroll-behavior-y" => {
            let of = |c: &Cv| match keyword(c)?.as_str() {
                "auto" => Some(false),
                "contain" | "none" => Some(true),
                _ => None,
            };
            let (x, y) = (of(first)?, of(w.get(1).unwrap_or(&first))?);
            let axes = [(!name.ends_with("-y")).then_some(x), (!name.ends_with("-x")).then_some(y)];
            Property::Rare(RarePart::Contained(axes))
        }
        n if n.starts_with("anchor-") || n.starts_with("position-") || n == "inset-area" => {
            let parts = super::anchor::parse(n, v)?;
            out.extend(parts.into_iter().map(|p| Property::Rare(RarePart::Tether(p))));
            return Some(());
        }
        "scroll-snap-type" => {
            let axes = match keyword(first)?.as_str() {
                "none" => {
                    out.push(Property::Rare(RarePart::Snap(None)));
                    return Some(());
                }
                "x" | "inline" => [true, false],
                "y" | "block" => [false, true],
                "both" => [true, true],
                _ => return None,
            };
            let always = w.get(1).is_some_and(|c| c.is("mandatory"));
            Property::Rare(RarePart::Snap(Some(Snap { axes, always })))
        }
        "scroll-snap-align" => {
            // First up and down, then sideways.
            let of = |c: &Cv| match keyword(c)?.as_str() {
                "none" => Some(None),
                "start" => Some(Some(0.0)),
                "center" => Some(Some(0.5)),
                "end" => Some(Some(1.0)),
                _ => None,
            };
            let y = of(first)?;
            Property::Rare(RarePart::SnapAlign([w.get(1).map_or(Some(y), |c| of(c))?, y]))
        }
        "field-sizing" => Property::Rare(RarePart::Fitted(match k? {
            "content" => true,
            "fixed" => false,
            _ => return None,
        })),
        "interpolate-size" => Property::MixesAuto(match k? {
            "allow-keywords" => true,
            "numeric-only" => false,
            _ => return None,
        }),
        "scroll-snap-stop" => Property::Rare(RarePart::SnapStop(k? == "always")),
        n if n.starts_with("scroll-margin") || n.starts_with("scroll-padding") => {
            let (kind, side) = n["scroll-".len()..].split_at(if n.contains("margin") { 6 } else { 7 });
            let of = |c: &Cv| if c.is("auto") && kind == "padding" { Some(Calc::Px(0.0)) } else { length(c) };
            let l = w.iter().map(|c| of(c)).collect::<Option<Vec<_>>>()?;
            let part = |i: usize, c: Calc| {
                Property::Rare(if kind == "margin" { RarePart::SnapMargin(i, c) } else { RarePart::SnapPadding(i, c) })
            };
            let at: &[usize] = match side {
                "" => {
                    out.extend(sides(l)?.into_iter().enumerate().map(|(i, c)| part(i, c)));
                    return Some(());
                }
                "-inline" => &[3, 1],
                "-block" => &[0, 2],
                "-top" | "-block-start" => &[0],
                "-right" | "-inline-end" => &[1],
                "-bottom" | "-block-end" => &[2],
                "-left" | "-inline-start" => &[3],
                _ => return None,
            };
            out.extend(at.iter().enumerate().map(|(n, i)| part(*i, l.get(n).unwrap_or(&l[0]).clone())));
            return Some(());
        }
        "border-collapse" => Property::BorderCollapse(k? == "collapse"),
        "border-spacing" => {
            let x = length(first)?;
            let y = w.get(1).map_or(Some(x.clone()), |c| length(c))?;
            Property::BorderSpacing(Box::new([x, y]))
        }
        "color" => Property::Color(color::parse(one?)?),
        "background-color" => Property::Background(color::parse(one?)?),
        "background" => return background::shorthand(v, false, out),
        "mask" | "-webkit-mask" => return background::shorthand(v, true, out),
        "background-clip" | "-webkit-background-clip" => {
            let is_text = w.iter().any(|c| c.is("text"));
            if !is_text {
                out.push(Property::Layers { mask: false, part: background::longhand("clip", v)? });
            }
            Property::ClipText(is_text)
        }
        n if n.starts_with("background-") => {
            Property::Layers { mask: false, part: background::longhand(&n["background-".len()..], v)? }
        }
        n if n.starts_with("mask-") => {
            Property::Layers { mask: true, part: background::longhand(&n["mask-".len()..], v)? }
        }
        n if n.starts_with("-webkit-mask-") => {
            Property::Layers { mask: true, part: background::longhand(&n["-webkit-mask-".len()..], v)? }
        }
        "object-fit" => Property::ObjectFit(ObjectFit::parse(k?)?),
        "object-position" => {
            let (x, y) = background::position(&w)?;
            Property::ObjectPosition(Box::new((x, y)))
        }
        "font" => return font(v, out),
        "font-family" => family(v)?,
        "font-size" => font_size(one?)?,
        "font-weight" => Property::FontWeight(font_weight(one?)?),
        "font-stretch" | "font-width" => Property::FontWidth(font_width(one?)?),
        "font-variation-settings" => Property::FontAxes(font_axes(v)?),
        "font-style" => Property::Italic(matches!(k?, "italic" | "oblique")),
        "line-height" => Property::LineHeight(line_height(one?)?),
        "letter-spacing" => Property::LetterSpacing(gap(one?)?),
        "direction" => Property::Rtl(match k? {
            "rtl" => true,
            "ltr" => false,
            _ => return None,
        }),
        "unicode-bidi" => Property::Bidi(Bidi::parse(k?)?),
        "text-align" => Property::TextAlign(TextAlign::parse(k?)?),
        "text-indent" => Property::TextIndent(length(first)?),
        "text-decoration-line" => {
            Property::Underline(["underline", "overline", "line-through"].map(|k| w.iter().any(|c| c.is(k))))
        }
        "text-decoration" | "-webkit-text-decoration" => {
            let (mut color, mut look, mut width) = (None, LineStyle::Solid, None);
            for c in &w {
                if let Some(l) = keyword(c).and_then(|k| LineStyle::parse(&k)) {
                    look = l;
                } else if let Some(c) = color::parse(c) {
                    color = c;
                } else if let Some(l) = length(c) {
                    width = Some(l);
                }
            }
            let lines = ["underline", "overline", "line-through"].map(|k| w.iter().any(|c| c.is(k)));
            out.extend([Property::Underline(lines), Property::LineColor(color)]);
            out.extend([Property::LineLook(look), Property::LineWidth(width)]);
            return Some(());
        }
        "text-decoration-color" => Property::LineColor(color::parse(one?)?),
        "text-decoration-style" => Property::LineLook(LineStyle::parse(k?)?),
        "text-decoration-thickness" => Property::LineWidth(one.and_then(length)),
        "text-underline-offset" => Property::UnderlineOffset(one.and_then(length)),
        "text-transform" => Property::TextTransform(TextTransform::parse(k?)?),
        "white-space" => match WhiteSpace::parse(k?) {
            Some(w) if one.is_some() => Property::WhiteSpace(w),
            _ => {
                let (mut spaces, mut wraps) = (Spaces::Collapse, true);
                for c in &w {
                    match keyword(c)?.as_str() {
                        "wrap" => {}
                        "nowrap" => wraps = false,
                        k => spaces = Spaces::parse(k)?,
                    }
                }
                out.push(Property::Spaces(spaces));
                Property::Wraps(wraps)
            }
        },
        "white-space-collapse" => Property::Spaces(Spaces::parse(k?)?),
        "text-wrap-mode" => Property::Wraps(match k? {
            "wrap" => true,
            "nowrap" => false,
            _ => return None,
        }),
        "text-wrap-style" => Property::Balance(match k? {
            "balance" => true,
            "auto" | "stable" | "pretty" => false,
            _ => return None,
        }),
        "text-wrap" => {
            let (mut wraps, mut balance) = (true, false);
            for c in &w {
                match keyword(c)?.as_str() {
                    "wrap" | "auto" | "stable" | "pretty" => {}
                    "nowrap" => wraps = false,
                    "balance" => balance = true,
                    _ => return None,
                }
            }
            out.push(Property::Wraps(wraps));
            Property::Balance(balance)
        }
        "vertical-align" => match k {
            Some("baseline") => Property::VerticalAlign(VerticalAlign::Baseline),
            Some("sub") => Property::VerticalAlign(VerticalAlign::Sub),
            Some("super") => Property::VerticalAlign(VerticalAlign::Super),
            Some("middle") => Property::VerticalAlign(VerticalAlign::Middle),
            Some("text-top") => Property::VerticalAlign(VerticalAlign::TextTop),
            Some("text-bottom") => Property::VerticalAlign(VerticalAlign::TextBottom),
            Some("top") => Property::VerticalAlign(VerticalAlign::Top),
            Some("bottom") => Property::VerticalAlign(VerticalAlign::Bottom),
            Some(_) => return None,
            None => Property::VerticalShift(length(one?)?),
        },
        "overflow-wrap" | "word-wrap" => Property::BreakWord(k? != "normal"),
        "list-style-type" => {
            out.extend(list_style(one?)?);
            return Some(());
        }
        "list-style-image" => Property::Word(small::Word::ListImage, small::Raw::Text(list_image(one?)?)),
        "list-style-position" => Property::ListInside(match k? {
            "inside" => true,
            "outside" => false,
            _ => return None,
        }),
        "list-style" => {
            let (mut style, mut image) = (None, "none".into());
            for c in &w {
                match c {
                    Cv::Func(..) | Cv::Url(_) => image = list_image(c)?,
                    c if c.is("inside") || c.is("outside") => {}
                    c => style = Some(list_style(c)?),
                }
            }
            let style = style.or_else(|| list_style(&Cv::Ident("disc".into())));
            out.push(Property::Word(small::Word::ListImage, small::Raw::Text(image)));
            out.extend(style?);
            Property::ListInside(w.iter().any(|c| c.is("inside")))
        }
        "flex-direction" => Property::FlexDirection(FlexDirection::parse(k?)?),
        "flex-wrap" => Property::FlexWrap(FlexWrap::parse(k?)?),
        "flex-flow" => {
            for c in &w {
                let k = keyword(c)?;
                out.push(match FlexDirection::parse(&k) {
                    Some(d) => Property::FlexDirection(d),
                    None => Property::FlexWrap(FlexWrap::parse(&k)?),
                });
            }
            return Some(());
        }
        "flex-grow" => Property::Grow(number(one?)?.max(0.0)),
        "flex-shrink" => Property::Shrink(number(one?)?.max(0.0)),
        "flex-basis" => Property::Basis(if k == Some("content") { Size::MaxContent } else { size(one?)? }),
        "flex" => {
            let (mut grow, mut shrink, mut basis) = (None, 1.0, None);
            match k {
                Some("none") => (grow, shrink, basis) = (Some(0.0), 0.0, Some(Size::Auto)),
                _ => {
                    for c in &w {
                        match number(c) {
                            Some(n) if grow.is_none() => grow = Some(n),
                            Some(n) => shrink = n,
                            None => basis = Some(size(c)?),
                        }
                    }
                }
            }
            // `flex: 1` has a zero basis, `flex: auto` grows from the content size.
            let basis_value = basis.unwrap_or(Size::Len(Calc::Pct(0.0)));
            out.push(Property::Grow(grow.unwrap_or(1.0).max(0.0)));
            out.push(Property::Shrink(shrink.max(0.0)));
            out.push(Property::Basis(basis_value));
            return Some(());
        }
        "order" => Property::Order(number(one?)? as i32),
        "box-shadow" | "-webkit-box-shadow" => Property::Shadows(effects::shadows(v)?.into()),
        "text-shadow" => Property::TextShadows(effects::shadows(v)?.into()),
        "cursor" => {
            // Pictures come first, and a name that always works is last.
            let k = w.last().and_then(|c| keyword(c))?;
            let k = k.strip_prefix("-webkit-").unwrap_or(&k);
            Property::Pointer(POINTERS.iter().find(|p| **p == k)?)
        }
        "scroll-behavior" => match k? {
            "smooth" => Property::Glides(true),
            "auto" => Property::Glides(false),
            _ => return None,
        },
        "container-type" => Property::Container(container_type(k?)?),
        "container-name" => Property::ContainerNames(container_names(&w)?),
        "container" => {
            let (names, kind) = w.split_at(w.iter().position(|c| **c == Cv::Slash).unwrap_or(w.len()));
            let kind = match kind {
                [_, c] => container_type(&keyword(c)?)?,
                _ => None,
            };
            out.extend([Property::ContainerNames(container_names(names)?), Property::Container(kind)]);
            return Some(());
        }
        "accent-color" if k == Some("auto") => Property::Accent(None),
        "accent-color" => Property::Accent(color::parse(one?)?),
        "-webkit-text-fill-color" => Property::Letters(color::parse(one?)?),
        "column-count" => Property::Columns(ColumnPart::Count(column_count(one?)?)),
        "column-width" => Property::Columns(ColumnPart::Width(column_width(one?)?)),
        "columns" => {
            let (mut count, mut width) = (None, None);
            for c in &w {
                if c.is("auto") {
                } else if let Some(n) = column_count(c) {
                    count = n;
                } else {
                    width = column_width(c)?;
                }
            }
            out.extend([ColumnPart::Count(count), ColumnPart::Width(width)].map(Property::Columns));
            return Some(());
        }
        "column-rule-width" => Property::Columns(ColumnPart::RuleWidth(border_width(one?)?)),
        "column-rule-color" => Property::Columns(ColumnPart::RuleColor(color::parse(one?)?)),
        "column-rule-style" => Property::Columns(ColumnPart::RuleStyle(BorderStyle::parse(k?)?)),
        "column-rule" => {
            let (mut width, mut style, mut color) = (Calc::Px(3.0), BorderStyle::None, None);
            for c in &w {
                if let Some(v) = border_width(c) {
                    width = v;
                } else if let Some(v) = keyword(c).and_then(|k| BorderStyle::parse(&k)) {
                    style = v;
                } else {
                    color = color::parse(c)?;
                }
            }
            let parts = [ColumnPart::RuleWidth(width), ColumnPart::RuleStyle(style), ColumnPart::RuleColor(color)];
            out.extend(parts.map(Property::Columns));
            return Some(());
        }
        "column-fill" => Property::Columns(ColumnPart::Fills(k? == "auto")),
        "column-span" => Property::SpansColumns(k? == "all"),
        "break-before" | "-webkit-column-break-before" => {
            Property::StartsColumn(matches!(k?, "column" | "always" | "all"))
        }
        "break-inside" | "-webkit-column-break-inside" | "page-break-inside" => {
            Property::Unbroken(matches!(k?, "avoid" | "avoid-column"))
        }
        "outline-width" => Property::Outline(OutlinePart::Width(border_width(one?)?)),
        "outline-offset" => Property::Outline(OutlinePart::Offset(length(one?)?)),
        "outline-color" => Property::Outline(OutlinePart::Color(outline_color(one?)?)),
        "outline-style" => Property::Outline(OutlinePart::Style(outline_style(k?)?)),
        "outline" => {
            let (mut width, mut style, mut color) = (Calc::Px(3.0), Some(BorderStyle::None), None);
            for c in &w {
                if let Some(v) = border_width(c) {
                    width = v;
                } else if let Some(v) = keyword(c).and_then(|k| outline_style(&k)) {
                    style = v;
                } else {
                    color = outline_color(c)?;
                }
            }
            let parts = [OutlinePart::Width(width), OutlinePart::Style(style), OutlinePart::Color(color)];
            out.extend(parts.map(Property::Outline));
            return Some(());
        }
        "filter" | "-webkit-filter" => Property::Filters(effects::filters(&w)?.into()),
        "transform" | "-webkit-transform" => {
            Property::Transform(Box::new(effects::TransformPart::List(effects::transform(&w)?)))
        }
        "translate" | "rotate" | "scale" => Property::Transform(Box::new(effects::single(name, &w)?)),
        "transform-origin" | "-webkit-transform-origin" => {
            let (x, y) = background::position(&w[..w.len().min(2)])?;
            let z = w.get(2).map_or(Some(Calc::Px(0.0)), |c| length(c))?;
            Property::Transform(Box::new(effects::TransformPart::Origin(x, y, z)))
        }
        "perspective" => {
            let far =
                if k == Some("none") { small::Raw::Text("none".into()) } else { small::Raw::Length(length(one?)?) };
            let any = k != Some("none");
            out.push(Property::Word(small::Word::Perspective, far));
            Property::Context(5, any, any)
        }
        "transform-style" => {
            let deep = match k? {
                "preserve-3d" => true,
                "flat" => false,
                _ => return None,
            };
            out.push(Property::Word(small::Word::TransformStyle, small::Raw::Text(k?.into())));
            Property::Context(6, deep, deep)
        }
        "clip-path" | "-webkit-clip-path" => Property::ClipPath(shape::parse(&w)?.map(Box::new)),
        "shape-outside" => {
            let (shape, image) = match w[..] {
                [Cv::Url(u)] => {
                    // The place of the picture itself counts.
                    let clip = shape::Clip { shape: shape::Shape::Whole, around: Some(shape::Around::Content) };
                    (Some(clip), format!("{}{u}", small::SHAPE))
                }
                _ => (shape::parse(&w)?, "none".to_string()),
            };
            out.push(Property::Word(small::Word::ShapeImage, small::Raw::Text(image.into())));
            Property::ShapeOutside(shape.map(Box::new))
        }
        n if n == "offset" || n.starts_with("offset-") => {
            let all = effects::road(n, &w)?;
            out.extend(all.into_iter().map(|p| Property::Transform(Box::new(p))));
            return Some(());
        }
        // Only used for hiding text from everything but screen readers.
        "clip" => match first {
            Cv::Func(n, _) if n == "rect" => Property::ClipPath(Some(Box::new(Clip::nothing()))),
            _ => Property::ClipPath(None),
        },
        "content-visibility" => Property::HideContent(k? == "hidden"),
        "text-overflow" => Property::Ellipsis(w.iter().any(|c| c.is("ellipsis"))),
        "line-clamp" => Property::LineClamp(number(first).map(|n| n.clamp(1.0, 1000.0) as u16)),
        "float" => Property::Float(Float::parse(k?)?),
        "clear" => Property::Clear(Clear::parse(k?)?),
        "grid-template-columns" => Property::GridTracks(GridList::Columns, grid::tracks(&w)?),
        "grid-template-rows" => Property::GridTracks(GridList::Rows, grid::tracks(&w)?),
        "grid-auto-columns" => Property::GridTracks(GridList::AutoColumns, grid::tracks(&w)?),
        "grid-auto-rows" => Property::GridTracks(GridList::AutoRows, grid::tracks(&w)?),
        "grid-template-areas" => Property::GridAreas(grid::areas(&w)),
        "grid-auto-flow" => {
            Property::GridFlow { column: w.iter().any(|c| c.is("column")), dense: w.iter().any(|c| c.is("dense")) }
        }
        "grid-template" | "grid" => {
            let slash = w.iter().position(|c| **c == Cv::Slash).unwrap_or(w.len());
            let (before, after) = (&w[..slash], w.get(slash + 1..).unwrap_or_default());
            let flows = |w: &[&Cv]| w.iter().any(|c| c.is("auto-flow"));
            let rest = |w: &[&Cv]| -> Option<grid::Tracks<Calc>> {
                let v: Vec<&Cv> = w
                    .iter()
                    .copied()
                    .filter(|c| !matches!(c, Cv::Str(_)) && !c.is("auto-flow") && !c.is("dense"))
                    .collect();
                grid::tracks(&v)
            };
            let rows = if flows(before) { GridList::AutoRows } else { GridList::Rows };
            let columns = if flows(after) { GridList::AutoColumns } else { GridList::Columns };
            out.push(Property::GridAreas(grid::areas(before)));
            out.push(Property::GridTracks(rows, rest(before)?));
            out.push(Property::GridTracks(columns, rest(after)?));
            out.push(Property::GridFlow { column: flows(after), dense: w.iter().any(|c| c.is("dense")) });
            return Some(());
        }
        "grid-column" | "grid-row" => {
            let l = grid::lines(&w)?;
            let base = if name == "grid-column" { 0 } else { 2 };
            let start = l.first()?;
            out.push(Property::GridLine(base, start.clone()));
            out.push(Property::GridLine(base + 1, l.get(1).cloned().unwrap_or_else(|| grid::opposite(start))));
            return Some(());
        }
        "grid-area" => {
            // Row start / column start / row end / column end.
            let l = grid::lines(&w)?;
            let get = |i: usize, fallback: usize| {
                l.get(i)
                    .cloned()
                    .or_else(|| l.get(fallback).map(grid::opposite))
                    .unwrap_or_else(|| grid::opposite(&l[0]))
            };
            for (slot, i, fallback) in [(2, 0, 0), (0, 1, 0), (3, 2, 0), (1, 3, 1)] {
                out.push(Property::GridLine(slot, get(i, fallback)));
            }
            return Some(());
        }
        "grid-column-start" => Property::GridLine(0, grid::line(&w)?),
        "grid-column-end" => Property::GridLine(1, grid::line(&w)?),
        "grid-row-start" => Property::GridLine(2, grid::line(&w)?),
        "grid-row-end" => Property::GridLine(3, grid::line(&w)?),
        "justify-items" => Property::JustifyItems(align(&w)?),
        "justify-self" => Property::JustifySelf(align(&w)?),
        "place-items" => {
            out.push(Property::AlignItems(align(&w[..1])?));
            out.push(Property::JustifyItems(align(&w)?));
            return Some(());
        }
        "place-self" => {
            out.push(Property::AlignSelf(align(&w[..1])?));
            out.push(Property::JustifySelf(align(&w)?));
            return Some(());
        }
        "place-content" => {
            out.push(Property::AlignContent(align(&w[..1])?));
            out.push(Property::JustifyContent(align(&w)?));
            return Some(());
        }
        "justify-content" => Property::JustifyContent(align(&w)?),
        "align-items" => Property::AlignItems(align(&w)?),
        "align-self" => Property::AlignSelf(align(&w)?),
        "align-content" => Property::AlignContent(align(&w)?),
        "gap" | "grid-gap" => {
            out.push(Property::RowGap(gap(first)?));
            out.push(Property::ColumnGap(gap(w.get(1).unwrap_or(&first))?));
            return Some(());
        }
        "row-gap" | "grid-row-gap" => Property::RowGap(gap(one?)?),
        "column-gap" | "grid-column-gap" => Property::ColumnGap(gap(one?)?),
        "content" => Property::Content(match k {
            Some("none" | "normal") => None,
            _ => {
                let mut parts = Vec::new();
                for c in &w {
                    parts.push(match c {
                        Cv::Str(t) => ContentPart::Text(t.as_str().into()),
                        Cv::Slash => break, // alternative text
                        Cv::Func(n, a) if n == "attr" => {
                            // Names of attributes are always small in HTML.
                            ContentPart::Attr(words(a).first()?.ident()?.to_ascii_lowercase().into())
                        }
                        Cv::Func(n, a) if n == "counter" || n == "counters" => {
                            let all: Vec<_> = words(a).into_iter().filter(|c| **c != Cv::Comma).collect();
                            let (name, rest) = all.split_first()?;
                            let (between, rest) = match (n == "counters", rest) {
                                (true, [Cv::Str(s), rest @ ..]) => (Some(s.as_str().into()), rest),
                                (true, _) => return None,
                                (false, rest) => (None, rest),
                            };
                            let style = rest.first().map_or(Some("decimal"), |c| c.ident())?;
                            ContentPart::Counter(name.ident()?.into(), between, style.into())
                        }
                        c if c.is("open-quote") => ContentPart::Quote(true, true),
                        c if c.is("close-quote") => ContentPart::Quote(false, true),
                        c if c.is("no-open-quote") => ContentPart::Quote(true, false),
                        c if c.is("no-close-quote") => ContentPart::Quote(false, false),
                        _ => continue,
                    });
                }
                Some(parts.into())
            }
        }),
        "counter-reset" | "counter-increment" | "counter-set" => {
            let mut list: Vec<(Box<str>, i32)> = Vec::new();
            for c in &w {
                match (c, list.last_mut()) {
                    (Cv::Ident(n), _) if n == "none" => {}
                    (Cv::Ident(n), _) => list.push((n.as_str().into(), i32::from(name == "counter-increment"))),
                    (Cv::Number(v), Some(last)) => last.1 = *v as i32,
                    _ => return None,
                }
            }
            let kind = match name {
                "counter-increment" => Counting::Increment,
                "counter-set" => Counting::Set,
                _ => Counting::Reset,
            };
            Property::Counters { kind, list: list.into() }
        }
        _ => {
            out.extend(small::parse(name, &w)?.into_iter().map(|(w, r)| Property::Word(w, r)));
            return Some(());
        }
    };
    out.push(p);
    Some(())
}

impl Property {
    fn filter_zoom(self) -> Option<Property> {
        matches!(self, Property::Zoom(z) if z > 0.0 && z < 100.0).then_some(self)
    }

    /// Properties other declarations of the same element depend on.
    /// Whether controls lose their usual frame by it.
    pub fn shapes_controls(&self) -> bool {
        use Property::*;
        match self {
            BorderWidth(..) | BorderStyle(..) | BorderColor(..) | Radius(..) | Background(_) => true,
            Layers { mask, .. } => !mask,
            Unresolved(name, _) => name.starts_with("border") || name.starts_with("background"),
            _ => false,
        }
    }

    pub fn comes_first(&self) -> bool {
        matches!(
            self,
            Property::FontSize(_)
                | Property::FontSizeKeyword(_)
                | Property::FontSizeMath
                | Property::Word(small::Word::MathDepth | small::Word::MathStyle, _)
                | Property::FontFamily(_)
                | Property::Rtl(_)
                | Property::Wide("font-size" | "font-family" | "direction", _)
        )
    }

    fn has_side(&self) -> bool {
        use Property::{BorderColor, BorderStyle, BorderWidth, Inset, Margin, Padding, Radius};
        matches!(
            self,
            Inset(..) | Margin(..) | Padding(..) | BorderWidth(..) | BorderStyle(..) | BorderColor(..) | Radius(..)
        )
    }

    /// The same for the right side instead of the left, and vice versa.
    fn other_side(&self) -> Property {
        let mut p = self.clone();
        match &mut p {
            Property::Inset(i, _) | Property::Margin(i, _) => *i = (4 - *i) % 4,
            Property::Padding(i, _) | Property::BorderWidth(i, _) => *i = (4 - *i) % 4,
            Property::BorderStyle(i, _) => *i = (4 - *i) % 4,
            Property::BorderColor(i, _) => *i = (4 - *i) % 4,
            Property::Radius(i, _) => *i ^= 1,
            _ => {}
        }
        p
    }

    pub fn apply(&self, s: &mut ComputedStyle, parent: &ComputedStyle, u: &UnitContext) {
        let len = |c: &Calc| c.compute(u);
        let px = |c: &Calc| c.compute(u).resolve(0.0);
        let size = |v: &Size<Calc>| match v {
            Size::Auto => Size::Auto,
            Size::Len(c) => Size::Len(c.compute(u)),
            Size::MinContent => Size::MinContent,
            Size::MaxContent => Size::MaxContent,
            Size::FitContent => Size::FitContent,
            Size::Mix(l, k) => Size::Mix(len(l), *k),
        };
        match self {
            Property::Display(v) => s.display = *v,
            Property::Position(v) => s.position = *v,
            Property::BorderBox(v) => s.border_box = *v,
            Property::Overflow(both) => {
                both.iter().zip(&mut s.overflow).for_each(|(new, o)| *o = new.unwrap_or(*o));
                s.settle_overflow();
            }
            Property::Hidden(v) => s.hidden = *v,
            Property::Motion(p) => {
                let mut m = s.motion.as_deref().cloned().unwrap_or_default();
                m.apply(&p.clone().absolute(u));
                s.motion = Some(Arc::new(m));
            }
            Property::Untouchable(v) => s.untouchable = *v,
            Property::Unselectable(v) => s.unselectable = *v,
            Property::Plain(v) => s.plain = *v,
            Property::Opacity(v) => s.opacity = v.clamp(0.0, 1.0),
            Property::ZIndex(v) => s.z_index = *v,
            // Has been looked at before all others.
            Property::Zoom(_) => {}
            Property::Context(i, stacks, contains) => {
                s.contexts = s.contexts & !(3 << (i * 2)) | (u16::from(*stacks) | u16::from(*contains) << 1) << (i * 2);
            }
            Property::Width(v) => s.width = size(v),
            Property::Height(v) => s.height = size(v),
            Property::MinWidth(v) => s.min_width = size(v),
            Property::MinHeight(v) => s.min_height = size(v),
            Property::MaxWidth(v) => s.max_width = size(v),
            Property::MaxHeight(v) => s.max_height = size(v),
            Property::AspectRatio(v) => s.aspect_ratio = v.filter(|r| r.w > 0.0 && r.h > 0.0),
            Property::Margin(i, v) => s.margin[*i] = size(v),
            Property::Padding(i, v) => s.padding[*i] = len(v),
            Property::Inset(i, v) => s.inset[*i] = size(v),
            Property::BorderWidth(i, v) => s.border_width[*i] = px(v).max(0.0),
            Property::BorderStyle(i, v) => s.border_style[*i] = *v,
            Property::BorderColor(i, v) => s.border_color[*i] = *v,
            Property::Radius(i, v) => s.radius[*i] = len(v),
            Property::BorderCollapse(v) => s.border_collapse = *v,
            Property::BorderSpacing(v) => s.border_spacing = [px(&v[0]), px(&v[1])],
            Property::Color(v) => s.color = v.unwrap_or(parent.color),
            Property::Background(v) => s.background = *v,
            Property::Layers { mask, part } => {
                let target = if *mask { &mut s.mask } else { &mut s.layers };
                let mut layers = target.as_deref().cloned().unwrap_or_default();
                layers.is_mask = *mask;
                layers.apply(part, u);
                *target = Some(Arc::new(layers));
            }
            Property::ObjectFit(v) => s.object_fit = *v,
            Property::ObjectPosition(p) => s.object_position = (len(&p.0), len(&p.1)),
            Property::Svg(name, v) => {
                let all = crate::svg::is_inherited(name).then_some(&mut s.svg);
                for list in all.into_iter().chain([&mut s.svg_own]) {
                    let mut props = list.as_deref().cloned().unwrap_or_default();
                    props.retain(|(n, _)| n != name);
                    props.push((name, v.clone()));
                    *list = Some(Arc::new(props));
                }
            }
            Property::FontFamily(v) => s.font_family = v.clone(),
            Property::FontSize(v) => {
                let u = UnitContext { em: parent.font_size * s.zoom / parent.zoom, ..*u };
                s.font_size = v.compute(&u).resolve(parent.font_size).clamp(0.0, 2000.0);
                s.default_size &= v.is_relative_to_font();
            }
            Property::FontSizeKeyword(v) => {
                // As if inherited from a parent with the same kind of font.
                s.font_size = if parent.is_monospace() { v * MONOSPACE_SCALE } else { *v } * s.zoom;
                s.default_size = true;
            }
            // This waits for the depth, see `cascade_as`.
            Property::FontSizeMath => {}
            Property::FontWidth(v) => s.font_width = *v,
            Property::FontAxes(v) => s.font_axes.clone_from(v),
            Property::FontWeight(v) => {
                s.font_weight = match v {
                    Weight::Absolute(w) => *w,
                    Weight::Bolder => match parent.font_weight {
                        0..350 => 400,
                        350..550 => 700,
                        w => w.max(900),
                    },
                    Weight::Lighter => match parent.font_weight {
                        0..550 => 100,
                        550..750 => 400,
                        _ => 700,
                    },
                }
            }
            Property::Italic(v) => s.italic = *v,
            Property::LineHeight(v) => {
                s.line_height = match v {
                    LineHeightValue::Normal => LineHeight::Normal,
                    LineHeightValue::Factor(f) => LineHeight::Factor(*f),
                    LineHeightValue::Len(c) => LineHeight::Px(c.compute(u).resolve(s.font_size)),
                }
            }
            Property::LetterSpacing(v) => s.letter_spacing = v.compute(u).resolve(s.font_size),
            Property::Rtl(v) => s.rtl = *v,
            Property::Bidi(v) => s.bidi = *v,
            Property::Flow(p) if s.rtl => p.other_side().apply(s, parent, u),
            Property::Flow(p) => p.apply(s, parent, u),
            Property::TextAlign(v) => s.text_align = *v,
            Property::TextIndent(v) => s.text_indent = len(v),
            Property::Underline(l) => [s.underline, s.overline, s.line_through] = *l,
            Property::TextTransform(v) => s.text_transform = *v,
            Property::WhiteSpace(v) => s.white_space = *v,
            Property::VerticalAlign(v) => s.vertical_align = *v,
            Property::VerticalShift(v) => {
                s.vertical_align = VerticalAlign::Shift(v.compute(u).resolve(s.font_size * 1.2));
            }
            Property::BreakWord(v) => s.break_word = *v,
            Property::ListStyle(v) => s.list_style = *v,
            Property::ListInside(v) => s.list_inside = *v,
            Property::MixesAuto(v) => s.mixes_auto = *v,
            Property::BarColors(v) => s.bar_colors = *v,
            // Every `border` takes the picture away, but few boxes have one.
            Property::Frame(p) if matches!(**p, frame::FramePart::Source(background::Image::None)) => s.frame = None,
            Property::Frame(part) => Arc::make_mut(s.frame.get_or_insert_default()).apply(part, u),
            Property::Rare(part) => {
                let r = Arc::make_mut(s.rare.get_or_insert_default());
                match part {
                    RarePart::Bars(b) => r.bars = *b,
                    RarePart::Contained(v) => {
                        v.iter().zip(&mut r.contained).for_each(|(new, c)| *c = new.unwrap_or(*c));
                    }
                    RarePart::Snap(v) => r.snap = *v,
                    RarePart::SnapAlign(v) => r.snap_align = *v,
                    RarePart::SnapStop(v) => r.snap_stop = *v,
                    RarePart::Fitted(v) => r.fitted = *v,
                    RarePart::SnapPadding(i, v) => r.snap_padding[*i] = len(v),
                    RarePart::SnapMargin(i, v) => r.snap_margin[*i] = px(v),
                    RarePart::Tether(p) => Arc::make_mut(r.tether.get_or_insert_default()).apply(p),
                }
            }
            Property::FlexDirection(v) => s.flex_direction = *v,
            Property::FlexWrap(v) => s.flex_wrap = *v,
            Property::Grow(v) => s.flex_grow = *v,
            Property::Shrink(v) => s.flex_shrink = *v,
            Property::Basis(v) => s.flex_basis = size(v),
            Property::Order(v) => s.order = *v,
            Property::JustifyContent(v) => s.justify_content = *v,
            Property::AlignItems(v) => s.align_items = *v,
            Property::AlignSelf(v) => s.align_self = *v,
            Property::AlignContent(v) => s.align_content = *v,
            Property::RowGap(v) => s.row_gap = len(v),
            Property::ColumnGap(v) => (s.column_gap, s.has_gap) = (len(v), true),
            Property::Content(v) => s.content = v.clone(),
            Property::Counters { kind, list } => {
                let list = Some(list.clone()).filter(|l| !l.is_empty());
                match kind {
                    Counting::Reset => s.counter_reset = list,
                    Counting::Increment => s.counter_increment = list,
                    Counting::Set => s.counter_set = list,
                }
            }
            Property::Balance(v) => s.balance = *v,
            Property::Spaces(v) => s.white_space = s.white_space.with(Some(*v), None),
            Property::Wraps(v) => s.white_space = s.white_space.with(None, Some(*v)),
            Property::Word(w, raw) => s.words.apply(*w, raw, &parent.words, u),
            Property::PlainFont => s.words.reset_font(),
            Property::Ellipsis(v) => s.ellipsis = *v,
            Property::LineClamp(v) => s.line_clamp = *v,
            Property::Shadows(v) => {
                let visible = |s: &effects::Shadow| s.color.is_none_or(|c| c.alpha() > 0);
                let v: Vec<_> = v.iter().map(|s| effects::compute_shadow(s, u)).filter(visible).collect();
                s.shadows = (!v.is_empty()).then(|| v.into());
            }
            Property::TextShadows(v) => {
                let v: Vec<_> = v.iter().map(|s| effects::compute_shadow(s, u)).collect();
                s.text_shadows = (!v.is_empty()).then(|| v.into());
            }
            Property::Pointer(p) => s.pointer = p,
            Property::Glides(v) => s.glides = *v,
            Property::Blend(b) => s.blend = *b,
            Property::Backdrop(v) => {
                let v: Vec<_> = v.iter().map(|f| effects::compute_filter(f, u)).collect();
                s.backdrop = (!v.is_empty()).then(|| v.into());
            }
            Property::Container(c) => s.container = *c,
            Property::ContainerNames(l) => s.container_names = l.clone(),
            Property::Accent(v) => s.accent = *v,
            Property::LineColor(v) => s.line_color = *v,
            Property::LineLook(v) => s.line_look = *v,
            // Parts of the size of the letters.
            Property::LineWidth(v) => s.line_width = v.as_ref().map(|v| len(v).resolve(s.font_size).max(0.0)),
            Property::UnderlineOffset(v) => s.underline_offset = v.as_ref().map(|v| len(v).resolve(s.font_size)),
            Property::Letters(v) => s.letters = *v,
            Property::SpansColumns(v) => s.spans_columns = *v,
            Property::StartsColumn(v) => s.starts_column = *v,
            Property::Unbroken(v) => s.unbroken = *v,
            Property::Columns(part) => {
                let c = Arc::make_mut(s.columns.get_or_insert_default());
                match part {
                    ColumnPart::Count(n) => c.count = *n,
                    ColumnPart::Width(w) => c.width = w.as_ref().map(|w| len(w).resolve(0.0).max(0.0)),
                    ColumnPart::RuleWidth(w) => c.rule.0 = len(w).resolve(0.0).max(0.0),
                    ColumnPart::RuleStyle(v) => c.rule.1 = *v,
                    ColumnPart::RuleColor(v) => c.rule.2 = *v,
                    ColumnPart::Fills(v) => c.fills = *v,
                }
            }
            Property::Outline(part) => {
                let o = Arc::make_mut(s.outline.get_or_insert_default());
                match part {
                    OutlinePart::Width(v) => o.width = len(v).resolve(0.0).max(0.0),
                    OutlinePart::Offset(v) => o.offset = len(v).resolve(0.0),
                    OutlinePart::Color(c) => o.color = *c,
                    OutlinePart::Style(v) => (o.style, o.is_auto) = (v.unwrap_or(BorderStyle::Solid), v.is_none()),
                }
            }
            Property::Filters(v) => {
                let v: Vec<_> = v.iter().map(|f| effects::compute_filter(f, u)).collect();
                s.filter = (!v.is_empty()).then(|| v.into());
            }
            Property::Transform(part) => Arc::make_mut(s.transform.get_or_insert_default()).apply(part, u),
            Property::ClipPath(v) => s.clip_path = v.as_ref().map(|c| Arc::new(c.compute(u))),
            Property::ShapeOutside(v) => s.shape = v.as_ref().map(|c| Arc::new(c.compute(u))),
            Property::ClipText(v) => s.clip_text = *v,
            Property::HideContent(v) => s.hide_content = *v,
            Property::Float(v) => s.float = *v,
            Property::Clear(v) => s.clear = *v,
            Property::JustifyItems(v) => s.justify_items = *v,
            Property::JustifySelf(v) => s.justify_self = *v,
            Property::GridLine(i, l) => {
                let mut p = s.grid_place.as_deref().cloned().unwrap_or_default();
                p[*i] = l.clone();
                s.grid_place = Some(Arc::new(p));
            }
            Property::GridTracks(which, t) => {
                let t = grid::compute(t, u);
                let g = Arc::make_mut(s.grid.get_or_insert_default());
                match which {
                    GridList::Columns => g.columns = t,
                    GridList::Rows => g.rows = t,
                    GridList::AutoColumns => g.auto_columns = t,
                    GridList::AutoRows => g.auto_rows = t,
                }
            }
            Property::GridAreas(a) => Arc::make_mut(s.grid.get_or_insert_default()).areas = a.clone(),
            Property::GridFlow { column, dense } => {
                let g = Arc::make_mut(s.grid.get_or_insert_default());
                (g.flow_column, g.dense) = (*column, *dense);
            }
            Property::Wide(name, w) => s.copy_from(name, *w, parent),
            Property::Custom(..) | Property::Unresolved(..) => {}
        }
    }
}
