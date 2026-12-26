//! Stylesheets and declaration blocks (CSSOM structures).

/// An ordered list of property declarations.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeclarationBlock {}

impl DeclarationBlock {
    pub fn parse(_css: &str) -> Self {
        Self::default()
    }
    pub fn css_text(&self) -> String {
        String::new()
    }
}
