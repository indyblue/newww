//! The property table: every longhand with its name, storage and grammar, plus logical
//! properties, shorthand names and name lookup.

use crate::color::Color;
use crate::css::{Mix, Cx, Res};
use crate::effects::*;
use crate::grammar::*;
use crate::style::ComputedStyle;
use crate::values::*;
use cssparser::Parser;
use rustc_hash::FxHashMap;
use std::rc::Rc;
use std::sync::OnceLock;

macro_rules! longhands {
    ($($id:ident $name:literal $group:ident . $($field:ident).+ : $g:ty;)*) => {
        /// Every longhand property stored in `ComputedStyle`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[repr(u16)]
        pub enum LonghandId { $($id),* }

        /// A computed value together with the property it belongs to.
        #[derive(Clone, Debug, PartialEq)]
        pub enum Value { $($id(<$g as Grammar>::T)),* }

        impl LonghandId {
            pub const ALL: &'static [LonghandId] = &[$(LonghandId::$id),*];
            pub fn name(self) -> &'static str {
                const NAMES: &[&str] = &[$($name),*];
                NAMES[self as usize]
            }
            fn group(self) -> &'static str {
                const GROUPS: &[&str] = &[$(stringify!($group)),*];
                GROUPS[self as usize]
            }
            pub fn parse(self, p: &mut Parser, cx: &Cx) -> Res<Value> {
                match self { $(Self::$id => <$g>::parse(p, cx).map(Value::$id)),* }
            }
            pub(crate) fn parse_item(self, p: &mut Parser, cx: &Cx) -> Res<()> {
                match self { $(Self::$id => <$g>::parse_item(p, cx)),* }
            }
        }

        impl Value {
            pub fn id(&self) -> LonghandId {
                match self { $(Value::$id(_) => LonghandId::$id),* }
            }
            /// Append the computed-value serialization.
            pub fn write(&self, out: &mut String) {
                match self { $(Value::$id(v) => <$g>::write(v, out)),* }
            }
            /// Interpolate or add up two values of the same property. `None` if there is nothing
            /// between them.
            pub fn combine(a: &Value, b: &Value, t: Mix) -> Option<Value> {
                match (a, b) {
                    $((Value::$id(a), Value::$id(b)) => <$g>::combine(a, b, t).map(Value::$id),)*
                    _ => None,
                }
            }
        }

        impl ComputedStyle {
            pub fn get(&self, id: LonghandId) -> Value {
                match id { $(LonghandId::$id => Value::$id(self.$group.$($field).+.clone())),* }
            }
            /// Set one property, unsharing its group only if the value differs.
            pub fn set(&mut self, value: &Value) {
                match value { $(Value::$id(v) => if self.$group.$($field).+ != *v {
                    Rc::make_mut(&mut self.$group).$($field).+ = v.clone();
                }),* }
            }
            /// Whether one property is equal in both styles.
            pub(crate) fn same(&self, other: &ComputedStyle, id: LonghandId) -> bool {
                match id { $(LonghandId::$id => Rc::ptr_eq(&self.$group, &other.$group) || self.$group.$($field).+ == other.$group.$($field).+),* }
            }
            /// Copy one property from another style (`inherit`, `initial`).
            pub fn copy_from(&mut self, id: LonghandId, from: &ComputedStyle) {
                match id { $(LonghandId::$id => if self.$group.$($field).+ != from.$group.$($field).+ {
                    Rc::make_mut(&mut self.$group).$($field).+ = from.$group.$($field).+.clone();
                }),* }
            }
        }
    };
}

type SizeMin = SizeOf<false, false>;
type SizeMax = SizeOf<true, false>;
type SizeBasis = SizeOf<false, true>;
type Lpa = K<LengthPercentageAuto>;

