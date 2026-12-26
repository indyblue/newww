//! From computed styles to `taffy` styles and `nw-gfx` values.

use crate::boxes::{Edges, Kind, LBox};
use nw_dom::style::ComputedStyle;
use nw_dom::values::*;
use nw_gfx as gfx;
use std::cell::RefCell;
use std::rc::Rc;
use taffy::style as ts;
use taffy::style_helpers::TaffyAuto;

/// `calc()` expressions that taffy styles refer to.
#[derive(Default)]
pub(crate) struct Calcs(RefCell<Vec<Rc<Calc>>>);

impl Calcs {
    fn add(&self, c: &Rc<Calc>) -> ts::CalcHandle {
        let mut v = self.0.borrow_mut();
        v.push(c.clone());
        ts::CalcHandle::from_bits((v.len() as u64) << 3)
    }
    pub fn len(&self) -> usize {
        self.0.borrow().len()
    }
    /// Rounded down to 1/64 pixel as in Chrome, so that for example three thirds always fit.
    pub fn resolve(&self, h: ts::CalcHandle, basis: f32) -> f32 {
        let v = self.0.borrow()[(h.to_bits() >> 3) as usize - 1].resolve(basis);
        (v * 64.0 + 0.01).floor() / 64.0
    }
}

pub(crate) fn color(style: &ComputedStyle, c: nw_dom::color::Color) -> gfx::Color {
    abs_color(style.resolve_color(c))
}

pub(crate) fn css_rgb(r: u8, g: u8, b: u8) -> nw_dom::color::Color {
    nw_dom::color::Color::Absolute(nw_dom::color::AbsoluteColor::rgba8(r, g, b, 1.0))
}

pub(crate) fn abs_color(c: nw_dom::color::AbsoluteColor) -> gfx::Color {
    let [r, g, b, a] = c.to_rgba8();
    gfx::Color { r, g, b, a }
}

