//! Test functions that the program itself calls (`fn main() { test_adds() }`).
//!
//! `#[test]` keeps a function out of every build but the test build. That is right for a test nothing calls; a test that
//! ordinary code calls is also a plain function there, or the call names nothing.

use crate::codegen::rust::CodeGenerator;
use crate::parser::*;
use std::collections::HashSet;

impl<'ast> CodeGenerator<'ast> {
    /// Is `func` a test: `@test`, or named `test_*` in a `*_test.wj` file?
    fn is_test_function(&self, func: &FunctionDecl<'ast>) -> bool {
        let by_name = func.name.starts_with("test_") && self.current_wj_file.to_string_lossy().contains("_test.wj");
        by_name || func.decorators.iter().any(|d| d.is(DecoratorKind::Test) || d.is(DecoratorKind::PropertyTest))
    }

    /// Record the tests of `program` that a function which is not a test names.
    pub(in crate::codegen::rust) fn collect_called_tests(&mut self, program: &Program<'ast>) {
        let mut tests = HashSet::new();
        let mut callers: Vec<&[&Statement<'ast>]> = Vec::new();
        self.split_tests_from_callers(&program.items, &mut tests, &mut callers);
        tests.retain(|t| callers.iter().any(|body| crate::analyzer::task_structure::block_mentions(body, t)));
        self.called_tests = tests;
    }

    fn split_tests_from_callers<'p>(&self, items: &'p [Item<'ast>], tests: &mut HashSet<String>, callers: &mut Vec<&'p [&'ast Statement<'ast>]>) {
        for item in items {
            match item {
                Item::Function { decl, .. } if self.is_test_function(decl) => {
                    tests.insert(decl.name.clone());
                }
                Item::Function { decl, .. } => callers.push(&decl.body),
                Item::Impl { block, .. } => callers.extend(block.functions.iter().map(|f| f.body.as_slice())),
                Item::Trait { decl, .. } => callers.extend(decl.methods.iter().filter_map(|m| m.body.as_deref())),
                Item::Mod { items, .. } => self.split_tests_from_callers(items, tests, callers),
                _ => {}
            }
        }
    }

    /// The attribute that makes the test `name` a test.
    pub(in crate::codegen::rust) fn test_attribute(&self, name: &str) -> &'static str {
        if self.called_tests.contains(name) { "cfg_attr(test, test)" } else { "test" }
    }
}