longhands! {
    // Resolved first: other properties depend on them.
    FontSize "font-size" font.size: crate::grammar::FontSize;
    FontFamily "font-family" font.family: Family;
    FontWeight "font-weight" font.weight: crate::grammar::FontWeight;
    FontStyle "font-style" font.style: K<crate::values::FontStyle>;
    FontStretch "font-stretch" font.stretch: crate::grammar::FontStretch;
    LineHeight "line-height" font.line_height: K<crate::values::LineHeight>;
    ColorScheme "color-scheme" inherited.color_scheme: K<crate::values::ColorScheme>;
    Color "color" text.color: OwnColor;
    Direction "direction" text.direction: K<crate::values::Direction>;
    WritingMode "writing-mode" text.writing_mode: K<crate::values::WritingMode>;

    LetterSpacing "letter-spacing" font.letter_spacing: Spacing;
    WordSpacing "word-spacing" font.word_spacing: Spacing;
    FontKerning "font-kerning" font.kerning: K<crate::values::FontKerning>;
    FontOpticalSizing "font-optical-sizing" font.optical_sizing: K<crate::values::FontOpticalSizing>;
    FontVariantCaps "font-variant-caps" font.variant_caps: K<crate::values::FontVariantCaps>;
    FontVariantLigatures "font-variant-ligatures" font.variant_ligatures: K<FontVariantList>;
    FontVariantNumeric "font-variant-numeric" font.variant_numeric: K<FontVariantList>;
    FontVariantEastAsian "font-variant-east-asian" font.variant_east_asian: K<FontVariantList>;
    FontVariantPosition "font-variant-position" font.variant_position: K<FontVariantList>;
    FontFeatureSettings "font-feature-settings" font.feature_settings: FontSettings<true>;
    FontVariationSettings "font-variation-settings" font.variation_settings: FontSettings<false>;
    WebkitFontSmoothing "-webkit-font-smoothing" font.smoothing: K<FontSmoothing>;
    TextRendering "text-rendering" font.text_rendering: K<crate::values::TextRendering>;

    TextAlign "text-align" text.align: K<crate::values::TextAlign>;
    TextAlignLast "text-align-last" text.align_last: K<crate::values::TextAlignLast>;
    TextTransform "text-transform" text.transform: K<crate::values::TextTransform>;
    TextIndent "text-indent" text.indent: K<crate::values::TextIndent>;
    WhiteSpaceCollapse "white-space-collapse" text.white_space_collapse: K<crate::values::WhiteSpaceCollapse>;
    TextWrapMode "text-wrap-mode" text.wrap_mode: K<crate::values::TextWrapMode>;
    TextWrapStyle "text-wrap-style" text.wrap_style: K<crate::values::TextWrapStyle>;
    WordBreak "word-break" text.word_break: K<crate::values::WordBreak>;
    OverflowWrap "overflow-wrap" text.overflow_wrap: K<crate::values::OverflowWrap>;
    LineBreak "line-break" text.line_break: K<crate::values::LineBreak>;
    Hyphens "hyphens" text.hyphens: K<crate::values::Hyphens>;
    HyphenateCharacter "hyphenate-character" text.hyphenate_character: K<crate::values::HyphenateCharacter>;
    TabSize "tab-size" text.tab_size: K<crate::values::TabSize>;
    TextOrientation "text-orientation" text.orientation: K<crate::values::TextOrientation>;
    TextShadow "text-shadow" text.shadow: Shadows<false>;
    TextUnderlineOffset "text-underline-offset" text.underline_offset: AutoOr<K<LengthPercentage>>;
    TextUnderlinePosition "text-underline-position" text.underline_position: K<UnderlinePosition>;
    TextDecorationSkipInk "text-decoration-skip-ink" text.skip_ink: K<SkipInk>;
    WebkitTextFillColor "-webkit-text-fill-color" text.fill_color: K<crate::color::Color>;
    WebkitTextStrokeWidth "-webkit-text-stroke-width" text.stroke_width: LineWidth;
    WebkitTextStrokeColor "-webkit-text-stroke-color" text.stroke_color: K<crate::color::Color>;

    Visibility "visibility" inherited.visibility: VisibilityProp;
    Cursor "cursor" inherited.cursor: K<crate::values::Cursor>;
    PointerEvents "pointer-events" inherited.pointer_events: K<crate::values::PointerEvents>;
    UserSelect "user-select" inherited.user_select: K<crate::values::UserSelect>;
    ListStyleType "list-style-type" inherited.list_style_type: K<crate::values::ListStyleType>;
    ListStylePosition "list-style-position" inherited.list_style_position: K<crate::values::ListStylePosition>;
    ListStyleImage "list-style-image" inherited.list_style_image: K<Image>;
    Quotes "quotes" inherited.quotes: K<crate::values::Quotes>;
    BorderCollapse "border-collapse" inherited.border_collapse: K<crate::values::BorderCollapse>;
    BorderSpacing "border-spacing" inherited.border_spacing: PairLen;
    CaptionSide "caption-side" inherited.caption_side: K<crate::values::CaptionSide>;
    EmptyCells "empty-cells" inherited.empty_cells: K<crate::values::EmptyCells>;
    AccentColor "accent-color" inherited.accent_color: AutoOr<K<crate::color::Color>>;
    CaretColor "caret-color" inherited.caret_color: AutoOr<K<crate::color::Color>>;
    ImageRendering "image-rendering" inherited.image_rendering: K<crate::values::ImageRendering>;
    ScrollbarColor "scrollbar-color" inherited.scrollbar_color: AutoOr<K<crate::values::ScrollbarColor>>;
    ForcedColorAdjust "forced-color-adjust" inherited.forced_color_adjust: K<crate::values::ForcedColorAdjust>;

    Fill "fill" svg.fill: K<Paint>;
    FillOpacity "fill-opacity" svg.fill_opacity: Alpha;
    FillRule "fill-rule" svg.fill_rule: K<crate::values::FillRule>;
    ClipRule "clip-rule" svg.clip_rule: K<crate::values::FillRule>;
    Stroke "stroke" svg.stroke: K<Paint>;
    StrokeWidth "stroke-width" svg.stroke_width: SvgLen;
    StrokeOpacity "stroke-opacity" svg.stroke_opacity: Alpha;
    StrokeLinecap "stroke-linecap" svg.stroke_linecap: K<LineCap>;
    StrokeLinejoin "stroke-linejoin" svg.stroke_linejoin: K<LineJoin>;
    StrokeMiterlimit "stroke-miterlimit" svg.stroke_miterlimit: PosNum;
    StrokeDasharray "stroke-dasharray" svg.stroke_dasharray: DashArray;
    StrokeDashoffset "stroke-dashoffset" svg.stroke_dashoffset: SvgLen;
    TextAnchor "text-anchor" svg.text_anchor: K<crate::values::TextAnchor>;
    DominantBaseline "dominant-baseline" svg.dominant_baseline: K<crate::values::DominantBaseline>;
    ColorInterpolation "color-interpolation" svg.color_interpolation: K<crate::values::ColorInterpolation>;
    ColorInterpolationFilters "color-interpolation-filters" svg.color_interpolation_filters: K<crate::values::ColorInterpolation>;
    ShapeRendering "shape-rendering" svg.shape_rendering: K<crate::values::ShapeRendering>;
    MarkerStart "marker-start" svg.marker_start: Marker;
    MarkerMid "marker-mid" svg.marker_mid: Marker;
    MarkerEnd "marker-end" svg.marker_end: Marker;

    Display "display" layout.display: K<crate::values::Display>;
    Position "position" layout.position: K<PositionKind>;
    Float "float" layout.float: K<crate::values::Float>;
    Clear "clear" layout.clear: K<crate::values::Clear>;
    Top "top" layout.inset.top: Lpa;
    Right "right" layout.inset.right: Lpa;
    Bottom "bottom" layout.inset.bottom: Lpa;
    Left "left" layout.inset.left: Lpa;
    ZIndex "z-index" layout.z_index: K<crate::values::ZIndex>;
    OverflowX "overflow-x" layout.overflow_x: K<Overflow>;
    OverflowY "overflow-y" layout.overflow_y: K<Overflow>;
    BoxSizing "box-sizing" layout.box_sizing: K<crate::values::BoxSizing>;
    Width "width" layout.width: SizeMin;
    Height "height" layout.height: SizeMin;
    MinWidth "min-width" layout.min_width: SizeMin;
    MinHeight "min-height" layout.min_height: SizeMin;
    MaxWidth "max-width" layout.max_width: SizeMax;
    MaxHeight "max-height" layout.max_height: SizeMax;
    AspectRatio "aspect-ratio" layout.aspect_ratio: K<crate::values::AspectRatio>;
    MarginTop "margin-top" layout.margin.top: Lpa;
    MarginRight "margin-right" layout.margin.right: Lpa;
    MarginBottom "margin-bottom" layout.margin.bottom: Lpa;
    MarginLeft "margin-left" layout.margin.left: Lpa;
    PaddingTop "padding-top" layout.padding.top: PosLp;
    PaddingRight "padding-right" layout.padding.right: PosLp;
    PaddingBottom "padding-bottom" layout.padding.bottom: PosLp;
    PaddingLeft "padding-left" layout.padding.left: PosLp;
    VerticalAlign "vertical-align" layout.vertical_align: K<crate::values::VerticalAlign>;
    OverflowClipMargin "overflow-clip-margin" layout.overflow_clip_margin: K<crate::values::OverflowClipMargin>;
    Contain "contain" layout.contain: K<crate::values::Contain>;
    ContainIntrinsicWidth "contain-intrinsic-width" layout.contain_intrinsic_width: K<crate::values::ContainIntrinsicSize>;
    ContainIntrinsicHeight "contain-intrinsic-height" layout.contain_intrinsic_height: K<crate::values::ContainIntrinsicSize>;
    ContentVisibility "content-visibility" layout.content_visibility: K<crate::values::ContentVisibility>;
    ContainerType "container-type" layout.container_type: K<crate::values::ContainerType>;
    ContainerName "container-name" layout.container_name: Names;
    ObjectFit "object-fit" layout.object_fit: K<crate::values::ObjectFit>;
    ObjectPosition "object-position" layout.object_position: K<crate::values::Position>;
    BreakBefore "break-before" layout.break_before: K<BreakValue>;
    BreakAfter "break-after" layout.break_after: K<BreakValue>;
    BreakInside "break-inside" layout.break_inside: K<BreakValue>;

    FlexDirection "flex-direction" flex.direction: K<crate::values::FlexDirection>;
    FlexWrap "flex-wrap" flex.wrap: K<crate::values::FlexWrap>;
    FlexGrow "flex-grow" flex.grow: PosNum;
    FlexShrink "flex-shrink" flex.shrink: PosNum;
    FlexBasis "flex-basis" flex.basis: SizeBasis;
    Order "order" flex.order: K<i32>;
    AlignContent "align-content" flex.align_content: K<Aligned<crate::values::AlignContent>>;
    JustifyContent "justify-content" flex.justify_content: K<Aligned<crate::values::AlignContent>>;
    AlignItems "align-items" flex.align_items: K<Aligned<crate::values::AlignItems>>;
    JustifyItems "justify-items" flex.justify_items: K<Aligned<crate::values::AlignItems>>;
    AlignSelf "align-self" flex.align_self: K<Aligned<crate::values::AlignItems>>;
    JustifySelf "justify-self" flex.justify_self: K<Aligned<crate::values::AlignItems>>;
    RowGap "row-gap" flex.row_gap: NormalOr<PosLp>;
    ColumnGap "column-gap" flex.column_gap: NormalOr<PosLp>;
    GridTemplateRows "grid-template-rows" flex.template_rows: Shared<K<TrackList>>;
    GridTemplateColumns "grid-template-columns" flex.template_columns: Shared<K<TrackList>>;
    GridTemplateAreas "grid-template-areas" flex.template_areas: Shared<K<GridAreas>>;
    GridAutoRows "grid-auto-rows" flex.auto_rows: Spaced<K<TrackSize>>;
    GridAutoColumns "grid-auto-columns" flex.auto_columns: Spaced<K<TrackSize>>;
    GridAutoFlow "grid-auto-flow" flex.auto_flow: K<crate::values::GridAutoFlow>;
    GridRowStart "grid-row-start" flex.row_start: K<GridLine>;
    GridRowEnd "grid-row-end" flex.row_end: K<GridLine>;
    GridColumnStart "grid-column-start" flex.column_start: K<GridLine>;
    GridColumnEnd "grid-column-end" flex.column_end: K<GridLine>;

    BackgroundColor "background-color" background.color: K<crate::color::Color>;
    BackgroundImage "background-image" background.images: List<K<Image>>;
    BackgroundPositionX "background-position-x" background.position_x: List<PosX>;
    BackgroundPositionY "background-position-y" background.position_y: List<PosY>;
    BackgroundSize "background-size" background.sizes: List<K<crate::values::BackgroundSize>>;
    BackgroundRepeat "background-repeat" background.repeats: List<K<crate::values::BackgroundRepeat>>;
    BackgroundOrigin "background-origin" background.origins: List<K<GeometryBox>>;
    BackgroundClip "background-clip" background.clips: List<K<GeometryBox>>;
    BackgroundAttachment "background-attachment" background.attachments: List<K<Attachment>>;
    BackgroundBlendMode "background-blend-mode" background.blend_modes: List<K<BlendMode>>;

    BorderTopWidth "border-top-width" border.width.top: LineWidth;
    BorderRightWidth "border-right-width" border.width.right: LineWidth;
    BorderBottomWidth "border-bottom-width" border.width.bottom: LineWidth;
    BorderLeftWidth "border-left-width" border.width.left: LineWidth;
    BorderTopStyle "border-top-style" border.style.top: K<BorderStyle>;
    BorderRightStyle "border-right-style" border.style.right: K<BorderStyle>;
    BorderBottomStyle "border-bottom-style" border.style.bottom: K<BorderStyle>;
    BorderLeftStyle "border-left-style" border.style.left: K<BorderStyle>;
    BorderTopColor "border-top-color" border.color.top: K<crate::color::Color>;
    BorderRightColor "border-right-color" border.color.right: K<crate::color::Color>;
    BorderBottomColor "border-bottom-color" border.color.bottom: K<crate::color::Color>;
    BorderLeftColor "border-left-color" border.color.left: K<crate::color::Color>;
    BorderTopLeftRadius "border-top-left-radius" border.radius.top_left: K<Radius>;
    BorderTopRightRadius "border-top-right-radius" border.radius.top_right: K<Radius>;
    BorderBottomRightRadius "border-bottom-right-radius" border.radius.bottom_right: K<Radius>;
    BorderBottomLeftRadius "border-bottom-left-radius" border.radius.bottom_left: K<Radius>;
    BorderImageSource "border-image-source" border.image_source: K<Image>;
    BorderImageSlice "border-image-slice" border.image_slice: K<crate::values::BorderImageSlice>;
    BorderImageWidth "border-image-width" border.image_width: K<Sides<BorderImageLength>>;
    BorderImageOutset "border-image-outset" border.image_outset: K<Sides<BorderImageLength>>;
    BorderImageRepeat "border-image-repeat" border.image_repeat: crate::grammar::BorderImageRepeat;
    OutlineWidth "outline-width" border.outline_width: LineWidth;
    OutlineStyle "outline-style" border.outline_style: K<BorderStyle>;
    OutlineColor "outline-color" border.outline_color: K<crate::color::Color>;
    OutlineOffset "outline-offset" border.outline_offset: Len;
    BoxShadow "box-shadow" border.shadow: Shadows<true>;

    Opacity "opacity" effects.opacity: Alpha;
    Transform "transform" effects.transform: crate::effects::Transform;
    Translate "translate" effects.translate: TranslateProp;
    Rotate "rotate" effects.rotate: RotateProp;
    Scale "scale" effects.scale: ScaleProp;
    TransformOrigin "transform-origin" effects.transform_origin: K<crate::values::TransformOrigin>;
    TransformBox "transform-box" effects.transform_box: K<GeometryBox>;
    TransformStyle "transform-style" effects.transform_style: K<crate::values::TransformStyle>;
    BackfaceVisibility "backface-visibility" effects.backface_visibility: K<crate::values::BackfaceVisibility>;
    Perspective "perspective" effects.perspective: NoneOr<PosLen>;
    PerspectiveOrigin "perspective-origin" effects.perspective_origin: K<crate::values::Position>;
    Filter "filter" effects.filter: crate::effects::Filter;
    BackdropFilter "backdrop-filter" effects.backdrop_filter: crate::effects::Filter;
    MixBlendMode "mix-blend-mode" effects.mix_blend_mode: K<BlendMode>;
    Isolation "isolation" effects.isolation: K<crate::values::Isolation>;
    ViewTransitionName "view-transition-name" effects.transition_name: Names;
    ViewTransitionClass "view-transition-class" effects.transition_class: Names;
    Clip "clip" effects.clip: Clip;
    ClipPath "clip-path" effects.clip_path: K<crate::values::ClipPath>;
    MaskImage "mask-image" effects.mask_images: List<K<Image>>;
    MaskPositionX "mask-position-x" effects.mask_position_x: List<PosX>;
    MaskPositionY "mask-position-y" effects.mask_position_y: List<PosY>;
    MaskSize "mask-size" effects.mask_sizes: List<K<crate::values::BackgroundSize>>;
    MaskRepeat "mask-repeat" effects.mask_repeats: List<K<crate::values::BackgroundRepeat>>;
    MaskOrigin "mask-origin" effects.mask_origins: List<K<GeometryBox>>;
    MaskClip "mask-clip" effects.mask_clips: List<K<GeometryBox>>;
    MaskMode "mask-mode" effects.mask_modes: List<K<crate::values::MaskMode>>;
    MaskComposite "mask-composite" effects.mask_composites: List<K<crate::values::MaskComposite>>;
    WillChange "will-change" effects.will_change: K<crate::values::WillChange>;

    TextDecorationLine "text-decoration-line" misc.decoration_line: K<crate::values::TextDecorationLine>;
    TextDecorationStyle "text-decoration-style" misc.decoration_style: K<crate::values::TextDecorationStyle>;
    TextDecorationColor "text-decoration-color" misc.decoration_color: K<crate::color::Color>;
    TextDecorationThickness "text-decoration-thickness" misc.decoration_thickness: K<crate::values::TextDecorationThickness>;
    TextOverflow "text-overflow" misc.text_overflow: K<crate::values::TextOverflow>;
    WebkitLineClamp "-webkit-line-clamp" misc.line_clamp: NoneOr<PositiveInt>;
    UnicodeBidi "unicode-bidi" misc.unicode_bidi: K<crate::values::UnicodeBidi>;
    Content "content" misc.content: K<crate::values::Content>;
    CounterReset "counter-reset" misc.counter_reset: Counters<0>;
    CounterIncrement "counter-increment" misc.counter_increment: Counters<1>;
    CounterSet "counter-set" misc.counter_set: Counters<0>;
    TableLayout "table-layout" misc.table_layout: K<crate::values::TableLayout>;
    Resize "resize" misc.resize: K<crate::values::Resize>;
    Appearance "appearance" misc.appearance: K<crate::values::Appearance>;
    FieldSizing "field-sizing" misc.field_sizing: K<crate::values::FieldSizing>;
    AppRegion "-webkit-app-region" misc.app_region: K<crate::values::AppRegion>;
    TouchAction "touch-action" misc.touch_action: K<crate::values::TouchAction>;
    ScrollBehavior "scroll-behavior" misc.scroll_behavior: K<crate::values::ScrollBehavior>;
    ScrollbarWidth "scrollbar-width" misc.scrollbar_width: K<crate::values::ScrollbarWidth>;
    ScrollbarGutter "scrollbar-gutter" misc.scrollbar_gutter: K<crate::values::ScrollbarGutter>;
    OverscrollBehaviorX "overscroll-behavior-x" misc.overscroll_x: K<OverscrollBehavior>;
    OverscrollBehaviorY "overscroll-behavior-y" misc.overscroll_y: K<OverscrollBehavior>;
    ScrollMarginTop "scroll-margin-top" misc.scroll_margin.top: Len;
    ScrollMarginRight "scroll-margin-right" misc.scroll_margin.right: Len;
    ScrollMarginBottom "scroll-margin-bottom" misc.scroll_margin.bottom: Len;
    ScrollMarginLeft "scroll-margin-left" misc.scroll_margin.left: Len;
    ScrollPaddingTop "scroll-padding-top" misc.scroll_padding.top: Lpa;
    ScrollPaddingRight "scroll-padding-right" misc.scroll_padding.right: Lpa;
    ScrollPaddingBottom "scroll-padding-bottom" misc.scroll_padding.bottom: Lpa;
    ScrollPaddingLeft "scroll-padding-left" misc.scroll_padding.left: Lpa;
    ScrollSnapType "scroll-snap-type" misc.scroll_snap_type: K<crate::values::ScrollSnapType>;
    ScrollSnapAlign "scroll-snap-align" misc.scroll_snap_align: SnapAlign;
    ScrollSnapStop "scroll-snap-stop" misc.scroll_snap_stop: K<crate::values::ScrollSnapStop>;
    ColumnCount "column-count" misc.column_count: AutoOr<PositiveInt>;
    ColumnWidth "column-width" misc.column_width: AutoOr<PosLen>;
    ColumnFill "column-fill" misc.column_fill: K<crate::values::ColumnFill>;
    ColumnSpan "column-span" misc.column_span: K<crate::values::ColumnSpan>;
    ColumnRuleWidth "column-rule-width" misc.column_rule_width: LineWidth;
    ColumnRuleStyle "column-rule-style" misc.column_rule_style: K<BorderStyle>;
    ColumnRuleColor "column-rule-color" misc.column_rule_color: K<crate::color::Color>;
    StopColor "stop-color" misc.stop_color: K<crate::color::Color>;
    StopOpacity "stop-opacity" misc.stop_opacity: Alpha;
    FloodColor "flood-color" misc.flood_color: K<crate::color::Color>;
    FloodOpacity "flood-opacity" misc.flood_opacity: Alpha;
    VectorEffect "vector-effect" misc.vector_effect: K<crate::values::VectorEffect>;

    TransitionProperty "transition-property" animation.transition_property: List<K<crate::values::TransitionProperty>>;
    TransitionDuration "transition-duration" animation.transition_duration: List<Seconds>;
    TransitionDelay "transition-delay" animation.transition_delay: List<Seconds>;
    TransitionTimingFunction "transition-timing-function" animation.transition_timing: List<K<TimingFunction>>;
    TransitionBehavior "transition-behavior" animation.transition_behavior: List<K<crate::values::TransitionBehavior>>;
    AnimationName "animation-name" animation.names: List<crate::grammar::AnimationName>;
    AnimationDuration "animation-duration" animation.durations: List<Seconds>;
    AnimationDelay "animation-delay" animation.delays: List<Seconds>;
    AnimationTimingFunction "animation-timing-function" animation.timings: List<K<TimingFunction>>;
    AnimationIterationCount "animation-iteration-count" animation.iteration_counts: List<Iterations>;
    AnimationDirection "animation-direction" animation.directions: List<K<crate::values::AnimationDirection>>;
    AnimationFillMode "animation-fill-mode" animation.fill_modes: List<K<crate::values::AnimationFillMode>>;
    AnimationPlayState "animation-play-state" animation.play_states: List<K<crate::values::AnimationPlayState>>;
    AnimationComposition "animation-composition" animation.compositions: List<K<crate::values::AnimationComposition>>;
}

