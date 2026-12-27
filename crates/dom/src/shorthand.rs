//! Shorthand properties: splitting one declaration into longhand texts, and the reverse for
//! serialization. Working on text keeps units and leaves all value parsing to the longhands.

use crate::color::Color;
use crate::css::*;
use crate::grammar::*;
use crate::properties::{LonghandId, PropertyId, Value};
use crate::values::*;
use cssparser::{Parser, Token};
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    /// One to four values: top, right, bottom, left.
    Four,
    /// One or two values.
    Two,
    /// Optional parts in any order.
    Any,
    Border,
    Radius,
    Flex,
    /// `start / end` grid lines, 2 or 4.
    Lines,
    GridTemplate,
    Grid,
    /// Two axes of a layer position.
    Position,
    Background,
    Mask,
    Font,
    FontVariant,
    Transition,
    Animation,
    WhiteSpace,
    TextWrap,
    BorderImage,
    Container,
    All,
}

macro_rules! shorthands {
    ($($id:ident $name:literal $shape:ident $longhands:literal;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum ShorthandId { $($id),* }
        impl ShorthandId {
            pub const ALL: &'static [Self] = &[$(Self::$id),*];
            pub fn name(self) -> &'static str { match self { $(Self::$id => $name),* } }
            fn shape(self) -> Shape { match self { $(Self::$id => Shape::$shape),* } }
            fn names(self) -> &'static str { match self { $(Self::$id => $longhands),* } }
        }
    };
}

// Larger shorthands come first so that serialization prefers them.
shorthands! {
    All "all" All "";
    Border "border" Border "border-top-width border-right-width border-bottom-width border-left-width border-top-style border-right-style border-bottom-style border-left-style border-top-color border-right-color border-bottom-color border-left-color";
    BorderWidth "border-width" Four "border-top-width border-right-width border-bottom-width border-left-width";
    BorderStyle "border-style" Four "border-top-style border-right-style border-bottom-style border-left-style";
    BorderColor "border-color" Four "border-top-color border-right-color border-bottom-color border-left-color";
    BorderTop "border-top" Any "border-top-width border-top-style border-top-color";
    BorderRight "border-right" Any "border-right-width border-right-style border-right-color";
    BorderBottom "border-bottom" Any "border-bottom-width border-bottom-style border-bottom-color";
    BorderLeft "border-left" Any "border-left-width border-left-style border-left-color";
    BorderInline "border-inline" Border "border-inline-start-width border-inline-end-width border-inline-start-style border-inline-end-style border-inline-start-color border-inline-end-color";
    BorderBlock "border-block" Border "border-block-start-width border-block-end-width border-block-start-style border-block-end-style border-block-start-color border-block-end-color";
    BorderInlineStart "border-inline-start" Any "border-inline-start-width border-inline-start-style border-inline-start-color";
    BorderInlineEnd "border-inline-end" Any "border-inline-end-width border-inline-end-style border-inline-end-color";
    BorderBlockStart "border-block-start" Any "border-block-start-width border-block-start-style border-block-start-color";
    BorderBlockEnd "border-block-end" Any "border-block-end-width border-block-end-style border-block-end-color";
    BorderInlineWidth "border-inline-width" Two "border-inline-start-width border-inline-end-width";
    BorderInlineStyle "border-inline-style" Two "border-inline-start-style border-inline-end-style";
    BorderInlineColor "border-inline-color" Two "border-inline-start-color border-inline-end-color";
    BorderBlockWidth "border-block-width" Two "border-block-start-width border-block-end-width";
    BorderBlockStyle "border-block-style" Two "border-block-start-style border-block-end-style";
    BorderBlockColor "border-block-color" Two "border-block-start-color border-block-end-color";
    BorderRadius "border-radius" Radius "border-top-left-radius border-top-right-radius border-bottom-right-radius border-bottom-left-radius";
    BorderImage "border-image" BorderImage "border-image-source border-image-slice border-image-width border-image-outset border-image-repeat";
    Outline "outline" Any "outline-width outline-style outline-color";
    Size "size" Two "width height";
    MinSize "min-size" Two "min-width min-height";
    MaxSize "max-size" Two "max-width max-height";
    Margin "margin" Four "margin-top margin-right margin-bottom margin-left";
    MarginInline "margin-inline" Two "margin-inline-start margin-inline-end";
    MarginBlock "margin-block" Two "margin-block-start margin-block-end";
    Padding "padding" Four "padding-top padding-right padding-bottom padding-left";
    PaddingInline "padding-inline" Two "padding-inline-start padding-inline-end";
    PaddingBlock "padding-block" Two "padding-block-start padding-block-end";
    Inset "inset" Four "top right bottom left";
    InsetInline "inset-inline" Two "inset-inline-start inset-inline-end";
    InsetBlock "inset-block" Two "inset-block-start inset-block-end";
    ScrollMargin "scroll-margin" Four "scroll-margin-top scroll-margin-right scroll-margin-bottom scroll-margin-left";
    ScrollMarginInline "scroll-margin-inline" Two "scroll-margin-inline-start scroll-margin-inline-end";
    ScrollMarginBlock "scroll-margin-block" Two "scroll-margin-block-start scroll-margin-block-end";
    ScrollPadding "scroll-padding" Four "scroll-padding-top scroll-padding-right scroll-padding-bottom scroll-padding-left";
    ScrollPaddingInline "scroll-padding-inline" Two "scroll-padding-inline-start scroll-padding-inline-end";
    ScrollPaddingBlock "scroll-padding-block" Two "scroll-padding-block-start scroll-padding-block-end";
    Overflow "overflow" Two "overflow-x overflow-y";
    OverscrollBehavior "overscroll-behavior" Two "overscroll-behavior-x overscroll-behavior-y";
    ContainIntrinsicSize "contain-intrinsic-size" Two "contain-intrinsic-width contain-intrinsic-height";
    Gap "gap" Two "row-gap column-gap";
    PlaceContent "place-content" Two "align-content justify-content";
    PlaceItems "place-items" Two "align-items justify-items";
    PlaceSelf "place-self" Two "align-self justify-self";
    Flex "flex" Flex "flex-grow flex-shrink flex-basis";
    FlexFlow "flex-flow" Any "flex-direction flex-wrap";
    Grid "grid" Grid "grid-template-rows grid-template-columns grid-template-areas grid-auto-rows grid-auto-columns grid-auto-flow";
    GridTemplate "grid-template" GridTemplate "grid-template-rows grid-template-columns grid-template-areas";
    GridArea "grid-area" Lines "grid-row-start grid-column-start grid-row-end grid-column-end";
    GridRow "grid-row" Lines "grid-row-start grid-row-end";
    GridColumn "grid-column" Lines "grid-column-start grid-column-end";
    Background "background" Background "background-image background-position-x background-position-y background-size background-repeat background-attachment background-origin background-clip background-color";
    BackgroundPosition "background-position" Position "background-position-x background-position-y";
    Mask "mask" Mask "mask-image mask-position-x mask-position-y mask-size mask-repeat mask-origin mask-clip mask-composite mask-mode";
    MaskPosition "mask-position" Position "mask-position-x mask-position-y";
    Font "font" Font "font-style font-variant-caps font-weight font-stretch font-size line-height font-family font-kerning font-variant-ligatures font-variant-numeric font-variant-east-asian font-variant-position font-feature-settings font-variation-settings font-optical-sizing";
    FontVariant "font-variant" FontVariant "font-variant-caps font-variant-ligatures font-variant-numeric font-variant-east-asian font-variant-position";
    ListStyle "list-style" Any "list-style-position list-style-type list-style-image";
    TextDecoration "text-decoration" Any "text-decoration-line text-decoration-style text-decoration-color text-decoration-thickness";
    TextStroke "-webkit-text-stroke" Any "-webkit-text-stroke-width -webkit-text-stroke-color";
    WhiteSpace "white-space" WhiteSpace "white-space-collapse text-wrap-mode";
    TextWrap "text-wrap" TextWrap "text-wrap-mode text-wrap-style";
    Columns "columns" Any "column-width column-count";
    ColumnRule "column-rule" Any "column-rule-width column-rule-style column-rule-color";
    Transition "transition" Transition "transition-duration transition-timing-function transition-delay transition-behavior transition-property";
    Animation "animation" Animation "animation-duration animation-timing-function animation-delay animation-iteration-count animation-direction animation-fill-mode animation-play-state animation-composition animation-name";
    Container "container" Container "container-name container-type";
}

/// Longhands of `border` that it only resets.
const BORDER_RESETS: [LonghandId; 5] = [
    LonghandId::BorderImageSource,
    LonghandId::BorderImageSlice,
    LonghandId::BorderImageWidth,
    LonghandId::BorderImageOutset,
    LonghandId::BorderImageRepeat,
];

pub type Expanded = Vec<(PropertyId, String)>;

/// The initial value as it cascades: border widths are `medium` until a style is known.
pub(crate) fn initial_value(id: LonghandId) -> Value {
    use LonghandId::*;
    match id {
        BorderTopWidth => Value::BorderTopWidth(3.0),
        BorderRightWidth => Value::BorderRightWidth(3.0),
        BorderBottomWidth => Value::BorderBottomWidth(3.0),
        BorderLeftWidth => Value::BorderLeftWidth(3.0),
        OutlineWidth => Value::OutlineWidth(3.0),
        ColumnRuleWidth => Value::ColumnRuleWidth(3.0),
        id => crate::style::ComputedStyle::initial().get(id),
    }
}

pub(crate) fn initial_text(id: PropertyId) -> &'static str {
    static TEXTS: OnceLock<Vec<String>> = OnceLock::new();
    let texts = TEXTS.get_or_init(|| LonghandId::ALL.iter().map(|&l| initial_value(l).to_css()).collect());
    &texts[prototype(id) as usize]
}

