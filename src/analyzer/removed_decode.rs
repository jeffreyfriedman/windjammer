//! `String::from_utf8` and `String::from_utf8_lossy` were removed (ADR-0039): `encoding::utf8_decode` is the one
//! bytes-to-string decode. `wj check` reports a call with its span and the rewrite (check/std_calls.rs), and the
//! interpreter refuses what `wj check` rejects. A compiled build reads the AST without `wj check`, and rustc's std still
//! has both functions, so without this gate `wj build` and `wj run --compiled` would accept the removed spelling and run
//! it. Run by `wj build` and the compiled pipeline through `forbidden_rust_patterns`.

use super::task_structure::children;
use crate::parser::ast::core::{Expression, Statement};
use crate::parser::*;
use crate::stdlib_surface::removed_names;

/// Diagnostic code of a removed std name (the code `wj check` gives the same call).
pub const CODE: &str = "WJ0002";

const PREFIX: &str = "error[WJ0002]: cannot find function `from_utf8";

/// Whether `msg` is this gate's report (`wj check` reports the call itself, with a span and the rewrite).
pub fn is_its_report(msg: &str) -> bool {
    msg.starts_with(PREFIX)
}

/// `Err` naming the first call of a removed decode in `program` (none when the program declares its own `String`).
pub fn gate(program: &Program<'_>) -> Result<(), String> {
    if declares_string(&program.items) {
        return Ok(());
    }
    let mut found = None;
    walk_items(&program.items, &mut found);
    match found {
        Some((method, line, column)) => Err(render(method, line, column)),
        None => Ok(()),
    }
}

fn render(method: &str, line: usize, column: usize) -> String {
    let fix = if removed_names::string_decode(method) == Some(true) {
        "; `wj fix` rewrites this call"
    } else {
        "; invalid UTF-8 is an `Err` naming the first bad byte, so there is no lossy form"
    };
    format!("error[{CODE}]: cannot find function `{method}` in `String`: `String::{method}` was removed\n  --> line {line}:{column}\n  = help: the one bytes-to-string decode is `encoding::utf8_decode(bytes) -> Result<string, string>` (`use std::encoding`){fix}")
}

fn declares_string(items: &[Item<'_>]) -> bool {
    items.iter().any(|i| match i {
        Item::Struct { decl, .. } => decl.name == removed_names::STRING_DECODE_OWNER,
        Item::Enum { decl, .. } => decl.name == removed_names::STRING_DECODE_OWNER,
        Item::Mod { items, .. } => declares_string(items),
        _ => false,
    })
}

type Found = Option<(&'static str, usize, usize)>;

fn walk_items(items: &[Item<'_>], found: &mut Found) {
    for item in items {
        match item {
            Item::Function { decl, .. } => block(&decl.body, found),
            Item::Impl { block: b, .. } => b.functions.iter().for_each(|f| block(&f.body, found)),
            Item::Trait { decl, .. } => decl
                .methods
                .iter()
                .filter_map(|m| m.body.as_ref())
                .for_each(|b| block(b, found)),
            Item::Mod { items: inner, .. } => walk_items(inner, found),
            _ => {}
        }
        if found.is_some() {
            return;
        }
    }
}

fn block(b: &[&Statement<'_>], found: &mut Found) {
    for s in b {
        if found.is_some() {
            return;
        }
        stmt(s, found);
    }
}

/// The removed decode `e` calls, if any (`String::from_utf8(b)` or `String.from_utf8(b)`), with its line and column.
fn removed_call(e: &Expression<'_>) -> Option<(&'static str, usize, usize)> {
    let known = match e {
        Expression::Call {
            function: Expression::Identifier { name, .. },
            ..
        } => removed_names::removed_string_decode_call(name, None)?,
        Expression::MethodCall {
            object: Expression::Identifier { name, .. },
            method,
            ..
        } => removed_names::removed_string_decode_call(name, Some(method))?,
        _ => return None,
    };
    let (line, column) = e
        .location()
        .as_ref()
        .map(|l| (l.line, l.column))
        .unwrap_or((0, 0));
    Some((known, line, column))
}

fn expr(e: &Expression<'_>, found: &mut Found) {
    if found.is_some() {
        return;
    }
    if let Some(hit) = removed_call(e) {
        *found = Some(hit);
        return;
    }
    match e {
        Expression::Block { statements, .. } => block(statements, found),
        _ => children(e).into_iter().for_each(|c| expr(c, found)),
    }
}

fn stmt(s: &Statement<'_>, found: &mut Found) {
    match s {
        Statement::Let {
            value, else_block, ..
        } => {
            expr(value, found);
            if let Some(b) = else_block.as_deref() {
                block(b, found);
            }
        }
        Statement::Const { value, .. }
        | Statement::Static { value, .. }
        | Statement::Expression { expr: value, .. } => expr(value, found),
        Statement::Assignment { target, value, .. } => {
            expr(target, found);
            expr(value, found);
        }
        Statement::Return { value, .. } | Statement::Break { value, .. } => {
            if let Some(v) = value {
                expr(v, found);
            }
        }
        Statement::If {
            condition,
            then_block,
            else_block,
            ..
        } => {
            expr(condition, found);
            block(then_block, found);
            if let Some(b) = else_block.as_deref() {
                block(b, found);
            }
        }
        Statement::Match { value, arms, .. } => {
            expr(value, found);
            for a in arms {
                if let Some(g) = a.guard {
                    expr(g, found);
                }
                expr(a.body, found);
            }
        }
        Statement::For { iterable, body, .. } => {
            expr(iterable, found);
            block(body, found);
        }
        Statement::While {
            condition, body, ..
        } => {
            expr(condition, found);
            block(body, found);
        }
        Statement::Loop { body, .. } => block(body, found),
        Statement::Defer { statement, .. } => stmt(statement, found),
        Statement::Continue { .. } | Statement::Use { .. } => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate_of(src: &str) -> Result<(), String> {
        let tokens = crate::lexer::Lexer::new(src).tokenize_with_locations();
        let mut p = crate::parser::Parser::new(tokens);
        gate(&p.parse().expect("parses"))
    }

    #[test]
    fn removed_decodes_are_refused_in_every_spelling_and_position() {
        for src in [
            "fn main() {\n    let b: Vec<u8> = [104]\n    match String::from_utf8(b) {\n        Ok(s) => println(s),\n        Err(_) => println(\"bad\"),\n    }\n}\n",
            "fn main() {\n    let b: Vec<u8> = [104]\n    let t = String.from_utf8(b)\n}\n",
            "fn main() {\n    let b: Vec<u8> = [104]\n    println(String::from_utf8_lossy(b))\n}\n",
            "mod m {\n    pub fn f(b: Vec<u8>) -> bool {\n        if true {\n            return String::from_utf8(b).is_ok()\n        }\n        false\n    }\n}\nfn main() {\n}\n",
        ] {
            let e = gate_of(src).expect_err(src);
            assert!(is_its_report(&e) && e.contains("encoding::utf8_decode"), "{src}: {e}");
        }
    }

    #[test]
    fn the_one_decode_and_a_program_of_its_own_string_pass() {
        assert_eq!(gate_of("use std::encoding\nfn main() {\n    let b: Vec<u8> = [104]\n    let s = encoding.utf8_decode(b)\n    let t = String::from(\"x\")\n}\n"), Ok(()));
        assert_eq!(gate_of("struct String {\n    n: int,\n}\nimpl String {\n    fn from_utf8(n: int) -> String {\n        String { n: n }\n    }\n}\nfn main() {\n    let s = String::from_utf8(1)\n}\n"), Ok(()));
    }
}