/// `visibility` interpolates by being visible whenever either side is.
pub struct VisibilityProp;
impl Grammar for VisibilityProp {
    type T = Visibility;
    fn parse(p: &mut Parser, cx: &Cx) -> Res<Visibility> {
        K::<Visibility>::parse(p, cx)
    }
    fn write(v: &Visibility, out: &mut String) {
        K::<Visibility>::write(v, out);
    }
    fn combine(a: &Visibility, b: &Visibility, t: Mix) -> Option<Visibility> {
        let Mix::At(t) = t else { return None };
        let either = *a == Visibility::Visible || *b == Visibility::Visible;
        either.then_some(if t <= 0.0 {
            *a
        } else if t >= 1.0 {
            *b
        } else {
            Visibility::Visible
        })
    }
}

pub const LONGHAND_COUNT: usize = LonghandId::ALL.len();

impl LonghandId {
    pub fn inherited(self) -> bool {
        matches!(self.group(), "font" | "text" | "inherited" | "svg")
    }
    /// Whether `transition: all` covers it. Animation control properties never transition.
    pub fn animatable(self) -> bool {
        self.group() != "animation"
    }
}

impl Value {
    pub fn to_css(&self) -> String {
        let mut s = String::new();
        self.write(&mut s);
        s
    }

    /// Replace a plain `currentcolor` so that it can be interpolated.
    pub(crate) fn resolve_current(self, current: Color) -> Self {
        let fix = |c: Color| if c == Color::CurrentColor { current } else { c };
        let shadows = |list: Rc<[Shadow]>| -> Rc<[Shadow]> {
            if list.iter().all(|s| s.color != Color::CurrentColor) {
                list
            } else {
                list.iter().map(|s| Shadow { color: fix(s.color), ..*s }).collect()
            }
        };
        macro_rules! colors {
            ($($id:ident)*) => { match self {
                $(Value::$id(c) => Value::$id(fix(c)),)*
                Value::AccentColor(c) => Value::AccentColor(c.map(fix)),
                Value::CaretColor(c) => Value::CaretColor(c.map(fix)),
                Value::Fill(Paint::Color(c)) => Value::Fill(Paint::Color(fix(c))),
                Value::Stroke(Paint::Color(c)) => Value::Stroke(Paint::Color(fix(c))),
                Value::BoxShadow(s) => Value::BoxShadow(shadows(s)),
                Value::TextShadow(s) => Value::TextShadow(shadows(s)),
                v => v,
            } };
        }
        colors!(BackgroundColor BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor OutlineColor TextDecorationColor
            ColumnRuleColor WebkitTextFillColor WebkitTextStrokeColor StopColor FloodColor)
    }
}

