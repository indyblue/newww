//! TypeScript and JSX to JavaScript, with `oxc`. Types are dropped, not checked.

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_diagnostics::Diagnostics;
use oxc_parser::Parser;
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use oxc_transformer::{TransformOptions, Transformer};
use std::path::Path;

/// Translates a file; its name tells the language. JSX becomes calls of `react/jsx-runtime`, or
/// that of the package in `@jsxImportSource` or `tsconfig.json`.
pub fn transpile(path: &str, source: &str) -> Result<String, String> {
    let file = Path::new(path);
    let ty = SourceType::from_path(file).map_err(|e| e.to_string())?;
    let arena = Allocator::default();
    let parsed = Parser::new(&arena, source, ty).parse();
    let fail = |all: Diagnostics| -> String {
        let list: Vec<_> = all.into_iter().map(|e| format!("{:?}", e.with_source_code(source.to_owned()))).collect();
        format!("{path}: {}", list.join("\n"))
    };
    if parsed.diagnostics.has_errors() {
        return Err(fail(parsed.diagnostics));
    }
    let mut program = parsed.program;
    let scoping = SemanticBuilder::new().with_enum_eval(true).with_excess_capacity(2.0).build(&program).semantic.into_scoping();
    let mut options = TransformOptions::default();
    options.jsx.import_source = import_source(file);
    let done = Transformer::new(&arena, file, &options).build_with_scoping(scoping, &mut program);
    if done.diagnostics.has_errors() {
        return Err(fail(done.diagnostics));
    }
    Ok(Codegen::new().build(&program).code)
}

/// `jsxImportSource` of the closest `tsconfig.json`.
fn import_source(file: &Path) -> Option<String> {
    let text = file.ancestors().skip(1).find_map(|d| std::fs::read_to_string(d.join("tsconfig.json")).ok())?;
    let rest = &text[text.find("\"jsxImportSource\"")? + 17..];
    rest.split('"').nth(1).map(str::to_owned)
}
