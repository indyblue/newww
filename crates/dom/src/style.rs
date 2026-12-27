//! `ComputedStyle`: reference-counted property groups.
//!
//! Every field holds a computed value. `Default` on each group gives CSS initial values.
//! Groups in the first block inherit as a whole, the rest never do; the handful of
//! exceptions are noted on the fields.

use crate::color::{AbsoluteColor, Color};
use crate::values::*;
use rustc_hash::FxHashMap;
use std::rc::Rc;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ComputedStyle {
    // Inherited groups.
    pub font: Rc<FontStyleGroup>,
    pub text: Rc<TextStyle>,
    pub inherited: Rc<InheritedStyle>,
    pub svg: Rc<SvgStyle>,
    /// Custom properties (`--name` including the dashes), fully substituted.
    pub vars: Rc<CustomProperties>,
    /// Custom properties registered with `inherits: false`. Look both up with `var`.
    pub own_vars: Rc<CustomProperties>,
    // Non-inherited groups.
    pub layout: Rc<BoxStyle>,
    pub flex: Rc<FlexGridStyle>,
    pub background: Rc<BackgroundStyle>,
    pub border: Rc<BorderGroup>,
    pub effects: Rc<EffectsStyle>,
    pub misc: Rc<MiscStyle>,
    pub animation: Rc<AnimationStyle>,
}

/// Custom properties by name. Elements that add some layer them over their parent's map, so
/// large themes are not copied around.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CustomProperties {
    /// `None` hides an entry further up.
    own: FxHashMap<Str, Option<Str>>,
    parent: Option<Rc<Self>>,
    depth: u32,
}

impl CustomProperties {
    pub fn get(&self, name: &str) -> Option<&Str> {
        let mut map = self;
        loop {
            if let Some(v) = map.own.get(name) {
                return v.as_ref();
            }
            map = map.parent.as_deref()?;
        }
    }

    /// All entries, sorted by name.
    pub fn entries(&self) -> Vec<(Str, Str)> {
        let mut all: Vec<_> = self.merged().into_iter().filter_map(|(k, v)| Some((k, v?))).collect();
        all.sort_unstable();
        all
    }

    fn merged(&self) -> FxHashMap<Str, Option<Str>> {
        let mut out = self.parent.as_ref().map(|p| p.merged()).unwrap_or_default();
        out.extend(self.own.iter().map(|(k, v)| (k.clone(), v.clone())));
        out
    }

    /// `parent` with some entries set (`Some`) or removed (`None`).
    pub(crate) fn layer(parent: &Rc<Self>, changes: impl IntoIterator<Item = (Str, Option<Str>)>) -> Rc<Self> {
        let own: FxHashMap<_, _> = changes.into_iter().collect();
        if own.is_empty() {
            return parent.clone();
        }
        let mut new = Self { own, parent: Some(parent.clone()), depth: parent.depth + 1 };
        // Keep lookups short.
        if new.depth > 6 {
            new = Self { own: new.merged(), parent: None, depth: 0 };
        }
        Rc::new(new)
    }
}

/// Where a font size comes from. Browsers give `monospace` a smaller default size, which matters
/// to every size that is not an absolute length.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontSizeBasis {
    /// The default size, possibly scaled on the way down.
    #[default]
    Default,
    /// A keyword such as `medium` on this element. Only seen while cascading.
    Keyword,
    /// An absolute length, here or on an ancestor.
    Fixed,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FontStyleGroup {
    pub family: Rc<[FontFamily]>,
    pub size: f32,
    pub size_basis: FontSizeBasis,
    /// 1..=1000
    pub weight: f32,
    pub style: FontStyle,
    /// `font-stretch` as a fraction, 1.0 is normal.
    pub stretch: f32,
    pub line_height: LineHeight,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub kerning: FontKerning,
    pub optical_sizing: FontOpticalSizing,
    pub variant_caps: FontVariantCaps,
    pub variant_ligatures: FontVariantList,
    pub variant_numeric: FontVariantList,
    pub variant_east_asian: FontVariantList,
    pub variant_position: FontVariantList,
    pub feature_settings: Rc<[FontSetting]>,
    pub variation_settings: Rc<[FontSetting]>,
    pub smoothing: FontSmoothing,
    pub text_rendering: TextRendering,
}