// ---------------------------------------------------------------------------------------------
// Logical properties

/// Flow-relative longhands. They map to a physical longhand once direction and writing mode
/// are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LogicalId(u8);

/// Name and the physical longhand for each of the four sides (or two axes, or four corners).
struct LogicalGroup {
    names: [&'static str; 4],
    /// Sides: top, right, bottom, left. Axes: horizontal, vertical. Corners: clockwise from top left.
    physical: [LonghandId; 4],
    kind: LogicalKind,
}

#[derive(Clone, Copy, PartialEq)]
enum LogicalKind {
    /// Names are block-start, inline-end, block-end, inline-start.
    Sides,
    /// Names are inline, block.
    Axes,
    /// Names are start-start, start-end, end-end, end-start.
    Corners,
}

macro_rules! sides {
    ($pre:literal, $post:literal, $a:ident $b:ident $c:ident $d:ident) => {
        LogicalGroup {
            names: [
                concat!($pre, "block-start", $post),
                concat!($pre, "inline-end", $post),
                concat!($pre, "block-end", $post),
                concat!($pre, "inline-start", $post),
            ],
            physical: [LonghandId::$a, LonghandId::$b, LonghandId::$c, LonghandId::$d],
            kind: LogicalKind::Sides,
        }
    };
}
macro_rules! axes {
    ($inline:literal, $block:literal, $x:ident $y:ident) => {
        LogicalGroup {
            names: [$inline, $block, "", ""],
            physical: [LonghandId::$x, LonghandId::$y, LonghandId::$x, LonghandId::$y],
            kind: LogicalKind::Axes,
        }
    };
}

const LOGICAL: &[LogicalGroup] = &[
    sides!("margin-", "", MarginTop MarginRight MarginBottom MarginLeft),
    sides!("padding-", "", PaddingTop PaddingRight PaddingBottom PaddingLeft),
    sides!("inset-", "", Top Right Bottom Left),
    sides!("border-", "-width", BorderTopWidth BorderRightWidth BorderBottomWidth BorderLeftWidth),
    sides!("border-", "-style", BorderTopStyle BorderRightStyle BorderBottomStyle BorderLeftStyle),
    sides!("border-", "-color", BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor),
    sides!("scroll-margin-", "", ScrollMarginTop ScrollMarginRight ScrollMarginBottom ScrollMarginLeft),
    sides!("scroll-padding-", "", ScrollPaddingTop ScrollPaddingRight ScrollPaddingBottom ScrollPaddingLeft),
    axes!("inline-size", "block-size", Width Height),
    axes!("min-inline-size", "min-block-size", MinWidth MinHeight),
    axes!("max-inline-size", "max-block-size", MaxWidth MaxHeight),
    axes!("contain-intrinsic-inline-size", "contain-intrinsic-block-size", ContainIntrinsicWidth ContainIntrinsicHeight),
    axes!("overflow-inline", "overflow-block", OverflowX OverflowY),
    axes!("overscroll-behavior-inline", "overscroll-behavior-block", OverscrollBehaviorX OverscrollBehaviorY),
    LogicalGroup {
        names: ["border-start-start-radius", "border-start-end-radius", "border-end-end-radius", "border-end-start-radius"],
        physical: [
            LonghandId::BorderTopLeftRadius,
            LonghandId::BorderTopRightRadius,
            LonghandId::BorderBottomRightRadius,
            LonghandId::BorderBottomLeftRadius,
        ],
        kind: LogicalKind::Corners,
    },
];

impl LogicalId {
    pub const COUNT: usize = LOGICAL.len() * 4;

