//! Computed CSS value types. Lengths are CSS px, angles are degrees, times are seconds,
//! percentages are fractions (`50%` is `0.5`).

use crate::color::Color;
use bitflags::bitflags;
use std::rc::Rc;

/// An interned-enough string for CSS identifiers and strings.
pub type Str = Rc<str>;

/// Declares a keyword enum. The first variant is the default (the CSS initial value unless a
/// style group says otherwise). `=` gives the canonical name, `|` adds parse-only aliases.
macro_rules! keywords {
    ($($(#[$m:meta])* $name:ident { $(#[$fm:meta])* $first:ident = $fs:literal $(| $fa:literal)* $(, $(#[$vm:meta])* $var:ident = $s:literal $(| $a:literal)*)* $(,)? })*) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
        pub enum $name { $(#[$fm])* #[default] $first, $($(#[$vm])* $var),* }
        impl $name {
            pub const ALL: &'static [$name] = &[$name::$first, $($name::$var),*];
            pub fn name(self) -> &'static str {
                match self { $name::$first => $fs, $($name::$var => $s),* }
            }
            pub fn from_name(s: &str) -> Option<Self> {
                if s.eq_ignore_ascii_case($fs) $(|| s.eq_ignore_ascii_case($fa))* { return Some($name::$first); }
                $(if s.eq_ignore_ascii_case($s) $(|| s.eq_ignore_ascii_case($a))* { return Some($name::$var); })*
                None
            }
        }
        impl $crate::css::KeywordEnum for $name {
            fn name(self) -> &'static str { $name::name(self) }
            fn from_name(s: &str) -> Option<Self> { $name::from_name(s) }
        }
    )*};
}
pub(crate) use keywords;

// ---------------------------------------------------------------------------------------------
// Lengths

/// A math expression that still depends on a percentage basis.
#[derive(Clone, Debug, PartialEq)]
pub enum Calc {
    /// `px + percent * basis`
    Linear {
        px: f32,
        percent: f32,
    },
    Sum(Vec<Calc>),
    Scale(Box<Calc>, f32),
    Min(Vec<Calc>),
    Max(Vec<Calc>),
    Round(RoundStrategy, Box<Calc>, Box<Calc>),
    Mod(Box<Calc>, Box<Calc>),
    Rem(Box<Calc>, Box<Calc>),
    Abs(Box<Calc>),
    Hypot(Vec<Calc>),
}

keywords! {
    RoundStrategy { Nearest = "nearest", Up = "up", Down = "down", ToZero = "to-zero" }
}

impl Calc {
    pub fn resolve(&self, basis: f32) -> f32 {
        let all = |v: &[Calc]| v.iter().map(|c| c.resolve(basis)).collect::<Vec<_>>();
        match self {
            Calc::Linear { px, percent } => px + percent * basis,
            Calc::Sum(v) => all(v).iter().sum(),
            Calc::Scale(c, k) => c.resolve(basis) * k,
            Calc::Min(v) => all(v).into_iter().fold(f32::INFINITY, f32::min),
            Calc::Max(v) => all(v).into_iter().fold(f32::NEG_INFINITY, f32::max),
            Calc::Round(s, a, b) => s.apply(a.resolve(basis), b.resolve(basis)),
            Calc::Mod(a, b) => {
                let (a, b) = (a.resolve(basis), b.resolve(basis));
                a - b * (a / b).floor()
            }
            Calc::Rem(a, b) => a.resolve(basis) % b.resolve(basis),
            Calc::Abs(a) => a.resolve(basis).abs(),
            Calc::Hypot(v) => all(v).iter().map(|x| x * x).sum::<f32>().sqrt(),
        }
    }
}

impl RoundStrategy {
    pub fn apply(self, a: f32, b: f32) -> f32 {
        if b == 0.0 {
            return f32::NAN;
        }
        let q = a / b;
        b * match self {
            RoundStrategy::Nearest => (q + 0.5).floor(),
            RoundStrategy::Up => q.ceil(),
            RoundStrategy::Down => q.floor(),
            RoundStrategy::ToZero => q.trunc(),
        }
    }
}

/// `<length-percentage>`
#[derive(Clone, Debug, PartialEq)]
pub enum LengthPercentage {
    Px(f32),
    Percent(f32),
    Calc(Rc<Calc>),
}

impl Default for LengthPercentage {
    fn default() -> Self {
        Self::ZERO
    }
}

impl LengthPercentage {
    pub const ZERO: Self = Self::Px(0.0);

    /// Resolve percentages against `basis`.
    pub fn resolve(&self, basis: f32) -> f32 {
        match self {
            Self::Px(v) => *v,
            Self::Percent(p) => p * basis,
            Self::Calc(c) => c.resolve(basis),
        }
    }

    /// Resolve against a possibly indefinite basis. `None` if a basis is needed and missing.
    pub fn maybe_resolve(&self, basis: Option<f32>) -> Option<f32> {
        match self {
            Self::Px(v) => Some(*v),
            _ => basis.map(|b| self.resolve(b)),
        }
    }

    pub fn has_percent(&self) -> bool {
        !matches!(self, Self::Px(_))
    }

    pub fn is_zero(&self) -> bool {
        matches!(self, Self::Px(v) | Self::Percent(v) if *v == 0.0)
    }
}

/// `auto | <length-percentage>`, for margins and insets.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum LengthPercentageAuto {
    #[default]
    Auto,
    Length(LengthPercentage),
}

impl LengthPercentageAuto {
    pub const ZERO: Self = Self::Length(LengthPercentage::ZERO);
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
    /// `None` when `auto`.
    pub fn resolve(&self, basis: f32) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Length(l) => Some(l.resolve(basis)),
        }
    }
}

