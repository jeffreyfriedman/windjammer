#![cfg(any(
    not(any(
        feature = "parser_tests",
        feature = "analyzer_tests",
        feature = "codegen_tests",
        feature = "interpreter_tests",
        feature = "conformance_tests",
        feature = "integration_tests",
    )),
    feature = "parser_tests",
))]

//! The explicit parameter marker `edit` in the parser (`src/parser/edit_marker.rs`): where it is the marker and where
//! `edit` stays an ordinary identifier.

use windjammer::lexer::Lexer;
use windjammer::parser::edit_marker::is_edit_parameter;
use windjammer::parser::{
    Expression, FunctionDecl, Item, Parser, Program, Statement, Type, UnaryOp,
};

fn parse(src: &str) -> Result<(Program<'static>, Vec<(usize, usize)>), String> {
    let mut p = Parser::new_with_source(
        Lexer::new(src).tokenize_with_locations(),
        "t.wj".into(),
        src.into(),
    );
    let prog = p.parse()?;
    let markers = p.edit_markers().to_vec();
    Ok((prog, markers))
}

fn function<'a>(prog: &'a Program<'static>, name: &str) -> &'a FunctionDecl<'static> {
    prog.items
        .iter()
        .find_map(|i| match i {
            Item::Function { decl, .. } if decl.name == name => Some(decl),
            _ => None,
        })
        .expect("function")
}

/// The first call's arguments in `main`'s first statement.
fn first_call_args(prog: &Program<'static>) -> Vec<(Option<String>, &'static Expression<'static>)> {
    let main = function(prog, "main");
    let e = match main.body[0] {
        Statement::Expression { expr, .. } => *expr,
        Statement::Let { value, .. } => *value,
        other => panic!("unexpected {other:?}"),
    };
    match e {
        Expression::Call { arguments, .. } | Expression::MethodCall { arguments, .. } => {
            arguments.clone()
        }
        other => panic!("not a call: {other:?}"),
    }
}

fn is_marked(e: &Expression<'_>) -> bool {
    matches!(
        e,
        Expression::Unary {
            op: UnaryOp::MutRef,
            ..
        }
    )
}

#[test]
fn marked_parameter_is_lent_on_its_plain_type() {
    let (prog, _) = parse("fn bump(edit n: int, step: int) { n += step }").unwrap();
    let f = function(&prog, "bump");
    assert!(is_edit_parameter(&f.parameters[0]));
    assert_eq!(f.parameters[0].name, "n");
    assert_eq!(f.parameters[0].type_, Type::Int);
    assert!(!is_edit_parameter(&f.parameters[1]));
}

#[test]
fn a_parameter_named_edit_is_a_name() {
    let (prog, _) = parse("fn f(edit: int) -> int { edit + 1 }").unwrap();
    let f = function(&prog, "f");
    assert_eq!(f.parameters[0].name, "edit");
    assert!(!is_edit_parameter(&f.parameters[0]));
}

#[test]
fn marked_generic_and_method_parameters() {
    let (prog, _) = parse("struct S { n: int }\nimpl S { fn add(self, edit out: Vec<int>) { out.push(self.n) } }\nfn set<T>(edit a: T, b: T) { a = b }").unwrap();
    let set = function(&prog, "set");
    assert!(is_edit_parameter(&set.parameters[0]));
    let Some(Item::Impl { block, .. }) = prog.items.iter().find(|i| matches!(i, Item::Impl { .. }))
    else {
        panic!()
    };
    let add = &block.functions[0];
    assert_eq!(add.parameters[0].name, "self");
    assert!(is_edit_parameter(&add.parameters[1]));
}

#[test]
fn marker_forms_that_are_errors() {
    for src in [
        "fn f(edit mut x: int) {}",
        "struct S {}\nimpl S { fn f(edit self) {} }",
        "fn f(edit (a, b): (int, int)) {}",
    ] {
        assert!(parse(src).is_err(), "{src} should not parse");
    }
}

#[test]
fn marked_arguments() {
    let (prog, markers) = parse("fn main() { f(edit a, b, edit self.n, x: edit c.items[2]) }\nfn f(edit a: int, b: int, edit c: int, edit x: int) {}").unwrap();
    let args = first_call_args(&prog);
    let marked: Vec<bool> = args.iter().map(|(_, e)| is_marked(e)).collect();
    assert_eq!(marked, vec![true, false, true, true]);
    assert_eq!(markers.len(), 3);
    assert_eq!(markers[0], (1, 15));
}

#[test]
fn edit_stays_an_identifier_elsewhere() {
    // a call of a function named `edit`, index, binary, postfix, bare, labeled
    for src in [
        "fn main() { f(edit(a)) }",
        "fn main() { f(edit (a)) }",
        "fn main() { f(edit[i]) }",
        "fn main() { f(edit - a) }",
        "fn main() { f(edit.len()) }",
        "fn main() { f(edit) }",
        "fn main() { f(edit: 5) }\nfn f(edit: int) {}",
        "fn main() { f(edit as int) }",
    ] {
        let (prog, markers) = parse(src).unwrap_or_else(|e| panic!("{src}: {e}"));
        assert!(markers.is_empty(), "{src}");
        let args = first_call_args(&prog);
        assert!(!is_marked(args[0].1), "{src}");
    }
    let (_, markers) =
        parse("fn main() { let edit = 3\n let s = S { edit: edit }\n s.edit }").unwrap();
    assert!(markers.is_empty());
}

#[test]
fn marker_then_a_variable_named_edit_and_label_plus_marker() {
    let (prog, markers) =
        parse("fn main() { f(edit edit, edit: edit a) }\nfn f(edit a: int, edit edit: int) {}")
            .unwrap();
    let args = first_call_args(&prog);
    assert!(is_marked(args[0].1) && is_marked(args[1].1));
    assert_eq!(markers.len(), 2);
}

#[test]
fn marker_and_place_on_separate_lines_is_not_a_marker() {
    assert!(parse("fn main() { f(edit\n a) }").is_err());
}

#[test]
fn marked_argument_in_a_method_call_and_interpolation() {
    let (prog, markers) = parse("fn main() { q.mix(edit v, 2) }").unwrap();
    assert!(is_marked(first_call_args(&prog)[0].1));
    assert_eq!(markers.len(), 1);
    let (_, markers) = parse("fn main() { println(\"${f(edit a)}\") }").unwrap();
    assert_eq!(markers.len(), 1);
}

#[test]
fn a_non_place_still_parses_for_check_to_refuse() {
    let (prog, _) = parse("fn main() { f(edit a + 1) }").unwrap();
    let args = first_call_args(&prog);
    let Expression::Unary { operand, .. } = args[0].1 else {
        panic!()
    };
    assert!(matches!(operand, Expression::Binary { .. }));
}