    pub fn index(self) -> usize {
        self.0 as usize
    }
    pub fn name(self) -> &'static str {
        LOGICAL[self.0 as usize / 4].names[self.0 as usize % 4]
    }
    /// The physical property for a horizontal left-to-right box; same grammar as any other.
    pub fn prototype(self) -> LonghandId {
        self.resolve(WritingMode::HorizontalTb, Direction::Ltr)
    }
    pub fn resolve(self, mode: WritingMode, direction: Direction) -> LonghandId {
        let group = &LOGICAL[self.0 as usize / 4];
        let i = self.0 as usize % 4;
        let rtl = direction == Direction::Rtl;
        // Physical side (clockwise from top) for each logical side.
        let (block_start, inline_start) = match mode {
            WritingMode::HorizontalTb => (0, if rtl { 1 } else { 3 }),
            WritingMode::VerticalRl | WritingMode::SidewaysRl => (1, if rtl { 2 } else { 0 }),
            WritingMode::VerticalLr => (3, if rtl { 2 } else { 0 }),
            WritingMode::SidewaysLr => (3, if rtl { 0 } else { 2 }),
        };
        let side = |i: usize| match i {
            0 => block_start,
            1 => (inline_start + 2) % 4,
            2 => (block_start + 2) % 4,
            _ => inline_start,
        };
        let vertical = mode != WritingMode::HorizontalTb;
        group.physical[match group.kind {
            LogicalKind::Sides => side(i),
            LogicalKind::Axes => i ^ vertical as usize,
            LogicalKind::Corners => {
                let block = if i < 2 { side(0) } else { side(2) };
                let inline = if i == 0 || i == 3 { side(3) } else { side(1) };
                match (block.min(inline), block.max(inline)) {
                    (0, 3) => 0,
                    (0, _) => 1,
                    (1, _) => 2,
                    _ => 3,
                }
            }
        }]
    }
}

