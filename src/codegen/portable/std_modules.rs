//! Module functions of std (`math::sqrt`, `strings::trim`, `fs::read_to_string`, `time::now_millis`) on the Go and
//! JS/TS backends. Two declarations decide each call; no name of a function is written here:
//!
//! - the signature is the top-level `fn` that `std/<module>.wj` declares, parsed with the Windjammer parser;
//! - the function is portable when both portable runtimes define its shim (`js_symbol` in `std/runtime/js/wj_std.mjs`,
//!   `go_symbol` in `std/runtime/go/wj_std.go`). A declared function without a shim is Rust-only and the call is
//!   refused, like a call into a module this file does not embed (see std/README.md for the portability tiers).
//!
//! The emitters print the call with the same `js_symbol` / `go_symbol`, so the shim a call names is the shim that
//! made it portable.

use super::alias::Aliases;
use super::ty::{from_ast, Ty};
use crate::parser::ast::core::Item;
use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq)]
pub struct StdSig {
    pub params: Vec<Ty>,
    pub ret: Ty,
}

/// The declaration files of the std modules that have portable shims, embedded so the lowering reads the same text
/// on every machine.
const MODULES: &[(&str, &str)] = &[
    ("fs", include_str!("../../../std/fs.wj")),
    ("math", include_str!("../../../std/math.wj")),
    ("strings", include_str!("../../../std/strings.wj")),
    ("time", include_str!("../../../std/time.wj")),
];

const JS_SHIMS: &str = include_str!("../../../std/runtime/js/wj_std.mjs");
const GO_SHIMS: &str = include_str!("../../../std/runtime/go/wj_std.go");

/// The JavaScript name of the shim for `module::name`.
pub fn js_symbol(module: &str, name: &str) -> String {
    format!("$std_{module}_{name}")
}

/// The Go name of the shim for `module::name`.
pub fn go_symbol(module: &str, name: &str) -> String {
    format!("wjstd_{module}_{name}")
}

fn js_defines(symbol: &str) -> bool {
    JS_SHIMS.contains(&format!("export const {symbol} =")) || JS_SHIMS.contains(&format!("export function {symbol}("))
}

fn go_defines(symbol: &str) -> bool {
    GO_SHIMS.contains(&format!("func {symbol}("))
}

/// The portable module functions of one compilation, held on its `ItemEnv`. Each module's table is parsed on the
/// first call into that module, so a program that calls no module function never parses a declaration file.
#[derive(Debug, Default)]
pub struct StdModules {
    tables: [OnceLock<BTreeMap<String, StdSig>>; MODULES.len()],
}

impl StdModules {
    fn table(&self, index: usize) -> &BTreeMap<String, StdSig> {
        self.tables[index].get_or_init(|| parse_module(index))
    }

    /// The declared signature of the portable module function `module::name`, or `None` when the module has no
    /// portable shims or the function is not declared and shimmed.
    pub fn lookup(&self, module: &str, name: &str) -> Option<StdSig> {
        let index = MODULES.iter().position(|(m, _)| *m == module)?;
        self.table(index).get(name).cloned()
    }

    /// Every portable module function, in module and name order.
    pub fn all(&self) -> Vec<(&'static str, String, StdSig)> {
        let mut out = Vec::new();
        for (index, (module, _)) in MODULES.iter().enumerate() {
            for (name, sig) in self.table(index) {
                out.push((*module, name.clone(), sig.clone()));
            }
        }
        out
    }
}

/// The portable functions of one module: declared in its `std/<module>.wj` and defined by both shims.
fn parse_module(index: usize) -> BTreeMap<String, StdSig> {
    let (module, source) = MODULES[index];
    let tokens = crate::lexer::Lexer::new(source).tokenize_with_locations();
    let program = crate::parser_impl::Parser::new(tokens)
        .parse()
        .unwrap_or_else(|e| panic!("std/{module}.wj parses: {e}"));
    let aliases = Aliases::default();
    let mut table = BTreeMap::new();
    for item in &program.items {
        let Item::Function { decl, .. } = item else { continue };
        if !js_defines(&js_symbol(module, &decl.name)) || !go_defines(&go_symbol(module, &decl.name)) {
            continue;
        }
        let generics: Vec<String> = decl.type_params.iter().map(|p| p.name.clone()).collect();
        let params = decl.parameters.iter().map(|p| from_ast(&p.type_, &generics, &aliases)).collect();
        let ret = decl.return_type.as_ref().map_or(Ty::Unit, |t| from_ast(t, &generics, &aliases));
        table.insert(decl.name.clone(), StdSig { params, ret });
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codegen::portable::ty::IntKind;

    fn lookup(module: &str, name: &str) -> Option<StdSig> {
        StdModules::default().lookup(module, name)
    }

    #[test]
    fn signatures_come_from_the_declarations() {
        assert_eq!(lookup("math", "sqrt"), Some(StdSig { params: vec![Ty::F64], ret: Ty::F64 }));
        assert_eq!(lookup("strings", "byte_at"), Some(StdSig { params: vec![Ty::Str, Ty::Int(IntKind::Usize)], ret: Ty::Int(IntKind::U8) }));
        assert_eq!(lookup("time", "sleep_millis"), Some(StdSig { params: vec![Ty::Int(IntKind::U64)], ret: Ty::Unit }));
        assert_eq!(lookup("fs", "write").map(|s| s.ret), Some(Ty::Result(Box::new(Ty::Unit), Box::new(Ty::Str))));
    }

    #[test]
    fn declared_without_a_shim_or_unknown_is_not_portable() {
        // `math::sinh` is declared in std/math.wj; neither runtime shims it.
        assert!(lookup("math", "sinh").is_none());
        assert!(lookup("http", "get").is_none());
        assert!(lookup("math", "no_such_fn").is_none());
    }

    /// Both runtimes shim the same declared functions: a one-sided shim would make portability depend on the target.
    #[test]
    fn both_runtimes_shim_the_same_declared_functions() {
        let mut portable = 0;
        for (module, source) in MODULES {
            let tokens = crate::lexer::Lexer::new(source).tokenize_with_locations();
            let program = crate::parser_impl::Parser::new(tokens).parse().expect("std module parses");
            for item in &program.items {
                let Item::Function { decl, .. } = item else { continue };
                let (js, go) = (js_defines(&js_symbol(module, &decl.name)), go_defines(&go_symbol(module, &decl.name)));
                assert_eq!(js, go, "{module}::{}: JS shim {js}, Go shim {go}", decl.name);
                portable += usize::from(js);
            }
        }
        assert_eq!(portable, StdModules::default().all().len());
        assert!(portable >= 60, "portable module functions unexpectedly few: {portable}");
    }
}