impl Default for FontStyleGroup {
    fn default() -> Self {
        Self {
            family: Rc::new([FontFamily::Generic(GenericFamily::Serif)]),
            size: 16.0,
            size_basis: FontSizeBasis::Default,
            weight: 400.0,
            style: FontStyle::Normal,
            stretch: 1.0,
            line_height: LineHeight::Normal,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            kerning: FontKerning::Auto,
            optical_sizing: FontOpticalSizing::Auto,
            variant_caps: FontVariantCaps::Normal,
            variant_ligatures: Default::default(),
            variant_numeric: Default::default(),
            variant_east_asian: Default::default(),
            variant_position: Default::default(),
            feature_settings: Rc::new([]),
            variation_settings: Rc::new([]),
            smoothing: FontSmoothing::Auto,
            text_rendering: TextRendering::Auto,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TextStyle {
    /// Never `CurrentColor`.
    pub color: Color,
    pub align: TextAlign,
    pub align_last: TextAlignLast,
    /// Used alignment when the computed keyword is still `match-parent`.
    pub matched_align_last: TextAlignLast,
    pub transform: TextTransform,
    pub casing: Casing,
    pub indent: TextIndent,
    pub white_space_collapse: WhiteSpaceCollapse,
    pub wrap_mode: TextWrapMode,
    pub wrap_style: TextWrapStyle,
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    pub line_break: LineBreak,
    pub hyphens: Hyphens,
    pub hyphenate_character: HyphenateCharacter,
    pub tab_size: TabSize,
    pub direction: Direction,
    pub writing_mode: WritingMode,
    pub orientation: TextOrientation,
    pub shadow: Rc<[Shadow]>,
    /// `None` is `auto`.
    pub underline_offset: Option<LengthPercentage>,
    pub underline_position: UnderlinePosition,
    pub skip_ink: SkipInk,
    /// `-webkit-text-fill-color`
    pub fill_color: Color,
    /// `-webkit-text-stroke-width` / `-color`
    pub stroke_width: f32,
    pub stroke_color: Color,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            color: Color::BLACK,
            align: TextAlign::Start,
            align_last: TextAlignLast::Auto,
            matched_align_last: TextAlignLast::Auto,
            transform: TextTransform::None,
            casing: Casing::Default,
            indent: Default::default(),
            white_space_collapse: WhiteSpaceCollapse::Collapse,
            wrap_mode: TextWrapMode::Wrap,
            wrap_style: TextWrapStyle::Auto,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            line_break: LineBreak::Auto,
            hyphens: Hyphens::Manual,
            hyphenate_character: HyphenateCharacter::Auto,
            tab_size: Default::default(),
            direction: Direction::Ltr,
            writing_mode: WritingMode::HorizontalTb,
            orientation: TextOrientation::Mixed,
            shadow: Rc::new([]),
            underline_offset: None,
            underline_position: UnderlinePosition::Auto,
            skip_ink: SkipInk::Auto,
            fill_color: Color::CurrentColor,
            stroke_width: 0.0,
            stroke_color: Color::CurrentColor,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InheritedStyle {
    pub visibility: Visibility,
    pub cursor: Cursor,
    pub pointer_events: PointerEvents,
    /// Not inherited in the spec, but `auto` resolves to the parent's value in effect; the
    /// engine models it as inherited.
    pub user_select: UserSelect,
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,
    pub list_style_image: Image,
    pub quotes: Quotes,
    pub border_collapse: BorderCollapse,
    /// Horizontal and vertical `border-spacing`.
    pub border_spacing: (f32, f32),
    pub caption_side: CaptionSide,
    pub empty_cells: EmptyCells,
    pub color_scheme: ColorScheme,
    pub accent_color: ColorOrAuto,
    pub caret_color: ColorOrAuto,
    pub image_rendering: ImageRendering,
    /// `None` is `auto`.
    pub scrollbar_color: Option<ScrollbarColor>,
    pub forced_color_adjust: ForcedColorAdjust,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SvgStyle {
    pub fill: Paint,
    pub fill_opacity: f32,
    pub fill_rule: FillRule,
    pub clip_rule: FillRule,
    pub stroke: Paint,
    pub stroke_width: LengthPercentage,
    pub stroke_opacity: f32,
    pub stroke_linecap: LineCap,
    pub stroke_linejoin: LineJoin,
    pub stroke_miterlimit: f32,
    /// Empty is `none`.
    pub stroke_dasharray: Rc<[LengthPercentage]>,
    pub stroke_dashoffset: LengthPercentage,
    pub text_anchor: TextAnchor,
    pub dominant_baseline: DominantBaseline,
    pub color_interpolation: ColorInterpolation,
    pub color_interpolation_filters: ColorInterpolation,
    pub shape_rendering: ShapeRendering,
    /// `url(#id)` references without the hash, empty for `none`.
    pub marker_start: Str,
    pub marker_mid: Str,
    pub marker_end: Str,
}

impl Default for SvgStyle {
    fn default() -> Self {
        Self {
            fill: Paint::Color(Color::BLACK),
            fill_opacity: 1.0,
            fill_rule: FillRule::NonZero,
            clip_rule: FillRule::NonZero,
            stroke: Paint::None,
            stroke_width: LengthPercentage::Px(1.0),
            stroke_opacity: 1.0,
            stroke_linecap: LineCap::Butt,
            stroke_linejoin: LineJoin::Miter,
            stroke_miterlimit: 4.0,
            stroke_dasharray: Rc::new([]),
            stroke_dashoffset: LengthPercentage::ZERO,
            text_anchor: TextAnchor::Start,
            dominant_baseline: DominantBaseline::Auto,
            color_interpolation: ColorInterpolation::SRgb,
            color_interpolation_filters: ColorInterpolation::LinearRgb,
            shape_rendering: ShapeRendering::Auto,
            marker_start: "".into(),
            marker_mid: "".into(),
            marker_end: "".into(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoxStyle {
    /// Already blockified where CSS requires it.
    pub display: Display,
    /// Whether it was inline-level before that, which decides where positioned boxes would have been.
    pub was_inline: bool,
    pub position: PositionKind,
    pub float: Float,
    pub clear: Clear,
    pub inset: Sides<LengthPercentageAuto>,
    pub z_index: ZIndex,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    pub overflow_clip_margin: OverflowClipMargin,
    pub box_sizing: BoxSizing,
    pub width: Size,
    pub height: Size,
    pub min_width: Size,
    pub min_height: Size,
    /// `Size::None` when unlimited.
    pub max_width: Size,
    pub max_height: Size,
    pub aspect_ratio: AspectRatio,
    pub margin: Sides<LengthPercentageAuto>,
    pub padding: Sides<LengthPercentage>,
    pub vertical_align: VerticalAlign,
    pub contain: Contain,
    pub contain_intrinsic_width: ContainIntrinsicSize,
    pub contain_intrinsic_height: ContainIntrinsicSize,
    pub content_visibility: ContentVisibility,
    pub container_type: ContainerType,
    pub container_name: Rc<[Str]>,
    pub object_fit: ObjectFit,
    pub object_position: Position,
    pub break_before: BreakValue,
    pub break_after: BreakValue,
    pub break_inside: BreakValue,
}

impl BoxStyle {
    /// `contain` with what other properties add to it.
    pub fn containment(&self) -> Contain {
        let container = match self.container_type {
            ContainerType::Normal => Contain::empty(),
            ContainerType::InlineSize => Contain::INLINE_SIZE,
            ContainerType::Size => Contain::SIZE,
        };
        let skipped = match self.content_visibility {
            ContentVisibility::Visible => Contain::empty(),
            ContentVisibility::Auto => Contain::LAYOUT | Contain::PAINT,
            ContentVisibility::Hidden => Contain::LAYOUT | Contain::PAINT | Contain::SIZE,
        };
        self.contain | container | skipped
    }
}

impl Default for BoxStyle {
    fn default() -> Self {
        Self {
            display: Display::Inline,
            was_inline: true,
            position: PositionKind::Static,
            float: Float::None,
            clear: Clear::None,
            inset: Default::default(),
            z_index: ZIndex::Auto,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            overflow_clip_margin: Default::default(),
            box_sizing: BoxSizing::ContentBox,
            width: Size::Auto,
            height: Size::Auto,
            min_width: Size::Auto,
            min_height: Size::Auto,
            max_width: Size::None,
            max_height: Size::None,
            aspect_ratio: Default::default(),
            margin: Sides::all(LengthPercentageAuto::ZERO),
            padding: Default::default(),
            vertical_align: Default::default(),
            contain: Default::default(),
            contain_intrinsic_width: Default::default(),
            contain_intrinsic_height: Default::default(),
            content_visibility: ContentVisibility::Visible,
            container_type: Default::default(),
            container_name: Rc::new([]),
            object_fit: ObjectFit::Fill,
            object_position: Position::CENTER,
            break_before: Default::default(),
            break_after: Default::default(),
            break_inside: Default::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FlexGridStyle {
    pub direction: FlexDirection,
    pub wrap: FlexWrap,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Size,
    pub order: i32,
    pub align_content: Aligned<AlignContent>,
    pub justify_content: Aligned<AlignContent>,
    pub align_items: Aligned<AlignItems>,
    pub justify_items: Aligned<AlignItems>,
    /// `Auto` defers to the container's `align_items`.
    pub align_self: Aligned<AlignItems>,
    pub justify_self: Aligned<AlignItems>,
    pub row_gap: Gap,
    pub column_gap: Gap,
    pub template_rows: Rc<TrackList>,
    pub template_columns: Rc<TrackList>,
    pub template_areas: Rc<GridAreas>,
    pub auto_rows: Rc<[TrackSize]>,
    pub auto_columns: Rc<[TrackSize]>,
    pub auto_flow: GridAutoFlow,
    pub row_start: GridLine,
    pub row_end: GridLine,
    pub column_start: GridLine,
    pub column_end: GridLine,
}

impl Default for FlexGridStyle {
    fn default() -> Self {
        Self {
            direction: Default::default(),
            wrap: Default::default(),
            grow: 0.0,
            shrink: 1.0,
            basis: Size::Auto,
            order: 0,
            align_content: Default::default(),
            justify_content: Default::default(),
            align_items: Default::default(),
            justify_items: Default::default(),
            align_self: Aligned { to: AlignItems::Auto, safety: Safety::Default },
            justify_self: Aligned { to: AlignItems::Auto, safety: Safety::Default },
            row_gap: None,
            column_gap: None,
            template_rows: Default::default(),
            template_columns: Default::default(),
            template_areas: Default::default(),
            auto_rows: Rc::new([TrackSize::default()]),
            auto_columns: Rc::new([TrackSize::default()]),
            auto_flow: Default::default(),
            row_start: Default::default(),
            row_end: Default::default(),
            column_start: Default::default(),
            column_end: Default::default(),
        }
    }
}

/// Parallel layer lists as in CSS: `images` decides the layer count, others repeat.
/// Use [`BackgroundStyle::layers`] to iterate. The first layer is on top.
#[derive(Clone, Debug, PartialEq)]
pub struct BackgroundStyle {
    pub color: Color,
    pub images: Rc<[Image]>,
    pub position_x: Rc<[LengthPercentage]>,
    pub position_y: Rc<[LengthPercentage]>,
    pub sizes: Rc<[BackgroundSize]>,
    pub repeats: Rc<[BackgroundRepeat]>,
    pub origins: Rc<[GeometryBox]>,
    pub clips: Rc<[GeometryBox]>,
    pub attachments: Rc<[Attachment]>,
    pub blend_modes: Rc<[BlendMode]>,
}

impl Default for BackgroundStyle {
    fn default() -> Self {
        Self {
            color: Color::TRANSPARENT,
            images: Rc::new([Image::None]),
            position_x: Rc::new([LengthPercentage::Percent(0.0)]),
            position_y: Rc::new([LengthPercentage::Percent(0.0)]),
            sizes: Rc::new([Default::default()]),
            repeats: Rc::new([Default::default()]),
            origins: Rc::new([GeometryBox::PaddingBox]),
            clips: Rc::new([GeometryBox::BorderBox]),
            attachments: Rc::new([Default::default()]),
            blend_modes: Rc::new([Default::default()]),
        }
    }
}

/// One background or mask layer.
#[derive(Clone, Copy, Debug)]
pub struct Layer<'a> {
    pub image: &'a Image,
    pub x: &'a LengthPercentage,
    pub y: &'a LengthPercentage,
    pub size: &'a BackgroundSize,
    pub repeat: BackgroundRepeat,
    pub origin: GeometryBox,
    pub clip: GeometryBox,
    pub attachment: Attachment,
    pub blend_mode: BlendMode,
}

fn cycle<T>(v: &[T], i: usize) -> &T {
    &v[i % v.len()]
}

impl BackgroundStyle {
    /// Layers top to bottom, skipping `none` images. The color is painted below all of them,
    /// clipped to [`BackgroundStyle::color_clip`].
    pub fn layers(&self) -> impl DoubleEndedIterator<Item = Layer<'_>> {
        self.images.iter().enumerate().filter(|(_, i)| **i != Image::None).map(|(i, image)| Layer {
            image,
            x: cycle(&self.position_x, i),
            y: cycle(&self.position_y, i),
            size: cycle(&self.sizes, i),
            repeat: *cycle(&self.repeats, i),
            origin: *cycle(&self.origins, i),
            clip: *cycle(&self.clips, i),
            attachment: *cycle(&self.attachments, i),
            blend_mode: *cycle(&self.blend_modes, i),
        })
    }

    /// The clip box of the bottom layer, which also clips the color.
    pub fn color_clip(&self) -> GeometryBox {
        *cycle(&self.clips, self.images.len() - 1)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct BorderGroup {
    /// Used widths: 0 when the style is `none` or `hidden`.
    pub width: Sides<f32>,
    pub style: Sides<BorderStyle>,
    pub color: Sides<Color>,
    pub radius: Corners<Radius>,
    pub image_source: Image,
    pub image_slice: BorderImageSlice,
    pub image_width: Sides<BorderImageLength>,
    pub image_outset: Sides<BorderImageLength>,
    pub image_repeat: (BorderImageRepeatStyle, BorderImageRepeatStyle),
    /// Used width: 0 when the style is `none`.
    pub outline_width: f32,
    pub outline_style: BorderStyle,
    pub outline_color: Color,
    pub outline_offset: f32,
    /// First shadow is on top.
    pub shadow: Rc<[Shadow]>,
}

impl Default for BorderGroup {
    fn default() -> Self {
        Self {
            width: Default::default(),
            style: Default::default(),
            color: Default::default(),
            radius: Default::default(),
            image_source: Image::None,
            image_slice: BorderImageSlice { sides: Sides::all(BorderImageLength::Length(LengthPercentage::Percent(1.0))), fill: false },
            image_width: Sides::all(BorderImageLength::Number(1.0)),
            image_outset: Sides::all(BorderImageLength::Number(0.0)),
            image_repeat: Default::default(),
            outline_width: 0.0,
            outline_style: BorderStyle::None,
            outline_color: Color::CurrentColor,
            outline_offset: 0.0,
            shadow: Rc::new([]),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectsStyle {
    pub opacity: f32,
    pub transform: Rc<[TransformOp]>,
    pub translate: Option<Translate>,
    pub rotate: Option<Rotate>,
    pub scale: Option<(f32, f32, f32)>,
    pub transform_origin: TransformOrigin,
    pub transform_box: GeometryBox,
    pub transform_style: TransformStyle,
    pub backface_visibility: BackfaceVisibility,
    /// `None` is `none`.
    pub perspective: Option<f32>,
    pub perspective_origin: Position,
    pub filter: Rc<[FilterOp]>,
    pub backdrop_filter: Rc<[FilterOp]>,
    pub mix_blend_mode: BlendMode,
    pub isolation: Isolation,
    /// `view-transition-name`; empty for `none`
    pub transition_name: Rc<[Str]>,
    pub transition_class: Rc<[Str]>,
    /// The old `clip`, which ends up in `clip_path` where it applies
    pub clip: ClipPath,
    pub clip_path: ClipPath,
    pub mask_images: Rc<[Image]>,
    pub mask_position_x: Rc<[LengthPercentage]>,
    pub mask_position_y: Rc<[LengthPercentage]>,
    pub mask_sizes: Rc<[BackgroundSize]>,
    pub mask_repeats: Rc<[BackgroundRepeat]>,
    pub mask_origins: Rc<[GeometryBox]>,
    pub mask_clips: Rc<[GeometryBox]>,
    pub mask_modes: Rc<[MaskMode]>,
    pub mask_composites: Rc<[MaskComposite]>,
    pub will_change: WillChange,
}

impl Default for EffectsStyle {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            transform: Rc::new([]),
            translate: None,
            rotate: None,
            scale: None,
            transform_origin: Default::default(),
            transform_box: GeometryBox::ViewBox,
            transform_style: Default::default(),
            backface_visibility: Default::default(),
            perspective: None,
            perspective_origin: Position::CENTER,
            filter: Rc::new([]),
            backdrop_filter: Rc::new([]),
            mix_blend_mode: Default::default(),
            isolation: Default::default(),
            transition_name: Rc::new([]),
            transition_class: Rc::new([]),
            clip: Default::default(),
            clip_path: Default::default(),
            mask_images: Rc::new([Image::None]),
            mask_position_x: Rc::new([LengthPercentage::Percent(0.0)]),
            mask_position_y: Rc::new([LengthPercentage::Percent(0.0)]),
            mask_sizes: Rc::new([Default::default()]),
            mask_repeats: Rc::new([Default::default()]),
            mask_origins: Rc::new([GeometryBox::BorderBox]),
            mask_clips: Rc::new([GeometryBox::BorderBox]),
            mask_modes: Rc::new([Default::default()]),
            mask_composites: Rc::new([Default::default()]),
            will_change: Default::default(),
        }
    }
}

impl EffectsStyle {
    pub fn has_transform(&self) -> bool {
        !self.transform.is_empty() || self.translate.is_some() || self.rotate.is_some() || self.scale.is_some()
    }

    /// Mask layers top to bottom with their mode and compositing, skipping `none` images.
    pub fn mask_layers(&self) -> impl DoubleEndedIterator<Item = (Layer<'_>, MaskMode, MaskComposite)> {
        self.mask_images.iter().enumerate().filter(|(_, i)| **i != Image::None).map(|(i, image)| {
            let layer = Layer {
                image,
                x: cycle(&self.mask_position_x, i),
                y: cycle(&self.mask_position_y, i),
                size: cycle(&self.mask_sizes, i),
                repeat: *cycle(&self.mask_repeats, i),
                origin: *cycle(&self.mask_origins, i),
                clip: *cycle(&self.mask_clips, i),
                attachment: Attachment::Scroll,
                blend_mode: BlendMode::Normal,
            };
            (layer, *cycle(&self.mask_modes, i), *cycle(&self.mask_composites, i))
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MiscStyle {
    pub decoration_line: TextDecorationLine,
    pub decoration_style: TextDecorationStyle,
    pub decoration_color: Color,
    pub decoration_thickness: TextDecorationThickness,
    pub text_overflow: TextOverflow,
    /// `line-clamp` / `-webkit-line-clamp`; `None` is `none`.
    pub line_clamp: Option<u32>,
    pub unicode_bidi: UnicodeBidi,
    pub content: Content,
    pub counter_reset: Rc<[CounterChange]>,
    pub counter_increment: Rc<[CounterChange]>,
    pub counter_set: Rc<[CounterChange]>,
    pub table_layout: TableLayout,
    pub resize: Resize,
    pub appearance: Appearance,
    pub field_sizing: FieldSizing,
    pub app_region: AppRegion,
    pub touch_action: TouchAction,
    pub scroll_behavior: ScrollBehavior,
    pub scrollbar_width: ScrollbarWidth,
    pub scrollbar_gutter: ScrollbarGutter,
    pub overscroll_x: OverscrollBehavior,
    pub overscroll_y: OverscrollBehavior,
    pub scroll_margin: Sides<f32>,
    pub scroll_padding: Sides<LengthPercentageAuto>,
    pub scroll_snap_type: ScrollSnapType,
    /// (block, inline)
    pub scroll_snap_align: (ScrollSnapAlign, ScrollSnapAlign),
    pub scroll_snap_stop: ScrollSnapStop,
    /// `None` is `auto`.
    pub column_count: Option<u32>,
    pub column_width: Option<f32>,
    pub column_fill: ColumnFill,
    pub column_span: ColumnSpan,
    pub column_rule_width: f32,
    pub column_rule_style: BorderStyle,
    pub column_rule_color: Color,
    // SVG properties that do not inherit.
    pub stop_color: Color,
    pub stop_opacity: f32,
    pub flood_color: Color,
    pub flood_opacity: f32,
    pub vector_effect: VectorEffect,
}

impl Default for MiscStyle {
    fn default() -> Self {
        Self {
            decoration_line: Default::default(),
            decoration_style: Default::default(),
            decoration_color: Color::CurrentColor,
            decoration_thickness: Default::default(),
            text_overflow: Default::default(),
            line_clamp: None,
            unicode_bidi: Default::default(),
            content: Default::default(),
            counter_reset: Rc::new([]),
            counter_increment: Rc::new([]),
            counter_set: Rc::new([]),
            table_layout: Default::default(),
            resize: Default::default(),
            appearance: Default::default(),
            field_sizing: Default::default(),
            app_region: Default::default(),
            touch_action: Default::default(),
            scroll_behavior: Default::default(),
            scrollbar_width: Default::default(),
            scrollbar_gutter: Default::default(),
            overscroll_x: Default::default(),
            overscroll_y: Default::default(),
            scroll_margin: Default::default(),
            scroll_padding: Default::default(),
            scroll_snap_type: Default::default(),
            scroll_snap_align: Default::default(),
            scroll_snap_stop: Default::default(),
            column_count: None,
            column_width: None,
            column_fill: Default::default(),
            column_span: Default::default(),
            column_rule_width: 0.0,
            column_rule_style: BorderStyle::None,
            column_rule_color: Color::CurrentColor,
            stop_color: Color::BLACK,
            stop_opacity: 1.0,
            flood_color: Color::BLACK,
            flood_opacity: 1.0,
            vector_effect: Default::default(),
        }
    }
}

/// Parallel lists as in CSS; the `*_property` / `names` list decides the count.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationStyle {
    pub transition_property: Rc<[TransitionProperty]>,
    pub transition_duration: Rc<[f32]>,
    pub transition_delay: Rc<[f32]>,
    pub transition_timing: Rc<[TimingFunction]>,
    pub transition_behavior: Rc<[TransitionBehavior]>,
    /// Empty string is `none`.
    pub names: Rc<[Str]>,
    pub durations: Rc<[f32]>,
    pub delays: Rc<[f32]>,
    pub timings: Rc<[TimingFunction]>,
    /// `f32::INFINITY` is `infinite`.
    pub iteration_counts: Rc<[f32]>,
    pub directions: Rc<[AnimationDirection]>,
    pub fill_modes: Rc<[AnimationFillMode]>,
    pub play_states: Rc<[AnimationPlayState]>,
    pub compositions: Rc<[AnimationComposition]>,
}

impl Default for AnimationStyle {
    fn default() -> Self {
        Self {
            transition_property: Rc::new([TransitionProperty::All]),
            transition_duration: Rc::new([0.0]),
            transition_delay: Rc::new([0.0]),
            transition_timing: Rc::new([Default::default()]),
            transition_behavior: Rc::new([Default::default()]),
            names: Rc::new(["".into()]),
            durations: Rc::new([0.0]),
            delays: Rc::new([0.0]),
            timings: Rc::new([Default::default()]),
            iteration_counts: Rc::new([1.0]),
            directions: Rc::new([Default::default()]),
            fill_modes: Rc::new([Default::default()]),
            play_states: Rc::new([Default::default()]),
            compositions: Rc::new([Default::default()]),
        }
    }
}

impl ComputedStyle {
    /// The style an anonymous box (or `display: contents` text) gets: inherited groups are
    /// shared, everything else is initial.
    pub fn inherit(&self) -> Self {
        Self {
            font: self.font.clone(),
            text: self.text.clone(),
            inherited: self.inherited.clone(),
            svg: self.svg.clone(),
            vars: self.vars.clone(),
            ..INITIAL.with(|s| s.clone())
        }
    }

    /// A custom property set on or inherited by this element.
    pub fn var(&self, name: &str) -> Option<&Str> {
        self.own_vars.get(name).or_else(|| self.vars.get(name))
    }

    /// `css` with every `var()` replaced, if all of them have a value.
    pub fn substitute(&self, css: &str) -> Option<String> {
        crate::vars::substitute(css, &mut |name| self.var(name).cloned())
    }

    /// The element's own `color`.
    pub fn color(&self) -> AbsoluteColor {
        self.text.color.resolve(AbsoluteColor::BLACK)
    }

    /// Resolve `currentcolor` against this element.
    pub fn resolve_color(&self, c: Color) -> AbsoluteColor {
        c.resolve(self.color())
    }
}

thread_local! {
    static INITIAL: ComputedStyle = ComputedStyle::default();
}

impl ComputedStyle {
    /// All initial values, sharing one set of groups per thread.
    pub fn initial() -> Self {
        INITIAL.with(|s| s.clone())
    }
}