// ---------------------------------------------------------------------------------------------
// Names

/// Any property name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PropertyId {
    Longhand(LonghandId),
    Logical(LogicalId),
    Shorthand(crate::shorthand::ShorthandId),
}

impl PropertyId {
    /// Look up a CSS property name, case-insensitively. Known `-webkit-` prefixes and legacy
    /// aliases resolve to the modern property. Custom properties are not included.
    pub fn from_name(name: &str) -> Option<Self> {
        static TABLE: OnceLock<FxHashMap<&'static str, PropertyId>> = OnceLock::new();
        let table = TABLE.get_or_init(|| {
            let mut t = FxHashMap::default();
            t.extend(LonghandId::ALL.iter().map(|id| (id.name(), Self::Longhand(*id))));
            t.extend((0..LogicalId::COUNT).map(|i| LogicalId(i as u8)).filter(|l| !l.name().is_empty()).map(|l| (l.name(), Self::Logical(l))));
            t.extend(crate::shorthand::ShorthandId::ALL.iter().map(|s| (s.name(), Self::Shorthand(*s))));
            for (alias, name) in ALIASES {
                t.insert(alias, t[name]);
            }
            t
        });
        let mut buf = [0u8; 40];
        let lower = buf.get_mut(..name.len())?;
        lower.copy_from_slice(name.as_bytes());
        lower.make_ascii_lowercase();
        let lower = std::str::from_utf8(lower).ok()?;
        table.get(lower).or_else(|| table.get(lower.strip_prefix("-webkit-")?)).copied()
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Longhand(l) => l.name(),
            Self::Logical(l) => l.name(),
            Self::Shorthand(s) => s.name(),
        }
    }
}

