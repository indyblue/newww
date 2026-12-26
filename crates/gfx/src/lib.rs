//! Software 2D graphics: display lists, text, images and a canvas-style API. No DOM knowledge.

pub mod blur;
pub mod display;
pub mod font;
pub mod geom;
pub mod image;
pub mod paint;
pub mod pdf;
pub mod pixel;
pub mod raster;
pub mod render;
pub mod canvas;
pub mod svg;
pub mod svgfilter;
pub mod text;

pub use blur::Filter;
pub use canvas::{Canvas2d, CanvasState, PathData, TextAlign, TextBaseline, TextMetrics, path_contains};
pub use display::{Border, BorderStyle, ClipShape, Cmd, DisplayList, Layer, Shadow};
pub use font::{Font, FontContext, FontDesc, FontSet, FontStyle, Metrics, WebFont};
pub use geom::{Affine, Color, IRect, Point, RRect, Radii, Rect, pt};
pub use image::{Frames, Image};
pub use paint::{Brush, Extend, Gradient, GradientKind, Pattern, PatternSource, Stop};
pub use pdf::{PageBreaks, PdfOptions, to_pdf};
pub use pixel::BlendMode;
pub use raster::FillRule;
pub use render::{Canvas, render};
pub use text::{GlyphRun, PosGlyph, ShapedGlyph, ShapedRun, shape, shape_line};
pub use svg::{Svg, SvgNode, SvgPaint, SvgShape, SvgStyle};
pub use tiny_skia_path::{LineCap, LineJoin, Path, PathBuilder, PathSegment, Stroke, StrokeDash, Transform as PathTransform};