/// The physical longhand that shares the grammar of `id`.
pub(crate) fn prototype(id: PropertyId) -> LonghandId {
    match id {
        PropertyId::Longhand(l) => l,
        PropertyId::Logical(l) => l.prototype(),
        PropertyId::Shorthand(_) => unreachable!("shorthands have no grammar of their own"),
    }
}

fn cx() -> Cx<'static> {
    Cx::new(Env::default())
}

/// Check one longhand value (one item of a list) and return its source text.
fn take(p: &mut Parser, id: PropertyId) -> Res<String> {
    take_with(p, |p| prototype(id).parse_item(p, &cx()))
}

fn take_with(p: &mut Parser, f: impl FnOnce(&mut Parser) -> Res<()>) -> Res<String> {
    p.skip_whitespace();
    let start = p.position();
    p.try_parse(f)?;
    Ok(p.slice_from(start).trim().to_owned())
}

fn long(id: LonghandId) -> PropertyId {
    PropertyId::Longhand(id)
}

impl ShorthandId {
    pub fn longhands(self) -> &'static [PropertyId] {
        static TABLE: OnceLock<Vec<Vec<PropertyId>>> = OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let resolve = |s: &ShorthandId| match s {
                ShorthandId::All => {
                    LonghandId::ALL.iter().filter(|l| !matches!(l, LonghandId::Direction | LonghandId::UnicodeBidi)).map(|l| long(*l)).collect()
                }
                s => s.names().split(' ').map(|n| PropertyId::from_name(n).expect(n)).collect(),
            };
            Self::ALL.iter().map(resolve).collect()
        });
        &table[self as usize]
    }

    /// Split a value into longhand texts. Every longhand gets one.
    pub fn expand(self, p: &mut Parser) -> Res<Expanded> {
        let ids = self.longhands();
        let all = |v: Vec<String>| ids.iter().copied().zip(v).collect::<Expanded>();
        Ok(match self.shape() {
            Shape::Four => all(four(p, |p| take(p, ids[0]))?.into()),
            Shape::Two => {
                // `place-*` values may differ per axis, so the second gets its own grammar.
                let a = take(p, ids[0])?;
                let b = p.try_parse(|p| take(p, ids[1])).unwrap_or_else(|_| a.clone());
                // place-content: baseline means start on the inline axis.
                let b = if self == Self::PlaceContent && b.contains("baseline") { "start".into() } else { b };
                all(vec![a, b])
            }
            Shape::Any => all(any_order(p, ids)?),
            Shape::Border => {
                let sides = ids.len() / 3;
                let parts = any_order(p, &[ids[0], ids[sides], ids[2 * sides]])?;
                let mut out: Expanded = ids.iter().enumerate().map(|(i, id)| (*id, parts[i / sides].clone())).collect();
                if self == Self::Border {
                    out.extend(BORDER_RESETS.map(|l| (long(l), initial_text(long(l)).to_owned())));
                }
                out
            }
            Shape::Radius => {
                let one = |p: &mut Parser| take_with(p, |p| PosLp::parse(p, &cx()).map(|_| ()));
                let x = four(p, one)?;
                let y = if slash(p) { four(p, one)? } else { x.clone() };
                all(x.into_iter().zip(y).map(|(x, y)| if x == y { x } else { format!("{x} {y}") }).collect())
            }
            Shape::Flex => all(flex(p)?.into()),
            Shape::Lines => {
                let mut v = vec![take(p, ids[0])?];
                while v.len() < ids.len() && slash(p) {
                    v.push(take(p, ids[0])?);
                }
                for i in v.len()..ids.len() {
                    // A missing end line repeats a custom identifier, else is `auto`.
                    let from = if i >= 2 { &v[i - 2] } else { &v[0] };
                    let name = parse_all(from, |p| GridLine::parse(p, &cx())).ok();
                    v.push(if matches!(name, Some(GridLine::Named(_, None))) { from.clone() } else { "auto".into() });
                }
                all(v)
            }
            Shape::GridTemplate => all(grid_template(p)?.into()),
            Shape::Grid => all(grid(p)?.into()),
            Shape::Position => {
                let layers = p.parse_comma_separated(split_position)?;
                let (x, y): (Vec<_>, Vec<_>) = layers.into_iter().unzip();
                all(vec![x.join(", "), y.join(", ")])
            }
            Shape::Background => layers(p, ids, true)?,
            Shape::Mask => layers(p, ids, false)?,
            Shape::Font => font(p, ids)?,
            Shape::FontVariant => all(font_variant(p)?.into()),
            Shape::Transition | Shape::Animation => {
                let items = p.parse_comma_separated(|p| any_order(p, ids))?;
                if self == Self::Transition && items.len() > 1 && items.iter().any(|i| i[4] == "none") {
                    return bad();
                }
                all((0..ids.len()).map(|i| items.iter().map(|v| v[i].as_str()).collect::<Vec<_>>().join(", ")).collect())
            }
            Shape::WhiteSpace => {
                let name = p.try_parse(|p| -> Res<_> {
                    Ok(match &*p.expect_ident()?.to_ascii_lowercase() {
                        "normal" => ("collapse", "wrap"),
                        "pre" => ("preserve", "nowrap"),
                        "pre-wrap" => ("preserve", "wrap"),
                        "pre-line" => ("preserve-breaks", "wrap"),
                        _ => return bad(),
                    })
                });
                match name {
                    Ok((a, b)) => all(vec![a.into(), b.into()]),
                    Err(_) => all(any_order(p, ids)?),
                }
            }
            Shape::TextWrap => all(any_order(p, ids)?),
            Shape::BorderImage => all(border_image(p, ids)?),
            Shape::Container => {
                let name = take(p, ids[0])?;
                let kind = if slash(p) { take(p, ids[1])? } else { "normal".into() };
                all(vec![name, kind])
            }
            Shape::All => return bad(),
        })
    }

    /// Put longhand texts back together. `get` returns `None` for absent longhands, which makes
    /// the shorthand unserializable.
    pub fn collapse(self, get: &dyn Fn(PropertyId) -> Option<String>) -> Option<String> {
        let ids = self.longhands();
        let v: Vec<String> = ids.iter().map(|id| get(*id)).collect::<Option<_>>()?;
        if let Some(wide) = v.iter().find(|s| CssWide::from_name(s).is_some()) {
            return v.iter().all(|s| s == wide).then(|| wide.clone());
        }
        let is_initial = |i: usize| v[i] == initial_text(ids[i]);
        let non_initial = |range: &[usize]| {
            let parts: Vec<&str> = range.iter().filter(|&&i| !is_initial(i)).map(|&i| v[i].as_str()).collect();
            parts.join(" ")
        };
        let or = |s: String, default: &str| if s.is_empty() { default.to_owned() } else { s };
        let same = |range: std::ops::Range<usize>| v[range.clone()].iter().all(|s| *s == v[range.start]);
        let mut out = String::new();
        match self.shape() {
            Shape::Four => write_four(v.try_into().unwrap(), &mut out),
            Shape::Two => out = if v[0] == v[1] { v[0].clone() } else { v.join(" ") },
            Shape::Any => {
                let everything: Vec<usize> = (0..v.len()).collect();
                // The style decides whether there is a line at all, so `none` reads best.
                let default = if matches!(self, Self::Columns) {
                    "auto"
                } else if ids.len() == 3 && self != Self::ListStyle {
                    "none"
                } else {
                    &v[0]
                };
                out = or(non_initial(&everything), default);
            }
            Shape::Border => {
                let n = ids.len() / 3;
                if !(same(0..n) && same(n..2 * n) && same(2 * n..3 * n)) {
                    return None;
                }
                out = or(non_initial(&[0, n, 2 * n]), "none");
            }
            Shape::Radius => {
                let split = |s: &String| match split_top(s, ' ')[..] {
                    [x, y] => (x.to_owned(), y.to_owned()),
                    _ => (s.clone(), s.clone()),
                };
                let (x, y): (Vec<_>, Vec<_>) = v.iter().map(split).unzip();
                write_four(x.clone().try_into().unwrap(), &mut out);
                if x != y {
                    out.push_str(" / ");
                    write_four(y.try_into().unwrap(), &mut out);
                }
            }
            Shape::Flex => out = v.join(" "),
            Shape::Lines => {
                let mut v = v;
                while v.len() > 1 {
                    let n = v.len();
                    let from = if n > 2 { &v[n - 3] } else { &v[0] };
                    let ident = matches!(parse_all(from, |p| GridLine::parse(p, &cx())), Ok(GridLine::Named(_, None)));
                    if v[n - 1] != if ident { from.as_str() } else { "auto" } {
                        break;
                    }
                    v.pop();
                }
                out = v.join(" / ");
            }
            Shape::GridTemplate | Shape::Grid => {
                if self == Self::Grid && !(is_initial(3) && is_initial(4) && is_initial(5)) {
                    // Tracks that `auto-flow` makes on one side, given ones on the other.
                    let (given, made, none, auto) = if v[5].starts_with("column") { (0, 4, 1, 3) } else { (1, 3, 0, 4) };
                    if !(is_initial(none) && is_initial(2) && is_initial(auto)) {
                        return None;
                    }
                    let dense = if v[5].contains("dense") { " dense" } else { "" };
                    let size = if is_initial(made) { String::new() } else { format!(" {}", v[made]) };
                    let flow = format!("auto-flow{dense}{size}");
                    return Some(if given == 0 { format!("{} / {flow}", v[0]) } else { format!("{flow} / {}", v[1]) });
                }
                if is_initial(0) && is_initial(1) && is_initial(2) {
                    out.push_str("none");
                } else if is_initial(2) {
                    out = format!("{} / {}", v[0], v[1]);
                } else {
                    if is_initial(0) {
                        return None;
                    }
                    let mut areas = split_top(&v[2], ' ').into_iter();
                    let mut parts = Vec::new();
                    for row in split_top(&v[0], ' ') {
                        if !row.starts_with('[') {
                            if row.starts_with("repeat(") || row == "subgrid" {
                                return None;
                            }
                            parts.push(areas.next()?);
                        }
                        if row != "auto" {
                            parts.push(row);
                        }
                    }
                    if areas.next().is_some() {
                        return None;
                    }
                    out = parts.join(" ");
                    if !is_initial(1) {
                        out = format!("{out} / {}", v[1]);
                    }
                }
            }
            Shape::Position => {
                let (x, y) = (split_top(&v[0], ','), split_top(&v[1], ','));
                if x.len() != y.len() {
                    return None;
                }
                out = x.iter().zip(&y).map(|(x, y)| format!("{x} {y}")).collect::<Vec<_>>().join(", ");
            }
            Shape::Background | Shape::Mask => out = join_layers(&v, ids, self == Self::Background)?,
            Shape::Font => {
                if (7..v.len()).any(|i| !is_initial(i)) {
                    return None;
                }
                // Only `normal | small-caps` fits in the shorthand.
                if !matches!(v[1].as_str(), "normal" | "small-caps") {
                    return None;
                }
                out = non_initial(&[0, 1, 2]);
                if !is_initial(3) {
                    let (name, _) = STRETCH.iter().find(|(name, pct)| *pct == v[3] || *name == v[3])?;
                    out = format!("{out} {name}");
                }
                out = format!("{out} {}", v[4]).trim().to_owned();
                if !is_initial(5) {
                    out = format!("{out} / {}", v[5]);
                }
                out = format!("{out} {}", v[6]);
            }
            Shape::FontVariant => out = or(non_initial(&[0, 1, 2, 3, 4]), "normal"),
            Shape::Transition | Shape::Animation => {
                let lists: Vec<Vec<&str>> = v.iter().map(|s| split_top(s, ',')).collect();
                let main = v.len() - 1;
                let n = lists[main].len();
                if lists.iter().any(|l| l.len() != n) {
                    return None;
                }
                let item = |i: usize| {
                    // A delay forces the duration to be written as well.
                    let (duration, delay) = (0, 2);
                    let initial = |j: usize| initial_text(ids[j]);
                    // A name that looks like another value must not be taken for it.
                    let ambiguous = |j: usize| j != main && lists[main][i] != initial(main) && take(&mut Parser::new(lists[main][i]), ids[j]).is_ok();
                    let keep = |j: usize| lists[j][i] != initial(j) || j == duration && lists[delay][i] != initial(delay) || ambiguous(j);
                    let mut parts: Vec<&str> = (0..v.len()).filter(|&j| keep(j)).map(|j| lists[j][i]).collect();
                    if self == Self::Transition && keep(main) {
                        parts.rotate_right(1);
                    }
                    or(parts.join(" "), if self == Self::Transition { "all" } else { "none" })
                };
                out = (0..n).map(item).collect::<Vec<_>>().join(", ");
            }
            Shape::WhiteSpace => {
                out = match (v[0].as_str(), v[1].as_str()) {
                    ("collapse", "wrap") => "normal".into(),
                    ("collapse", "nowrap") => "nowrap".into(),
                    ("preserve", "nowrap") => "pre".into(),
                    ("preserve", "wrap") => "pre-wrap".into(),
                    ("preserve-breaks", "wrap") => "pre-line".into(),
                    ("break-spaces", "wrap") => "break-spaces".into(),
                    (a, b) => format!("{a} {b}"),
                }
            }
            Shape::TextWrap => out = or(non_initial(&[0, 1]), "wrap"),
            Shape::BorderImage => {
                if (0..5).all(is_initial) {
                    out.push_str("none");
                } else {
                    out = format!("{} {} / {} / {} {}", v[0], v[1], v[2], v[3], v[4]);
                }
            }
            Shape::Container => out = if is_initial(1) { v[0].clone() } else { v.join(" / ") },
            Shape::All => return None,
        }
        Some(out)
    }
}