/// `width`, `height`, `min-*`, `max-*` and `flex-basis`.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Size {
    #[default]
    Auto,
    /// `none`: only for `max-*`.
    None,
    /// `content`: only for `flex-basis`.
    Content,
    Length(LengthPercentage),
    MinContent,
    MaxContent,
    /// `fit-content` or `fit-content(<length-percentage>)`
    FitContent(Option<LengthPercentage>),
    /// `stretch` / `-webkit-fill-available`
    Stretch,
}

impl Size {
    /// Does it depend on the content?
    pub fn is_intrinsic(&self) -> bool {
        matches!(self, Self::MinContent | Self::MaxContent | Self::FitContent(_))
    }
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
    pub fn length(&self) -> Option<&LengthPercentage> {
        match self {
            Self::Length(l) => Some(l),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sides<T> {
    pub top: T,
    pub right: T,
    pub bottom: T,
    pub left: T,
}

impl<T: Clone> Sides<T> {
    pub fn all(v: T) -> Self {
        Self { top: v.clone(), right: v.clone(), bottom: v.clone(), left: v }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Corners<T> {
    pub top_left: T,
    pub top_right: T,
    pub bottom_right: T,
    pub bottom_left: T,
}

/// An elliptical corner radius (horizontal, vertical).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Radius {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

/// A position or size pair. For positions, percentages refer to (container - object) size.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Position {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
}

impl Position {
    pub const CENTER: Self = Self { x: LengthPercentage::Percent(0.5), y: LengthPercentage::Percent(0.5) };
}

// ---------------------------------------------------------------------------------------------
// Box

keywords! {
    Display {
        Inline = "inline" | "inline flow" | "ruby", None = "none", Contents = "contents", Block = "block" | "block flow",
        InlineBlock = "inline-block" | "inline flow-root", FlowRoot = "flow-root" | "block flow-root", ListItem = "list-item" | "block list-item",
        Flex = "flex" | "block flex", InlineFlex = "inline-flex" | "inline flex", Grid = "grid" | "block grid", InlineGrid = "inline-grid" | "inline grid",
        Table = "table" | "block table", InlineTable = "inline-table" | "inline table", TableRowGroup = "table-row-group", TableHeaderGroup = "table-header-group",
        TableFooterGroup = "table-footer-group", TableRow = "table-row", TableCell = "table-cell", TableColumn = "table-column",
        TableColumnGroup = "table-column-group", TableCaption = "table-caption",
        /// Legacy flexbox; mostly seen with `-webkit-line-clamp`.
        WebkitBox = "-webkit-box", WebkitInlineBox = "-webkit-inline-box",
    }
    PositionKind { Static = "static", Relative = "relative", Absolute = "absolute", Fixed = "fixed", Sticky = "sticky" | "-webkit-sticky" }
    Float { None = "none", Left = "left" | "inline-start", Right = "right" | "inline-end" }
    Clear { None = "none", Left = "left" | "inline-start", Right = "right" | "inline-end", Both = "both" }
    BoxSizing { ContentBox = "content-box", BorderBox = "border-box" }
    Overflow { Visible = "visible", Hidden = "hidden", Clip = "clip", Scroll = "scroll", Auto = "auto" | "overlay" }
    Visibility { Visible = "visible", Hidden = "hidden", Collapse = "collapse" }
    ObjectFit { Fill = "fill", Contain = "contain", Cover = "cover", None = "none", ScaleDown = "scale-down" }
    Isolation { Auto = "auto", Isolate = "isolate" }
    ContentVisibility { Visible = "visible", Auto = "auto", Hidden = "hidden" }
    ContainerType { Normal = "normal", Size = "size", InlineSize = "inline-size" }
    BreakValue {
        Auto = "auto", Avoid = "avoid", Always = "always", Page = "page", Left = "left", Right = "right", Column = "column",
        AvoidPage = "avoid-page", AvoidColumn = "avoid-column", All = "all",
    }
}

impl Display {
    pub fn is_none(self) -> bool {
        self == Display::None
    }
    /// Participates in an inline formatting context (outer display type is `inline`).
    pub fn is_inline_level(self) -> bool {
        use Display::*;
        matches!(self, Inline | InlineBlock | InlineFlex | InlineGrid | InlineTable | WebkitInlineBox)
    }
    /// Internal table box other than `table`/`inline-table` itself.
    pub fn is_table_part(self) -> bool {
        use Display::*;
        matches!(self, TableRowGroup | TableHeaderGroup | TableFooterGroup | TableRow | TableCell | TableColumn | TableColumnGroup | TableCaption)
    }
    pub fn is_flex(self) -> bool {
        matches!(self, Display::Flex | Display::InlineFlex)
    }
    pub fn is_grid(self) -> bool {
        matches!(self, Display::Grid | Display::InlineGrid)
    }
    /// CSS Display "blockification". The engine already applies this to floats, absolutely
    /// positioned boxes, flex/grid items and the root element.
    pub fn blockify(self) -> Self {
        use Display::*;
        match self {
            InlineFlex => Flex,
            InlineGrid => Grid,
            InlineTable => Table,
            WebkitInlineBox => WebkitBox,
            Inline | InlineBlock => Block,
            d if d.is_table_part() => Block,
            d => d,
        }
    }
}

/// `z-index`
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ZIndex {
    #[default]
    Auto,
    Index(i32),
}

/// `aspect-ratio`: `auto`, `<ratio>` or `auto <ratio>`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AspectRatio {
    /// Replaced elements use their natural ratio when true.
    pub auto: bool,
    /// (width, height)
    pub ratio: Option<(f32, f32)>,
}

impl Default for AspectRatio {
    fn default() -> Self {
        Self { auto: true, ratio: None }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum VerticalAlign {
    #[default]
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
    /// Percentages refer to the line height.
    Length(LengthPercentage),
}

/// How far content shows beyond a box with `overflow: clip`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverflowClipMargin {
    pub edge: GeometryBox,
    pub margin: f32,
}

impl Default for OverflowClipMargin {
    fn default() -> Self {
        Self { edge: GeometryBox::PaddingBox, margin: 0.0 }
    }
}

/// What stands in for the content of a box with size containment. `auto` asks for the size it had
/// when it was last visible, which only matters for boxes that skip their content.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ContainIntrinsicSize {
    pub auto: bool,
    pub length: Option<f32>,
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Contain: u8 {
        const LAYOUT = 1;
        const PAINT = 2;
        const SIZE = 4;
        const INLINE_SIZE = 8;
        const STYLE = 16;
    }
}

// ---------------------------------------------------------------------------------------------
// Flex, grid, alignment

keywords! {
    FlexDirection { Row = "row", RowReverse = "row-reverse", Column = "column", ColumnReverse = "column-reverse" }
    FlexWrap { NoWrap = "nowrap", Wrap = "wrap", WrapReverse = "wrap-reverse" }
    /// `align-content` and `justify-content`
    AlignContent {
        Normal = "normal", Start = "start", End = "end", FlexStart = "flex-start", FlexEnd = "flex-end", Center = "center",
        Stretch = "stretch", SpaceBetween = "space-between", SpaceAround = "space-around", SpaceEvenly = "space-evenly",
        Baseline = "baseline" | "first baseline", LastBaseline = "last baseline", Left = "left", Right = "right",
    }
    /// `align-items`, `justify-items`, `align-self` and `justify-self`. `Auto` only appears on `*-self`.
    AlignItems {
        Normal = "normal" | "legacy", Auto = "auto", Stretch = "stretch", Start = "start", End = "end", SelfStart = "self-start", SelfEnd = "self-end",
        FlexStart = "flex-start", FlexEnd = "flex-end", Center = "center" | "anchor-center", Baseline = "baseline" | "first baseline",
        LastBaseline = "last baseline", Left = "left", Right = "right",
    }
    /// What happens to an aligned box that is too large. `Default` differs only for positioned boxes.
    Safety { Default = "", Safe = "safe", Unsafe = "unsafe" }
    GridAutoFlow { Row = "row", Column = "column", RowDense = "dense" | "row dense" | "dense row", ColumnDense = "column dense" | "dense column" }
}

/// An alignment keyword that may have `safe` or `unsafe` in front.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Aligned<T> {
    pub to: T,
    pub safety: Safety,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TrackBreadth {
    #[default]
    Auto,
    Length(LengthPercentage),
    /// `fr`
    Flex(f32),
    MinContent,
    MaxContent,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrackSize {
    Breadth(TrackBreadth),
    MinMax(TrackBreadth, TrackBreadth),
    FitContent(LengthPercentage),
}

impl Default for TrackSize {
    fn default() -> Self {
        Self::Breadth(TrackBreadth::Auto)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepeatCount {
    Count(u32),
    AutoFill,
    AutoFit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrackListItem {
    Track(TrackSize),
    Repeat {
        count: RepeatCount,
        tracks: Vec<TrackSize>,
        /// `tracks.len() + 1` entries.
        line_names: Vec<Vec<Str>>,
    },
}

/// `grid-template-rows` / `grid-template-columns`. Empty `items` means `none`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackList {
    pub items: Vec<TrackListItem>,
    /// Names before each item and after the last: `items.len() + 1` entries, or empty for `none`.
    pub line_names: Vec<Vec<Str>>,
    pub subgrid: bool,
}

/// A named area; lines are 1-based like CSS grid lines, ends exclusive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridArea {
    pub name: Str,
    pub row_start: u32,
    pub row_end: u32,
    pub column_start: u32,
    pub column_end: u32,
}

/// `grid-template-areas`. Zero rows means `none`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GridAreas {
    pub areas: Vec<GridArea>,
    pub rows: u32,
    pub columns: u32,
    /// Normalized row strings, for serialization.
    pub strings: Vec<Str>,
}

/// `grid-row-start` and friends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GridLine {
    #[default]
    Auto,
    Line(i32),
    /// A bare name can match an area edge, unlike an explicitly numbered line.
    Named(Str, Option<i32>),
    Span(u32),
    SpanNamed(Str, u32),
}

/// `normal | <length-percentage>` for `row-gap`/`column-gap` (`None` is `normal`).
pub type Gap = Option<LengthPercentage>;

// ---------------------------------------------------------------------------------------------
// Fonts and text

keywords! {
    GenericFamily {
        Serif = "serif", SansSerif = "sans-serif", Monospace = "monospace", Cursive = "cursive", Fantasy = "fantasy", SystemUi = "system-ui",
        UiSansSerif = "ui-sans-serif", UiSerif = "ui-serif", UiMonospace = "ui-monospace", UiRounded = "ui-rounded", Emoji = "emoji", Math = "math",
    }
    FontVariantCaps {
        Normal = "normal", SmallCaps = "small-caps", AllSmallCaps = "all-small-caps", PetiteCaps = "petite-caps",
        AllPetiteCaps = "all-petite-caps", Unicase = "unicase", TitlingCaps = "titling-caps",
    }
    FontKerning { Auto = "auto", Normal = "normal", None = "none" }
    FontOpticalSizing { Auto = "auto", None = "none" }
    TextRendering { Auto = "auto", OptimizeSpeed = "optimizeSpeed", OptimizeLegibility = "optimizeLegibility", GeometricPrecision = "geometricPrecision" }
    FontSmoothing { Auto = "auto", None = "none", Antialiased = "antialiased" | "grayscale", SubpixelAntialiased = "subpixel-antialiased" }
    TextAlign {
        Start = "start", End = "end", Left = "left", Right = "right", Center = "center", Justify = "justify", JustifyAll = "justify-all",
        MatchParent = "match-parent",
        WebkitLeft = "-webkit-left", WebkitRight = "-webkit-right", WebkitCenter = "-webkit-center",
    }
    TextAlignLast { Auto = "auto", Start = "start", End = "end", Left = "left", Right = "right", Center = "center", Justify = "justify", MatchParent = "match-parent" }
    TextTransform { None = "none", Uppercase = "uppercase", Lowercase = "lowercase", Capitalize = "capitalize", FullWidth = "full-width", FullSizeKana = "full-size-kana" }
    WhiteSpaceCollapse {
        Collapse = "collapse", Preserve = "preserve", PreserveBreaks = "preserve-breaks", PreserveSpaces = "preserve-spaces", BreakSpaces = "break-spaces",
    }
    TextWrapMode { Wrap = "wrap", NoWrap = "nowrap" }
    TextWrapStyle { Auto = "auto", Balance = "balance", Pretty = "pretty", Stable = "stable" }
    WordBreak {
        Normal = "normal", BreakAll = "break-all", KeepAll = "keep-all", KeepHangul = "keep-hangul",
        BreakWord = "break-word", AutoPhrase = "auto-phrase", Manual = "manual",
    }
    OverflowWrap { Normal = "normal", BreakWord = "break-word", Anywhere = "anywhere" }
    LineBreak { Auto = "auto", Loose = "loose", Normal = "normal", Strict = "strict", Anywhere = "anywhere" }
    Hyphens { Manual = "manual", None = "none", Auto = "auto" }
    Direction { Ltr = "ltr", Rtl = "rtl" }
    UnicodeBidi {
        Normal = "normal", Embed = "embed", Isolate = "isolate", BidiOverride = "bidi-override", IsolateOverride = "isolate-override", Plaintext = "plaintext",
    }
    WritingMode {
        HorizontalTb = "horizontal-tb" | "lr" | "lr-tb" | "rl", VerticalRl = "vertical-rl" | "tb" | "tb-rl", VerticalLr = "vertical-lr" | "tb-lr",
        SidewaysRl = "sideways-rl", SidewaysLr = "sideways-lr",
    }
    TextOrientation { Mixed = "mixed", Upright = "upright", Sideways = "sideways" }
    TextDecorationStyle { Solid = "solid", Double = "double", Dotted = "dotted", Dashed = "dashed", Wavy = "wavy" }
    SkipInk { Auto = "auto", None = "none", All = "all" }
    UnderlinePosition { Auto = "auto", Under = "under", FromFont = "from-font", Left = "left", Right = "right" }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FontFamily {
    Named(Str),
    Generic(GenericFamily),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    /// Degrees; the CSS default is 14.
    Oblique(f32),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum LineHeight {
    #[default]
    Normal,
    /// Multiple of the element's own font size.
    Number(f32),
    Px(f32),
}

/// A 4-byte OpenType tag and value, from `font-feature-settings` and `font-variation-settings`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSetting {
    pub tag: [u8; 4],
    pub value: f32,
}

/// `font-variant-numeric`, `-ligatures`, `-east-asian` and `-position` keywords, kept as one
/// set of OpenType features to switch on or off.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontVariantList(pub Vec<Str>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Casing {
    Default,
    Turkic,
    Dutch,
}

impl TextTransform {
    /// Apply the same mapping to layout, innerText and selections. Return the
    /// number of extra UTF-16 code units consumed for two-character mappings.
    pub fn apply(self, c: char, first: bool, casing: Casing, rest: &mut std::str::Chars<'_>, mut push: impl FnMut(char)) -> u32 {
        match self {
            Self::Capitalize if first && casing == Casing::Dutch && matches!(c, 'i' | 'I') && rest.as_str().starts_with(['j', 'J']) => {
                rest.next();
                push('I');
                push('J');
                return 1;
            }
            Self::Uppercase | Self::Capitalize if self == Self::Uppercase || first => {
                if c == 'i' && casing == Casing::Turkic {
                    push('İ');
                } else {
                    c.to_uppercase().for_each(push);
                }
            }
            Self::Lowercase if casing == Casing::Turkic && c == 'I' => {
                if rest.as_str().starts_with('\u{307}') {
                    rest.next();
                    push('i');
                    return 1;
                }
                push('ı');
            }
            Self::Lowercase if casing == Casing::Turkic && c == 'İ' => push('i'),
            Self::Lowercase => c.to_lowercase().for_each(push),
            Self::FullWidth => push(match c {
                '!'..='~' => char::from_u32(c as u32 + 0xfee0).unwrap_or(c),
                ' ' => '\u{3000}',
                _ => c,
            }),
            Self::FullSizeKana => {
                // CSS Text, Small Kana Mappings, including half-width and supplementary kana.
                const SMALL: &str = "ぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿｧｨｩｪｫｬｭｮｯ𛄲𛅐𛅑𛅒𛅕𛅤𛅥𛅦𛅧";
                const LARGE: &str = "あいうえおつやゆよわかけアイウエオツヤユヨワカケクシストヌハヒフヘホムラリルレロｱｲｳｴｵﾔﾕﾖﾂこゐゑをコヰヱヲン";
                push(SMALL.chars().zip(LARGE.chars()).find_map(|(s, l)| (s == c).then_some(l)).unwrap_or(c));
            }
            _ => push(c),
        }
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TabSize {
    /// Multiple of the space advance.
    Spaces(f32),
    Px(f32),
}

impl Default for TabSize {
    fn default() -> Self {
        Self::Spaces(8.0)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextIndent {
    pub length: LengthPercentage,
    pub hanging: bool,
    pub each_line: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HyphenateCharacter {
    #[default]
    Auto,
    String(Str),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TextOverflow {
    #[default]
    Clip,
    Ellipsis,
    String(Str),
}

bitflags! {
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct TextDecorationLine: u8 {
        const UNDERLINE = 1;
        const OVERLINE = 2;
        const LINE_THROUGH = 4;
        const BLINK = 8;
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum TextDecorationThickness {
    #[default]
    Auto,
    FromFont,
    /// Percentages refer to 1em.
    Length(LengthPercentage),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: Color,
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    /// Always 0 for text shadows.
    pub spread: f32,
    pub inset: bool,
}

// ---------------------------------------------------------------------------------------------
// Backgrounds, borders, images

keywords! {
    BorderStyle {
        None = "none", Hidden = "hidden", Dotted = "dotted", Dashed = "dashed", Solid = "solid", Double = "double", Groove = "groove",
        Ridge = "ridge", Inset = "inset", Outset = "outset",
        /// `outline-style: auto` only.
        Auto = "auto",
    }
    RepeatStyle { Repeat = "repeat", NoRepeat = "no-repeat", Space = "space", Round = "round" }
    Attachment { Scroll = "scroll", Fixed = "fixed", Local = "local" }
    /// `background-origin`/`-clip`, `mask-origin`/`-clip`, `clip-path` boxes and `transform-box`.
    GeometryBox {
        BorderBox = "border-box", PaddingBox = "padding-box", ContentBox = "content-box", Text = "text", MarginBox = "margin-box",
        FillBox = "fill-box", StrokeBox = "stroke-box", ViewBox = "view-box", NoClip = "no-clip",
    }
    BlendMode {
        Normal = "normal", Multiply = "multiply", Screen = "screen", Overlay = "overlay", Darken = "darken", Lighten = "lighten",
        ColorDodge = "color-dodge", ColorBurn = "color-burn", HardLight = "hard-light", SoftLight = "soft-light", Difference = "difference",
        Exclusion = "exclusion", Hue = "hue", Saturation = "saturation", Color = "color", Luminosity = "luminosity",
        PlusLighter = "plus-lighter", PlusDarker = "plus-darker",
    }
    ImageRendering { Auto = "auto", Smooth = "smooth", CrispEdges = "crisp-edges" | "-webkit-optimize-contrast", Pixelated = "pixelated" }
    MaskMode { MatchSource = "match-source", Alpha = "alpha", Luminance = "luminance" }
    MaskComposite { Add = "add" | "source-over", Subtract = "subtract" | "source-out", Intersect = "intersect" | "source-in", Exclude = "exclude" | "xor" }
}

impl BorderStyle {
    /// Takes up space (border widths compute to 0 otherwise).
    pub fn is_visible(self) -> bool {
        !matches!(self, BorderStyle::None | BorderStyle::Hidden)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Image {
    #[default]
    None,
    Url(Str),
    Gradient(Rc<Gradient>),
    /// `image-set()`
    Set(Rc<[ImageOption]>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ImageOption {
    pub image: Image,
    /// Pixels per CSS pixel.
    pub density: f32,
    /// MIME type.
    pub kind: Option<Str>,
}

impl Image {
    /// What to show on a screen with so many pixels per CSS pixel, and the picture's own density.
    pub fn for_screen(&self, scale: f32) -> (&Image, f32) {
        let Self::Set(options) = self else { return (self, 1.0) };
        let known = |o: &&ImageOption| {
            let types = ["image/png", "image/jpeg", "image/jpg", "image/gif", "image/webp", "image/svg+xml", "image/bmp", "image/x-icon", "image/vnd.microsoft.icon"];
            o.kind.as_ref().is_none_or(|k| types.iter().any(|t| k.eq_ignore_ascii_case(t))) && o.density > 0.0
        };
        let options = || options.iter().filter(known);
        // The first of equal ones wins.
        let enough = options().filter(|o| o.density >= scale).reduce(|a, b| if b.density < a.density { b } else { a });
        let best = enough.or_else(|| options().reduce(|a, b| if b.density > a.density { b } else { a }));
        best.map_or((&Self::None, 1.0), |o| (&o.image, o.density))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub repeating: bool,
    pub stops: Vec<GradientStop>,
    pub interpolation: crate::color::Interpolation,
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientKind {
    Linear(LinearDirection),
    Radial {
        shape: RadialShape,
        position: Position,
    },
    /// `from` in degrees, clockwise from the top.
    Conic {
        from: f32,
        position: Position,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LinearDirection {
    /// Degrees; 0 points up, 90 right. The default is 180.
    Angle(f32),
    /// `to right`, `to bottom left`, ... as (x, y) in {-1, 0, 1}, y down.
    To(i8, i8),
}

#[derive(Clone, Debug, PartialEq)]
pub enum RadialShape {
    /// Explicit radii (equal for circles).
    Circle(f32),
    Ellipse(LengthPercentage, LengthPercentage),
    /// Sized by keyword.
    Extent {
        circle: bool,
        extent: RadialExtent,
    },
}

keywords! {
    RadialExtent { FarthestCorner = "farthest-corner", ClosestSide = "closest-side", ClosestCorner = "closest-corner", FarthestSide = "farthest-side" }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GradientStop {
    /// Conic gradient positions are percentages of a full turn.
    Color { color: Color, position: Option<LengthPercentage> },
    /// Midpoint hint between two color stops.
    Hint(LengthPercentage),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BackgroundSize {
    Cover,
    Contain,
    /// `None` is `auto`.
    Size(Option<LengthPercentage>, Option<LengthPercentage>),
}

impl Default for BackgroundSize {
    fn default() -> Self {
        Self::Size(None, None)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackgroundRepeat {
    pub x: RepeatStyle,
    pub y: RepeatStyle,
}

/// Number or percentage used by `border-image-slice` / `-width` / `-outset`.
#[derive(Clone, Debug, PartialEq)]
pub enum BorderImageLength {
    Auto,
    Number(f32),
    Length(LengthPercentage),
}

#[derive(Clone, Debug, PartialEq)]
pub struct BorderImageSlice {
    pub sides: Sides<BorderImageLength>,
    pub fill: bool,
}

keywords! {
    BorderImageRepeatStyle { Stretch = "stretch", Repeat = "repeat", Round = "round", Space = "space" }
}

// ---------------------------------------------------------------------------------------------
// Effects

/// One transform function. Angles are degrees.
#[derive(Clone, Debug, PartialEq)]
pub enum TransformOp {
    Matrix([f32; 6]),
    /// Column-major.
    Matrix3d(Box<[f32; 16]>),
    Translate(LengthPercentage, LengthPercentage),
    Translate3d(LengthPercentage, LengthPercentage, f32),
    Scale(f32, f32),
    Scale3d(f32, f32, f32),
    Rotate(f32),
    /// Axis and angle.
    Rotate3d(f32, f32, f32, f32),
    Skew(f32, f32),
    /// `None` is `perspective(none)`.
    Perspective(Option<f32>),
}

/// The `translate` property.
#[derive(Clone, Debug, PartialEq)]
pub struct Translate {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
    pub z: f32,
}

/// The `rotate` property: axis and degrees.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rotate {
    pub axis: (f32, f32, f32),
    pub angle: f32,
}

/// `transform-origin`
#[derive(Clone, Debug, PartialEq)]
pub struct TransformOrigin {
    pub x: LengthPercentage,
    pub y: LengthPercentage,
    pub z: f32,
}

impl Default for TransformOrigin {
    fn default() -> Self {
        Self { x: LengthPercentage::Percent(0.5), y: LengthPercentage::Percent(0.5), z: 0.0 }
    }
}

keywords! {
    TransformStyle { Flat = "flat", Preserve3d = "preserve-3d" }
    BackfaceVisibility { Visible = "visible", Hidden = "hidden" }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FilterOp {
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    /// Degrees.
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow(Shadow),
    Url(Str),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ShapeRadius {
    ClosestSide,
    FarthestSide,
    Length(LengthPercentage),
}

#[derive(Clone, Debug, PartialEq)]
pub enum BasicShape {
    Inset {
        sides: Sides<LengthPercentage>,
        radius: Corners<Radius>,
    },
    Circle {
        radius: ShapeRadius,
        position: Position,
    },
    Ellipse {
        x: ShapeRadius,
        y: ShapeRadius,
        position: Position,
    },
    Polygon {
        even_odd: bool,
        points: Vec<Position>,
    },
    /// SVG path data.
    Path {
        even_odd: bool,
        data: Str,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum ClipPath {
    #[default]
    None,
    Url(Str),
    Shape(Rc<BasicShape>, GeometryBox),
    Box(GeometryBox),
}

bitflags! {
    /// What `will-change` implies for painting; other names are ignored.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct WillChange: u8 {
        const TRANSFORM = 1;
        const OPACITY = 2;
        const FILTER = 4;
        const SCROLL_POSITION = 8;
        const CONTENTS = 16;
        const POSITION = 32;
        const OTHER = 64;
    }
}

// ---------------------------------------------------------------------------------------------
// Generated content, lists, tables, UI

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Content {
    #[default]
    Normal,
    None,
    Items(Vec<ContentItem>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ContentItem {
    String(Str),
    Image(Image),
    Counter {
        name: Str,
        style: ListStyleType,
    },
    Counters {
        name: Str,
        separator: Str,
        style: ListStyleType,
    },
    OpenQuote,
    CloseQuote,
    NoOpenQuote,
    NoCloseQuote,
    /// Already replaced by `String` in styles returned from the engine.
    Attr {
        name: Str,
        fallback: Str,
    },
}

/// One `counter-reset` / `counter-increment` / `counter-set` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CounterChange {
    pub name: Str,
    pub value: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Quotes {
    #[default]
    Auto,
    None,
    Pairs(Vec<(Str, Str)>),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ListStyleType {
    #[default]
    Disc,
    None,
    /// A named counter style other than `disc`, lower-case (`decimal`, `lower-roman`, ...).
    Named(Str),
    String(Str),
}

keywords! {
    ListStylePosition { Outside = "outside", Inside = "inside" }
    TableLayout { Auto = "auto", Fixed = "fixed" }
    BorderCollapse { Separate = "separate", Collapse = "collapse" }
    CaptionSide { Top = "top", Bottom = "bottom" }
    EmptyCells { Show = "show", Hide = "hide" }
    Resize { None = "none", Both = "both", Horizontal = "horizontal" | "inline", Vertical = "vertical" | "block" }
    Appearance { None = "none", Auto = "auto", Textfield = "textfield", MenulistButton = "menulist-button", Button = "button", Checkbox = "checkbox",
        Radio = "radio", Menulist = "menulist", Listbox = "listbox", Searchfield = "searchfield", Textarea = "textarea", Meter = "meter",
        ProgressBar = "progress-bar", SliderHorizontal = "slider-horizontal", SquareButton = "square-button", PushButton = "push-button" }
    PointerEvents {
        Auto = "auto", None = "none", VisiblePainted = "visiblePainted", VisibleFill = "visibleFill", VisibleStroke = "visibleStroke",
        Visible = "visible", Painted = "painted", Fill = "fill", Stroke = "stroke", All = "all", BoundingBox = "bounding-box",
    }
    UserSelect { Auto = "auto", Text = "text", None = "none", All = "all", Contain = "contain" }
    CursorKind {
        Auto = "auto", Default = "default", None = "none", ContextMenu = "context-menu", Help = "help", Pointer = "pointer", Progress = "progress",
        Wait = "wait", Cell = "cell", Crosshair = "crosshair", Text = "text", VerticalText = "vertical-text", Alias = "alias", Copy = "copy",
        Move = "move", NoDrop = "no-drop", NotAllowed = "not-allowed", Grab = "grab" | "-webkit-grab", Grabbing = "grabbing" | "-webkit-grabbing",
        EResize = "e-resize", NResize = "n-resize", NeResize = "ne-resize", NwResize = "nw-resize", SResize = "s-resize", SeResize = "se-resize",
        SwResize = "sw-resize", WResize = "w-resize", EwResize = "ew-resize", NsResize = "ns-resize", NeswResize = "nesw-resize",
        NwseResize = "nwse-resize", ColResize = "col-resize", RowResize = "row-resize", AllScroll = "all-scroll",
        ZoomIn = "zoom-in" | "-webkit-zoom-in", ZoomOut = "zoom-out" | "-webkit-zoom-out",
    }
    AppRegion { None = "none", Drag = "drag", NoDrag = "no-drag" }
    ScrollBehavior { Auto = "auto", Smooth = "smooth" }
    ScrollbarWidth { Auto = "auto", Thin = "thin", None = "none" }
    ScrollbarGutter { Auto = "auto", Stable = "stable", StableBothEdges = "stable both-edges" | "both-edges stable" }
    OverscrollBehavior { Auto = "auto", Contain = "contain", None = "none" }
    TouchAction { Auto = "auto", None = "none", PanX = "pan-x", PanY = "pan-y", Manipulation = "manipulation", PinchZoom = "pinch-zoom" }
    ScrollSnapAlign { None = "none", Start = "start", End = "end", Center = "center" }
    ScrollSnapStop { Normal = "normal", Always = "always" }
    ColumnFill { Balance = "balance", Auto = "auto" }
    ColumnSpan { None = "none", All = "all" }
    FieldSizing { Fixed = "fixed", Content = "content" }
    ForcedColorAdjust { Auto = "auto", None = "none", PreserveParentColor = "preserve-parent-color" }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cursor {
    /// Custom images to try first: url and optional hotspot.
    pub images: Vec<(Str, Option<(f32, f32)>)>,
    pub kind: CursorKind,
}

/// `accent-color` and `caret-color`: `None` is `auto`.
pub type ColorOrAuto = Option<Color>;

/// `color-scheme`; both false is `normal`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorScheme {
    pub light: bool,
    pub dark: bool,
    pub only: bool,
}

/// `scrollbar-color: <thumb> <track>`
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollbarColor {
    pub thumb: Color,
    pub track: Color,
}

/// `scroll-snap-type`; `None` axis is `none`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollSnapType {
    pub x: bool,
    pub y: bool,
    pub mandatory: bool,
}

// ---------------------------------------------------------------------------------------------
// SVG

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Paint {
    #[default]
    None,
    Color(Color),
    /// `url(#id)` with optional fallback.
    Url(Str, Option<Color>),
    ContextFill,
    ContextStroke,
}

keywords! {
    FillRule { NonZero = "nonzero", EvenOdd = "evenodd" }
    LineCap { Butt = "butt", Round = "round", Square = "square" }
    LineJoin { Miter = "miter", Round = "round", Bevel = "bevel" }
    TextAnchor { Start = "start", Middle = "middle", End = "end" }
    DominantBaseline {
        Auto = "auto", Alphabetic = "alphabetic", Ideographic = "ideographic", Middle = "middle", Central = "central", Mathematical = "mathematical",
        Hanging = "hanging", TextTop = "text-top" | "text-before-edge", TextBottom = "text-bottom" | "text-after-edge",
    }
    VectorEffect { None = "none", NonScalingStroke = "non-scaling-stroke" }
    ColorInterpolation { SRgb = "sRGB", Auto = "auto", LinearRgb = "linearRGB" }
    ShapeRendering { Auto = "auto", OptimizeSpeed = "optimizeSpeed", CrispEdges = "crispEdges", GeometricPrecision = "geometricPrecision" }
}

// ---------------------------------------------------------------------------------------------
// Transitions and animations

keywords! {
    AnimationDirection { Normal = "normal", Reverse = "reverse", Alternate = "alternate", AlternateReverse = "alternate-reverse" }
    AnimationFillMode { None = "none", Forwards = "forwards", Backwards = "backwards", Both = "both" }
    AnimationPlayState { Running = "running", Paused = "paused" }
    AnimationComposition { Replace = "replace", Add = "add", Accumulate = "accumulate" }
    TransitionBehavior { Normal = "normal", AllowDiscrete = "allow-discrete" }
    StepPosition { JumpEnd = "end" | "jump-end", JumpStart = "start" | "jump-start", JumpNone = "jump-none", JumpBoth = "jump-both" }
}

#[derive(Clone, Debug, PartialEq)]
pub enum TimingFunction {
    CubicBezier(f32, f32, f32, f32),
    Steps(u32, StepPosition),
    /// (input, output) points, inputs non-decreasing.
    Linear(Rc<[(f32, f32)]>),
}

impl Default for TimingFunction {
    /// `ease`
    fn default() -> Self {
        Self::CubicBezier(0.25, 0.1, 0.25, 1.0)
    }
}

/// One `transition-property` entry.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TransitionProperty {
    #[default]
    All,
    None,
    /// Longhand or shorthand property name, lower-case; custom properties keep their case.
    Property(Str),
}