const ALIASES: &[(&str, &str)] = &[
    ("word-wrap", "overflow-wrap"),
    ("grid-gap", "gap"),
    ("grid-row-gap", "row-gap"),
    ("grid-column-gap", "column-gap"),
    ("line-clamp", "-webkit-line-clamp"),
    ("app-region", "-webkit-app-region"),
    ("font-smoothing", "-webkit-font-smoothing"),
    ("font-width", "font-stretch"),
    ("page-break-before", "break-before"),
    ("page-break-after", "break-after"),
    ("page-break-inside", "break-inside"),
    ("-webkit-margin-start", "margin-inline-start"),
    ("-webkit-margin-end", "margin-inline-end"),
    ("-webkit-margin-before", "margin-block-start"),
    ("-webkit-margin-after", "margin-block-end"),
    ("-webkit-padding-start", "padding-inline-start"),
    ("-webkit-padding-end", "padding-inline-end"),
];

/// `backgroundColor` to `background-color`, `WebkitTransform` / `webkitTransform` to
/// `-webkit-transform`, `cssFloat` to `float`. Dashed names pass through.
pub fn css_name(js_name: &str) -> String {
    if js_name == "cssFloat" {
        return "float".into();
    }
    if js_name.contains('-') {
        return js_name.to_owned();
    }
    let mut out = String::with_capacity(js_name.len() + 4);
    if js_name.starts_with("webkit") {
        out.push('-');
    }
    for c in js_name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// `background-color` to `backgroundColor`, `-webkit-transform` to `WebkitTransform`.
pub fn js_name(css_name: &str) -> String {
    if css_name == "float" {
        return "cssFloat".into();
    }
    let mut out = String::with_capacity(css_name.len());
    let mut upper = false;
    for c in css_name.chars() {
        if c == '-' {
            upper = true;
        } else {
            out.push(if upper { c.to_ascii_uppercase() } else { c });
            upper = false;
        }
    }
    out
}

/// All supported property names, longhands first (for enumerating `CSSStyleDeclaration`).
pub fn property_names() -> impl Iterator<Item = &'static str> {
    let logical = (0..LogicalId::COUNT).map(|i| LogicalId(i as u8).name()).filter(|n| !n.is_empty());
    LonghandId::ALL.iter().map(|l| l.name()).chain(logical).chain(crate::shorthand::ShorthandId::ALL.iter().map(|s| s.name()))
}