pub(crate) fn font_desc(f: &nw_dom::style::FontStyleGroup, lang: &str) -> gfx::FontDesc {
    let mut features: Vec<([u8; 4], u32)> = Vec::new();
    let mut on = |t: &[u8; 4], v: u32| features.push((*t, v));
    match f.variant_caps {
        FontVariantCaps::SmallCaps => on(b"smcp", 1),
        FontVariantCaps::AllSmallCaps => {
            on(b"smcp", 1);
            on(b"c2sc", 1);
        }
        FontVariantCaps::PetiteCaps => on(b"pcap", 1),
        FontVariantCaps::AllPetiteCaps => {
            on(b"pcap", 1);
            on(b"c2pc", 1);
        }
        FontVariantCaps::Unicase => on(b"unic", 1),
        FontVariantCaps::TitlingCaps => on(b"titl", 1),
        FontVariantCaps::Normal => {}
    }
    if f.kerning == FontKerning::None {
        on(b"kern", 0);
    }
    for list in [&f.variant_ligatures, &f.variant_numeric, &f.variant_east_asian, &f.variant_position] {
        for k in &list.0 {
            let t: &[(&[u8; 4], u32)] = match &**k {
                "none" => &[(b"liga", 0), (b"clig", 0), (b"calt", 0)],
                "common-ligatures" => &[(b"liga", 1), (b"clig", 1)],
                "no-common-ligatures" => &[(b"liga", 0), (b"clig", 0)],
                "discretionary-ligatures" => &[(b"dlig", 1)],
                "no-discretionary-ligatures" => &[(b"dlig", 0)],
                "historical-ligatures" => &[(b"hlig", 1)],
                "contextual" => &[(b"calt", 1)],
                "no-contextual" => &[(b"calt", 0)],
                "lining-nums" => &[(b"lnum", 1)],
                "oldstyle-nums" => &[(b"onum", 1)],
                "proportional-nums" => &[(b"pnum", 1)],
                "tabular-nums" => &[(b"tnum", 1)],
                "diagonal-fractions" => &[(b"frac", 1)],
                "stacked-fractions" => &[(b"afrc", 1)],
                "ordinal" => &[(b"ordn", 1)],
                "slashed-zero" => &[(b"zero", 1)],
                "jis78" => &[(b"jp78", 1)],
                "jis83" => &[(b"jp83", 1)],
                "jis90" => &[(b"jp90", 1)],
                "jis04" => &[(b"jp04", 1)],
                "simplified" => &[(b"smpl", 1)],
                "traditional" => &[(b"trad", 1)],
                "full-width" => &[(b"fwid", 1)],
                "proportional-width" => &[(b"pwid", 1)],
                "ruby" => &[(b"ruby", 1)],
                "sub" => &[(b"subs", 1)],
                "super" => &[(b"sups", 1)],
                _ => &[],
            };
            t.iter().for_each(|(t, v)| on(t, *v));
        }
    }
    features.extend(f.feature_settings.iter().map(|s| (s.tag, s.value as u32)));
    gfx::FontDesc {
        families: f
            .family
            .iter()
            .map(|f| match f {
                FontFamily::Named(n) => n.to_string(),
                FontFamily::Generic(g) => g.name().to_string(),
            })
            .collect(),
        size: f.size,
        weight: f.weight,
        stretch: f.stretch * 100.0,
        style: font_style(f.style),
        features,
        variations: f.variation_settings.iter().map(|s| (s.tag, s.value)).collect(),
        lang: lang.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------
// taffy

type Style = taffy::Style<Rc<str>>;

fn lp(v: &LengthPercentage, c: &Calcs) -> ts::LengthPercentage {
    match v {
        LengthPercentage::Px(v) => ts::LengthPercentage::length(*v),
        LengthPercentage::Percent(p) => ts::LengthPercentage::percent(*p),
        LengthPercentage::Calc(e) => ts::LengthPercentage::calc(c.add(e)),
    }
}

fn lpa(v: &LengthPercentageAuto, c: &Calcs) -> ts::LengthPercentageAuto {
    match v {
        LengthPercentageAuto::Auto => ts::LengthPercentageAuto::AUTO,
        LengthPercentageAuto::Length(l) => match l {
            LengthPercentage::Px(v) => ts::LengthPercentageAuto::length(*v),
            LengthPercentage::Percent(p) => ts::LengthPercentageAuto::percent(*p),
            LengthPercentage::Calc(e) => ts::LengthPercentageAuto::calc(c.add(e)),
        },
    }
}

fn dim(v: &Size, c: &Calcs) -> ts::Dimension {
    match v {
        Size::Auto | Size::None => ts::Dimension::auto(),
        Size::Content => ts::Dimension::content(),
        Size::Length(LengthPercentage::Px(v)) => ts::Dimension::length(*v),
        Size::Length(LengthPercentage::Percent(v)) => ts::Dimension::percent(*v),
        Size::Length(LengthPercentage::Calc(e)) => ts::Dimension::calc(c.add(e)),
        Size::MinContent => ts::Dimension::min_content(),
        Size::MaxContent => ts::Dimension::max_content(),
        Size::FitContent(None) => ts::Dimension::fit_content(),
        Size::FitContent(Some(LengthPercentage::Px(v))) => ts::Dimension::fit_content_px(*v),
        Size::FitContent(Some(LengthPercentage::Percent(v))) => ts::Dimension::fit_content_percent(*v),
        Size::FitContent(Some(LengthPercentage::Calc(e))) => ts::Dimension::fit_content_calc(c.add(e)),
        Size::Stretch => ts::Dimension::stretch(),
    }
}

/// `min-*` and `max-*`; content keywords are not supported there and act as `auto`.
fn limit(v: &Size, c: &Calcs) -> ts::LengthPercentageAuto {
    match v {
        Size::Length(LengthPercentage::Px(v)) => ts::LengthPercentageAuto::length(*v),
        Size::Length(LengthPercentage::Percent(v)) => ts::LengthPercentageAuto::percent(*v),
        Size::Length(LengthPercentage::Calc(e)) => ts::LengthPercentageAuto::calc(c.add(e)),
        _ => ts::LengthPercentageAuto::AUTO,
    }
}

fn overflow(o: Overflow) -> ts::Overflow {
    match o {
        Overflow::Visible => ts::Overflow::Visible,
        Overflow::Clip => ts::Overflow::Clip,
        // Scrollbars overlay the content, so they never take part in layout.
        _ => ts::Overflow::Hidden,
    }
}

fn safety(s: Safety) -> ts::AlignmentSafety {
    match s {
        Safety::Default => ts::AlignmentSafety::Default,
        Safety::Safe => ts::AlignmentSafety::Safe,
        Safety::Unsafe => ts::AlignmentSafety::Unsafe,
    }
}

/// `rtl` is the direction of the container.
fn items(a: Aligned<AlignItems>, rtl: bool) -> Option<ts::AlignItems> {
    use ts::AlignItems as T;
    let to = match a.to {
        AlignItems::Left if rtl => T::END,
        AlignItems::Right if rtl => T::START,
        AlignItems::Auto => return None,
        AlignItems::Normal => T::NORMAL,
        AlignItems::Stretch => T::STRETCH,
        AlignItems::Start | AlignItems::Left => T::START,
        AlignItems::End | AlignItems::Right => T::END,
        AlignItems::SelfStart => T::SELF_START,
        AlignItems::SelfEnd => T::SELF_END,
        AlignItems::FlexStart => T::FLEX_START,
        AlignItems::FlexEnd => T::FLEX_END,
        AlignItems::Center => T::CENTER,
        AlignItems::Baseline => T::BASELINE,
        AlignItems::LastBaseline => T::END,
    };
    Some(T { safety: safety(a.safety), ..to })
}

fn content(a: Aligned<AlignContent>) -> ts::AlignContent {
    use ts::AlignContent as T;
    let to = match a.to {
        AlignContent::Normal => T::NORMAL,
        AlignContent::Start | AlignContent::Left | AlignContent::Baseline => T::START,
        AlignContent::End | AlignContent::Right | AlignContent::LastBaseline => T::END,
        AlignContent::FlexStart => T::FLEX_START,
        AlignContent::FlexEnd => T::FLEX_END,
        AlignContent::Center => T::CENTER,
        AlignContent::Stretch => T::STRETCH,
        AlignContent::SpaceBetween => T::SPACE_BETWEEN,
        AlignContent::SpaceAround => T::SPACE_AROUND,
        AlignContent::SpaceEvenly => T::SPACE_EVENLY,
    };
    T { safety: safety(a.safety), ..to }
}

fn min_track(b: &TrackBreadth, c: &Calcs) -> ts::MinTrackSizingFunction {
    use ts::MinTrackSizingFunction as M;
    match b {
        // A flexible minimum is `auto`.
        TrackBreadth::Auto | TrackBreadth::Flex(_) => M::auto(),
        TrackBreadth::MinContent => M::min_content(),
        TrackBreadth::MaxContent => M::max_content(),
        TrackBreadth::Length(LengthPercentage::Px(v)) => M::length(*v),
        TrackBreadth::Length(LengthPercentage::Percent(v)) => M::percent(*v),
        TrackBreadth::Length(LengthPercentage::Calc(e)) => M::calc(c.add(e)),
    }
}

fn max_track(b: &TrackBreadth, c: &Calcs) -> ts::MaxTrackSizingFunction {
    use ts::MaxTrackSizingFunction as M;
    match b {
        TrackBreadth::Auto => M::auto(),
        TrackBreadth::Flex(f) => M::fr(*f),
        TrackBreadth::MinContent => M::min_content(),
        TrackBreadth::MaxContent => M::max_content(),
        TrackBreadth::Length(LengthPercentage::Px(v)) => M::length(*v),
        TrackBreadth::Length(LengthPercentage::Percent(v)) => M::percent(*v),
        TrackBreadth::Length(LengthPercentage::Calc(e)) => M::calc(c.add(e)),
    }
}

fn track(t: &TrackSize, c: &Calcs) -> ts::TrackSizingFunction {
    use ts::MaxTrackSizingFunction as M;
    match t {
        TrackSize::Breadth(b) => taffy::MinMax { min: min_track(b, c), max: max_track(b, c) },
        TrackSize::MinMax(a, b) => taffy::MinMax { min: min_track(a, c), max: max_track(b, c) },
        TrackSize::FitContent(l) => taffy::MinMax {
            min: ts::MinTrackSizingFunction::auto(),
            max: match l {
                LengthPercentage::Px(v) => M::fit_content_px(*v),
                LengthPercentage::Percent(v) => M::fit_content_percent(*v),
                LengthPercentage::Calc(e) => M::fit_content_calc(c.add(e)),
            },
        },
    }
}

type Tracks = Vec<ts::GridTemplateComponent<Rc<str>>>;

fn template(l: &TrackList, c: &Calcs) -> (Tracks, Vec<Vec<Rc<str>>>) {
    let tracks: Vec<_> = l
        .items
        .iter()
        .map(|i| match i {
            TrackListItem::Track(t) => ts::GridTemplateComponent::Single(track(t, c)),
            TrackListItem::Repeat { count, tracks, line_names } => ts::GridTemplateComponent::Repeat(ts::GridTemplateRepetition {
                count: match count {
                    RepeatCount::Count(n) => ts::RepetitionCount::Count((*n).min(10_000) as u16),
                    RepeatCount::AutoFill => ts::RepetitionCount::AutoFill,
                    RepeatCount::AutoFit => ts::RepetitionCount::AutoFit,
                },
                tracks: tracks.iter().map(|t| track(t, c)).collect(),
                line_names: if line_names.iter().all(|n| n.is_empty()) { vec![] } else { line_names.clone() },
            }),
        })
        .collect();
    let names = if l.line_names.iter().all(|n| n.is_empty()) { vec![] } else { l.line_names.clone() };
    (tracks, names)
}

fn line(g: &GridLine) -> ts::GridPlacement<Rc<str>> {
    let small = |v: i32| v.clamp(-10_000, 10_000) as i16;
    match g {
        GridLine::Auto => ts::GridPlacement::Auto,
        GridLine::Line(n) => ts::GridPlacement::Line(small(*n).into()),
        // Zero is taffy's "no integer given", which also matches area names.
        GridLine::Named(s, n) => ts::GridPlacement::NamedLine(s.clone(), if *n == 1 { 0 } else { small(*n) }),
        GridLine::Span(n) => ts::GridPlacement::Span((*n).clamp(1, 10_000) as u16),
        GridLine::SpanNamed(s, n) => ts::GridPlacement::NamedSpan(s.clone(), (*n).clamp(1, 10_000) as u16),
    }
}

/// The complete taffy style of a flex/grid container or item.
pub(crate) fn taffy_style(b: &LBox, parent: &LBox, c: &Calcs) -> Box<Style> {
    let parent_rtl = parent.style.text.direction == Direction::Rtl;
    let s = &b.style;
    let (l, f) = (&s.layout, &s.flex);
    let bw = &s.border.width;
    let len = ts::LengthPercentage::length;
    let mut out = Style {
        box_sizing: match l.box_sizing {
            BoxSizing::BorderBox => ts::BoxSizing::BorderBox,
            BoxSizing::ContentBox => ts::BoxSizing::ContentBox,
        },
        item_is_table: b.kind == Kind::Table,
        item_is_replaced: matches!(b.kind, Kind::Replaced(_)),
        direction: if s.text.direction == Direction::Rtl { ts::Direction::Rtl } else { ts::Direction::Ltr },
        overflow: taffy::Point { x: overflow(l.overflow_x), y: overflow(l.overflow_y) },
        position: if b.abspos() {
            ts::Position::Absolute
        } else if b.holds_abspos() {
            ts::Position::Relative
        } else {
            ts::Position::Static
        },
        margin: taffy::Rect {
            left: lpa(&l.margin.left, c),
            right: lpa(&l.margin.right, c),
            top: lpa(&l.margin.top, c),
            bottom: lpa(&l.margin.bottom, c),
        },
        padding: taffy::Rect {
            left: lp(&l.padding.left, c),
            right: lp(&l.padding.right, c),
            top: lp(&l.padding.top, c),
            bottom: lp(&l.padding.bottom, c),
        },
        border: taffy::Rect { left: len(bw.left), right: len(bw.right), top: len(bw.top), bottom: len(bw.bottom) },
        size: taffy::Size { width: dim(&l.width, c), height: dim(&l.height, c) },
        min_size: taffy::Size { width: limit(&l.min_width, c), height: limit(&l.min_height, c) },
        max_size: taffy::Size { width: limit(&l.max_width, c), height: limit(&l.max_height, c) },
        aspect_ratio: ratio(b),
        align_self: items(f.align_self, false),
        justify_self: items(f.justify_self, parent_rtl),
        flex_grow: f.grow,
        flex_shrink: f.shrink,
        flex_basis: dim(&f.basis, c),
        grid_row: taffy::Line { start: line(&f.row_start), end: line(&f.row_end) },
        grid_column: taffy::Line { start: line(&f.column_start), end: line(&f.column_end) },
        ..Style::DEFAULT
    };
    if matches!(b.kind, Kind::Flex | Kind::Grid) {
        let gap = |g: &Gap| g.as_ref().map_or(ts::LengthPercentage::length(0.0), |g| lp(g, c));
        out.gap = taffy::Size { width: gap(&f.column_gap), height: gap(&f.row_gap) };
        let rtl = s.text.direction == Direction::Rtl;
        out.align_items = items(f.align_items, false).unwrap_or_default();
        out.justify_items = items(f.justify_items, rtl).unwrap_or_default();
        out.align_content = content(f.align_content);
        let column = b.kind == Kind::Flex && matches!(f.direction, FlexDirection::Column | FlexDirection::ColumnReverse);
        let justify = f.justify_content;
        let to = match justify.to {
            AlignContent::Left | AlignContent::Right if column => AlignContent::Start,
            AlignContent::Left if rtl => AlignContent::End,
            AlignContent::Right if rtl => AlignContent::Start,
            to => to,
        };
        out.justify_content = content(Aligned { to, ..justify });
    }
    if b.kind == Kind::Flex {
        out.flex_direction = match f.direction {
            FlexDirection::Row => ts::FlexDirection::Row,
            FlexDirection::RowReverse => ts::FlexDirection::RowReverse,
            FlexDirection::Column => ts::FlexDirection::Column,
            FlexDirection::ColumnReverse => ts::FlexDirection::ColumnReverse,
        };
        out.flex_wrap = match f.wrap {
            FlexWrap::NoWrap => ts::FlexWrap::NoWrap,
            FlexWrap::Wrap => ts::FlexWrap::Wrap,
            FlexWrap::WrapReverse => ts::FlexWrap::WrapReverse,
        };
    }
    if b.kind == Kind::Grid {
        (out.grid_template_columns, out.grid_template_column_names) = template(&f.template_columns, c);
        (out.grid_template_rows, out.grid_template_row_names) = template(&f.template_rows, c);
        out.grid_auto_columns = f.auto_columns.iter().map(|t| track(t, c)).collect();
        out.grid_auto_rows = f.auto_rows.iter().map(|t| track(t, c)).collect();
        out.grid_auto_flow = match f.auto_flow {
            GridAutoFlow::Row => ts::GridAutoFlow::Row,
            GridAutoFlow::Column => ts::GridAutoFlow::Column,
            GridAutoFlow::RowDense => ts::GridAutoFlow::RowDense,
            GridAutoFlow::ColumnDense => ts::GridAutoFlow::ColumnDense,
        };
        let a = &f.template_areas;
        if a.rows > 0 {
            out.grid_template_areas = Some(ts::GridTemplateAreas {
                areas: a
                    .areas
                    .iter()
                    .map(|a| ts::GridTemplateArea {
                        name: a.name.clone(),
                        row_start: a.row_start as u16,
                        row_end: a.row_end as u16,
                        column_start: a.column_start as u16,
                        column_end: a.column_end as u16,
                    })
                    .collect(),
                row_count: a.rows as u16,
                column_count: a.columns as u16,
            });
        }
    }
    Box::new(out)
}

/// The size of the content of a box with size containment, no matter what is in it.
pub(crate) fn contained(b: &LBox) -> (Option<f32>, Option<f32>) {
    let l = &b.style.layout;
    let c = l.containment();
    if !c.intersects(Contain::SIZE | Contain::INLINE_SIZE) || matches!(b.kind, Kind::Inline | Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup | Kind::Cell | Kind::Caption) {
        return (None, None);
    }
    let size = |v: &ContainIntrinsicSize| v.length.unwrap_or(0.0);
    (Some(size(&l.contain_intrinsic_width)), c.contains(Contain::SIZE).then(|| size(&l.contain_intrinsic_height)))
}

/// Preferred width / height ratio.
pub(crate) fn ratio(b: &LBox) -> Option<f32> {
    let a = &b.style.layout.aspect_ratio;
    let natural = matches!(b.kind, Kind::Replaced(_)).then_some(b.natural.ratio).flatten().filter(|_| contained(b).0.is_none());
    let own = a.ratio.filter(|r| r.0 > 0.0 && r.1 > 0.0).map(|r| r.0 / r.1);
    if a.auto { natural.or(own) } else { own.or(natural) }
}

/// Whether the ratio is that of the border box. With `auto` it is always that of the content.
pub(crate) fn ratio_of_border_box(b: &LBox) -> bool {
    let l = &b.style.layout;
    l.box_sizing == BoxSizing::BorderBox && !l.aspect_ratio.auto
}

pub(crate) fn border_edges(style: &ComputedStyle) -> Edges {
    let w = &style.border.width;
    Edges { top: w.top, right: w.right, bottom: w.bottom, left: w.left }
}

pub(crate) fn padding_edges(style: &ComputedStyle, basis: f32) -> Edges {
    let p = &style.layout.padding;
    let f = |l: &LengthPercentage| l.resolve(basis).max(0.0);
    Edges { top: f(&p.top), right: f(&p.right), bottom: f(&p.bottom), left: f(&p.left) }
}

pub(crate) fn font_style(s: FontStyle) -> gfx::FontStyle {
    match s {
        FontStyle::Normal => gfx::FontStyle::Normal,
        FontStyle::Italic => gfx::FontStyle::Italic,
        FontStyle::Oblique(d) => gfx::FontStyle::Oblique(d),
    }
}