const STRETCH: [(&str, &str); 8] = [
    ("ultra-condensed", "50%"),
    ("extra-condensed", "62.5%"),
    ("condensed", "75%"),
    ("semi-condensed", "87.5%"),
    ("semi-expanded", "112.5%"),
    ("expanded", "125%"),
    ("extra-expanded", "150%"),
    ("ultra-expanded", "200%"),
];

/// Match each longhand at most once, in any order; missing ones get their initial value.
fn any_order(p: &mut Parser, ids: &[PropertyId]) -> Res<Vec<String>> {
    let mut v: Vec<Option<String>> = vec![None; ids.len()];
    let mut any = false;
    'next: while !p.is_exhausted() {
        for (i, id) in ids.iter().enumerate() {
            if v[i].is_none()
                && let Ok(s) = p.try_parse(|p| take(p, *id))
            {
                // Lists are split by the caller: one item only.
                v[i] = Some(s);
                any = true;
                continue 'next;
            }
        }
        break;
    }
    if !any {
        return bad();
    }
    Ok(v.into_iter().zip(ids).map(|(s, id)| s.unwrap_or_else(|| initial_text(*id).to_owned())).collect())
}

/// Split at top-level separators, ignoring those in parentheses, brackets and strings.
pub(crate) fn split_top(s: &str, sep: char) -> Vec<&str> {
    let (mut depth, mut quote, mut start) = (0, None, 0);
    let mut out = Vec::new();
    let mut escaped = false;
    for (i, c) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, c) {
            (_, '\\') => escaped = true,
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{') => depth += 1,
            (None, ')' | ']' | '}') => depth -= 1,
            (None, c) if c == sep && depth == 0 => {
                out.push(s[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

fn flex(p: &mut Parser) -> Res<[String; 3]> {
    let s = |a: &str, b: &str, c: &str| Ok([a.to_owned(), b.to_owned(), c.to_owned()]);
    if ident(p, "none") {
        return s("0", "0", "auto");
    }
    let number = |p: &mut Parser| p.try_parse(|p| take(p, long(LonghandId::FlexGrow)));
    let basis = |p: &mut Parser| p.try_parse(|p| take(p, long(LonghandId::FlexBasis)));
    if let Ok(grow) = number(p) {
        let shrink = number(p).ok();
        let b = basis(p).ok();
        // Unlike the longhand, an omitted basis is zero.
        return s(&grow, shrink.as_deref().unwrap_or("1"), b.as_deref().map_or("0%", |b| if b == "0" { "0px" } else { b }));
    }
    let b = basis(p)?;
    let grow = number(p).ok();
    let shrink = number(p).ok();
    s(grow.as_deref().unwrap_or("1"), shrink.as_deref().unwrap_or("1"), &b)
}

fn grid_template(p: &mut Parser) -> Res<[String; 3]> {
    let rows = long(LonghandId::GridTemplateRows);
    let columns = |p: &mut Parser| take(p, long(LonghandId::GridTemplateColumns));
    let plain = p.try_parse(|p| -> Res<[String; 3]> {
        let r = take(p, rows)?;
        p.expect_delim('/')?;
        Ok([r, columns(p)?, "none".into()])
    });
    if plain.is_ok() {
        return plain;
    }
    // Rows given as strings with optional sizes and line names.
    let names = |p: &mut Parser| -> String {
        p.try_parse(|p| {
            take_with(p, |p| {
                p.expect_square_bracket_block()?;
                p.parse_nested_block(|p| {
                    while p.next().is_ok() {}
                    Ok(())
                })
            })
        })
        .unwrap_or_default()
    };
    let (mut areas, mut sizes) = (Vec::new(), Vec::new());
    loop {
        let before = names(p);
        let Ok(s) = p.try_parse(|p| p.expect_string_cloned()) else {
            if !before.is_empty() {
                return bad();
            }
            break;
        };
        let mut quoted = String::new();
        write_string(&mut quoted, &s);
        areas.push(quoted);
        let size = p.try_parse(|p| take_with(p, |p| TrackSize::parse(p, &cx()).map(|_| ()))).unwrap_or("auto".into());
        let after = names(p);
        // Adjacent name lists would not parse as one, so merge them.
        let joined = format!("{before} {size} {after}");
        sizes.push(joined.trim().to_owned());
    }
    if areas.is_empty() {
        p.expect_ident_matching("none")?;
        return Ok(["none".into(), "none".into(), "none".into()]);
    }
    let columns = if slash(p) {
        let value = columns(p)?;
        if value.eq_ignore_ascii_case("none") {
            return bad();
        }
        value
    } else {
        "none".into()
    };
    Ok([sizes.join(" ").replace("] [", " "), columns, areas.join(" ")])
}

fn grid(p: &mut Parser) -> Res<[String; 6]> {
    let auto = |p: &mut Parser| -> Res<bool> {
        let dense = ident(p, "dense");
        p.expect_ident_matching("auto-flow")?;
        Ok(dense || ident(p, "dense"))
    };
    let none = || String::from("none");
    if let Ok(dense) = p.try_parse(auto) {
        let rows = p.try_parse(|p| take(p, long(LonghandId::GridAutoRows))).unwrap_or("auto".into());
        p.expect_delim('/')?;
        let columns = take(p, long(LonghandId::GridTemplateColumns))?;
        return Ok([none(), columns, none(), rows, "auto".into(), if dense { "row dense" } else { "row" }.into()]);
    }
    let columns_flow = p.try_parse(|p| -> Res<[String; 6]> {
        let rows = take(p, long(LonghandId::GridTemplateRows))?;
        p.expect_delim('/')?;
        let dense = auto(p)?;
        let columns = p.try_parse(|p| take(p, long(LonghandId::GridAutoColumns))).unwrap_or("auto".into());
        Ok([rows, none(), none(), "auto".into(), columns, if dense { "column dense" } else { "column" }.into()])
    });
    if columns_flow.is_ok() {
        return columns_flow;
    }
    let [rows, columns, areas] = grid_template(p)?;
    Ok([rows, columns, areas, "auto".into(), "auto".into(), "row".into()])
}

/// Split a `<position>` into its horizontal and vertical texts.
fn split_position(p: &mut Parser) -> Res<(String, String)> {
    #[derive(PartialEq, Clone, Copy)]
    enum Part {
        X,
        Y,
        Center,
        Length,
    }
    let mut items: Vec<(Part, String)> = Vec::new();
    while items.len() < 4 {
        let item = p.try_parse(|p| -> Res<(Part, String)> {
            if let Ok(name) = p.try_parse(|p| p.expect_ident_cloned()) {
                let name = name.to_ascii_lowercase();
                let part = match name.as_str() {
                    "left" | "right" => Part::X,
                    "top" | "bottom" => Part::Y,
                    "center" => Part::Center,
                    _ => return bad(),
                };
                return Ok((part, name));
            }
            Ok((Part::Length, take_with(p, |p| LengthPercentage::parse(p, &cx()).map(|_| ()))?))
        });
        let Ok(item) = item else { break };
        items.push(item);
    }
    let center = || String::from("center");
    let mut texts = items.iter().map(|i| i.1.clone());
    let mut text = || texts.next().unwrap();
    use Part::*;
    let kinds: Vec<Part> = items.iter().map(|i| i.0).collect();
    match kinds[..] {
        [Y] => Ok((center(), text())),
        [_] => Ok((text(), center())),
        [Y, Y] | [X, X] | [Length, X] | [Y, Length] => bad(),
        [Y, _] | [_, X] => {
            let y = text();
            Ok((text(), y))
        }
        [_, _] => Ok((text(), text())),
        [_, _, _] | [_, _, _, _] => {
            // Two keywords, each with an optional offset.
            let mut groups: Vec<(Part, String)> = Vec::new();
            for (kind, s) in items {
                match (kind, groups.last_mut()) {
                    (Length, Some((X | Y, g))) if !g.contains(' ') => {
                        g.push(' ');
                        g.push_str(&s);
                    }
                    (Length, _) => return bad(),
                    _ => groups.push((kind, s)),
                }
            }
            match <[_; 2]>::try_from(groups) {
                Ok([(X, x), (Y | Center, y)]) | Ok([(Y | Center, y), (X, x)]) | Ok([(Center, x), (Y, y)]) | Ok([(Y, y), (Center, x)]) => Ok((x, y)),
                _ => bad(),
            }
        }
        _ => bad(),
    }
}

/// `background` and `mask`. The id lists agree in their first five entries.
fn layers(p: &mut Parser, ids: &[PropertyId], background: bool) -> Res<Expanded> {
    let n = ids.len();
    let color_index = if background { Some(n - 1) } else { None };
    let mut color = None;
    let mut list = Vec::new();
    loop {
        if color.is_some() {
            return bad();
        }
        let mut v: Vec<Option<String>> = vec![None; n];
        let mut boxes: Vec<String> = Vec::new();
        let mut any = false;
        while !p.is_exhausted() {
            let mut matched = false;
            if v[1].is_none()
                && let Ok((x, y)) = p.try_parse(split_position)
            {
                (v[1], v[2]) = (Some(x), Some(y));
                if slash(p) {
                    v[3] = Some(take_with(p, |p| BackgroundSize::parse(p, &cx()).map(|_| ()))?);
                }
                matched = true;
            }
            if !matched && boxes.len() < 2 {
                let b = p.try_parse(|p| take_with(p, |p| GeometryBox::parse(p, &cx()).map(|_| ())));
                if let Ok(b) = b {
                    boxes.push(b);
                    matched = true;
                }
            }
            // Everything that is a plain single-value longhand for one layer.
            for (i, id) in ids.iter().enumerate() {
                let special = matches!(i, 1..=3) || Some(i) == color_index;
                let is_box = if background { i == 6 || i == 7 } else { i == 5 || i == 6 };
                if matched || special || is_box || v[i].is_some() {
                    continue;
                }
                if let Ok(s) = p.try_parse(|p| take(p, *id)) {
                    v[i] = Some(s);
                    matched = true;
                }
            }
            if !matched
                && background
                && color.is_none()
                && let Ok(c) = p.try_parse(|p| take(p, long(LonghandId::BackgroundColor)))
            {
                color = Some(c);
                matched = true;
            }
            if !matched {
                break;
            }
            any = true;
        }
        if !any {
            return bad();
        }
        let (origin, clip) = if background { (6, 7) } else { (5, 6) };
        match &boxes[..] {
            [one] if one.eq_ignore_ascii_case("text") => v[clip] = Some(one.clone()),
            [one] => (v[origin], v[clip]) = (Some(one.clone()), Some(one.clone())),
            [a, b] => (v[origin], v[clip]) = (Some(a.clone()), Some(b.clone())),
            _ => {}
        }
        list.push(v);
        if !comma(p) {
            break;
        }
    }
    let mut out = Expanded::new();
    for (i, id) in ids.iter().enumerate() {
        let text = if Some(i) == color_index {
            color.clone().unwrap_or(initial_text(*id).into())
        } else {
            let items: Vec<&str> = list.iter().map(|v| v[i].as_deref().unwrap_or(initial_text(*id))).collect();
            // A single value stands for all layers.
            if items.iter().all(|s| *s == items[0]) && i != 0 { items[0].to_owned() } else { items.join(", ") }
        };
        out.push((*id, text));
    }
    Ok(out)
}

fn join_layers(v: &[String], ids: &[PropertyId], background: bool) -> Option<String> {
    let lists: Vec<Vec<&str>> = v.iter().map(|s| split_top(s, ',')).collect();
    let count = lists[0].len();
    let (origin, clip) = if background { (6, 7) } else { (5, 6) };
    let mut layers = Vec::new();
    for i in 0..count {
        let get = |j: usize| lists[j][i % lists[j].len()];
        let initial = |j: usize| get(j) == initial_text(ids[j]);
        let mut parts: Vec<String> = Vec::new();
        if background && i == count - 1 && v[8] != initial_text(ids[8]) {
            parts.push(v[8].clone());
        }
        if !initial(0) {
            parts.push(get(0).to_owned());
        }
        let position = !(get(1) == "0%" && get(2) == "0%");
        if position || !initial(3) {
            parts.push(format!("{} {}", get(1), get(2)));
        }
        if !initial(3) {
            parts.push(format!("/ {}", get(3)));
        }
        for j in 4..v.len() - background as usize {
            if j != origin && j != clip && !initial(j) {
                parts.push(get(j).to_owned());
            }
        }
        if !initial(origin) || !initial(clip) {
            if get(clip) == "text" && initial(origin) {
                parts.push("text".into());
            } else {
                parts.push(get(origin).to_owned());
                if get(origin) != get(clip) {
                    parts.push(get(clip).to_owned());
                }
            }
        }
        layers.push(if parts.is_empty() { "none".to_owned() } else { parts.join(" ") });
    }
    Some(layers.join(", "))
}

fn font(p: &mut Parser, ids: &[PropertyId]) -> Res<Expanded> {
    let mut v: Vec<Option<String>> = vec![None; ids.len()];
    let system = p.try_parse(|p| -> Res<()> {
        let name = p.expect_ident()?.to_ascii_lowercase();
        if matches!(name.as_str(), "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar") { Ok(()) } else { bad() }
    });
    if system.is_ok() {
        v[4] = Some("13.3333px".into());
        v[6] = Some("system-ui".into());
    } else {
        for _ in 0..4 {
            if ident(p, "normal") {
                continue;
            }
            for i in 0..4 {
                if v[i].is_none() {
                    // Percentages belong to the size, not to `font-stretch`.
                    let state = p.state();
                    let percent = i == 3 && !matches!(p.next(), Ok(Token::Ident(_)));
                    p.reset(&state);
                    if !percent && let Ok(s) = p.try_parse(|p| take(p, ids[i])) {
                        v[i] = Some(s);
                        break;
                    }
                }
            }
        }
        v[4] = Some(take(p, ids[4])?);
        if slash(p) {
            v[5] = Some(take(p, ids[5])?);
        }
        v[6] = Some(take(p, ids[6])?);
    }
    Ok(ids.iter().zip(v).map(|(id, s)| (*id, s.unwrap_or_else(|| initial_text(*id).to_owned()))).collect())
}

/// Order: caps, ligatures, numeric, east-asian, position.
fn font_variant(p: &mut Parser) -> Res<[String; 5]> {
    let normal = || String::from("normal");
    let mut v = [normal(), normal(), normal(), normal(), normal()];
    if ident(p, "normal") {
        return Ok(v);
    }
    if ident(p, "none") {
        v[1] = "none".into();
        return Ok(v);
    }
    while !p.is_exhausted() {
        let s = p.expect_ident()?.to_ascii_lowercase();
        let i = match s.as_str() {
            s if FontVariantCaps::from_name(s).is_some() => 0,
            s if s.contains("ligatures") || s.ends_with("contextual") => 1,
            s if s.ends_with("-nums") || s.ends_with("-fractions") || s == "ordinal" || s == "slashed-zero" => 2,
            "sub" | "super" => 4,
            s if s.starts_with("jis") || matches!(s, "simplified" | "traditional" | "full-width" | "proportional-width" | "ruby") => 3,
            _ => return bad(),
        };
        v[i] = if v[i] == "normal" { s } else { format!("{} {s}", v[i]) };
    }
    Ok(v)
}

fn border_image(p: &mut Parser, ids: &[PropertyId]) -> Res<Vec<String>> {
    let mut v: Vec<Option<String>> = vec![None; 5];
    let mut any = false;
    while !p.is_exhausted() {
        if v[0].is_none()
            && let Ok(s) = p.try_parse(|p| take(p, ids[0]))
        {
            v[0] = Some(s);
        } else if v[1].is_none()
            && let Ok(s) = p.try_parse(|p| take(p, ids[1]))
        {
            v[1] = Some(s);
            if slash(p) {
                v[2] = p.try_parse(|p| take(p, ids[2])).ok();
                if slash(p) {
                    v[3] = Some(take(p, ids[3])?);
                }
            }
        } else if v[4].is_none()
            && let Ok(s) = p.try_parse(|p| take(p, ids[4]))
        {
            v[4] = Some(s);
        } else {
            break;
        }
        any = true;
    }
    if !any {
        return bad();
    }
    Ok(v.into_iter().zip(ids).map(|(s, id)| s.unwrap_or_else(|| initial_text(*id).to_owned())).collect())
}

/// Parse a color token run, used by presentational attributes.
pub(crate) fn parse_color(s: &str) -> Option<Color> {
    parse_all(s, |p| Color::parse(p, &cx())).ok()
}

impl From<crate::shorthand::ShorthandId> for PropertyId {
    fn from(s: ShorthandId) -> Self {
        PropertyId::Shorthand(s)
    }
}
