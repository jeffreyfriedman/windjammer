//! An enum the user declares `@derive(Copy)` is a Copy type to the rest of codegen, like a struct is.

use crate::analyzer::Analyzer;
use crate::codegen::rust::CodeGenerator;
use crate::lexer::Lexer;
use crate::parser::Parser;
use crate::CompilationTarget;

/// `Far` is declared in another module, so the enum's own variant check cannot see that it is Copy; the user's
/// `@derive(Copy)` still makes the enum Copy, and codegen must know it.
const SOURCE: &str = r#"
@derive(Clone, Copy)
enum Shape {
    Dot(Far),
    Nothing,
}

fn main() {
    println("ok")
}
"#;

#[test]
fn an_explicit_enum_copy_derive_is_registered_as_a_copy_type() {
    let mut lexer = Lexer::new(SOURCE);
    let tokens = lexer.tokenize_with_locations();
    let parser = Box::leak(Box::new(Parser::new(tokens)));
    let program = Box::leak(Box::new(parser.parse().expect("parse")));
    let mut analyzer = Analyzer::new();
    let (analyzed, registry, _) = analyzer.analyze_program(program).expect("analyze");
    let mut codegen = CodeGenerator::new_for_module(registry, CompilationTarget::Rust);
    let generated = codegen.generate_program(program, &analyzed);
    assert!(generated.contains("Copy"), "the derive is emitted:\n{generated}");
    assert!(codegen.copy_types_registry.contains("Shape"), "Shape is a Copy type");
    assert!(codegen.explicit_copy_types_registry.contains("Shape"), "its Copy was asked for by the user");
}