impl Value {
    /// Move a value to another property of the same family. Logical properties are parsed as
    /// their left-to-right counterpart and land elsewhere in other writing modes.
    pub(crate) fn retag(self, id: LonghandId) -> Self {
        macro_rules! families {
            ($([$a:ident $b:ident $c:ident $d:ident])* ; $([$x:ident $y:ident])*) => { match self {
                $(Value::$a(v) | Value::$b(v) | Value::$c(v) | Value::$d(v) => match id {
                    LonghandId::$a => Value::$a(v),
                    LonghandId::$b => Value::$b(v),
                    LonghandId::$c => Value::$c(v),
                    _ => Value::$d(v),
                },)*
                $(Value::$x(v) | Value::$y(v) => if id == LonghandId::$x { Value::$x(v) } else { Value::$y(v) },)*
                v => v,
            } };
        }
        families! {
            [MarginTop MarginRight MarginBottom MarginLeft]
            [PaddingTop PaddingRight PaddingBottom PaddingLeft]
            [Top Right Bottom Left]
            [BorderTopWidth BorderRightWidth BorderBottomWidth BorderLeftWidth]
            [BorderTopStyle BorderRightStyle BorderBottomStyle BorderLeftStyle]
            [BorderTopColor BorderRightColor BorderBottomColor BorderLeftColor]
            [ScrollMarginTop ScrollMarginRight ScrollMarginBottom ScrollMarginLeft]
            [ScrollPaddingTop ScrollPaddingRight ScrollPaddingBottom ScrollPaddingLeft]
            [BorderTopLeftRadius BorderTopRightRadius BorderBottomRightRadius BorderBottomLeftRadius]
            ;
            [Width Height] [MinWidth MinHeight] [MaxWidth MaxHeight]
            [OverflowX OverflowY] [OverscrollBehaviorX OverscrollBehaviorY]
        }
    }
}
