//! The `Css` trait: how a value type is parsed, written and interpolated.

/// Implemented by the `keywords!` macro; gives those enums a blanket `Css` impl.
pub trait KeywordEnum: Copy + PartialEq + 'static {
    fn name(self) -> &'static str;
    fn from_name(s: &str) -> Option<Self>;
}
