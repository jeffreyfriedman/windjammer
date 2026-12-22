//! Entry points the test suites use but no `wj` command calls (declared in docs/MODULE_MAP.toml `[library_api]`): the
//! literal-width text of one source and the type-key counter. The runner's test loops are in `runner/test_api.rs`.
//! The definitions live here so that the dead-capability gate exempts exactly these and nothing else in their modules.

use super::compiled_facts::{encode_widths, stored_literal_widths, WidthShare};
use super::engine::Interpreter;
use std::collections::HashMap;

/// The literal widths of `source` parsed as `file` with `renames`, as the store's text (`-`: no answer), through `share`
/// when given: the staleness gate compares a shared answer with a fresh one.
pub fn widths_text_of_source(
    share: Option<&WidthShare>,
    source: &str,
    file: &str,
    renames: &HashMap<String, String>,
) -> Option<String> {
    let program = super::loader::parse_source_renaming(source, file, renames).ok()?;
    let program: &'static crate::parser::Program<'static> = Box::leak(Box::new(program));
    let w = match share {
        Some(s) => s.get_or_compute(program, file),
        None => stored_literal_widths(program, file),
    };
    Some(encode_widths(w.as_ref()))
}

impl Interpreter {
    /// How many type keys this interpreter has worked out (the rest were remembered).
    pub fn type_key_builds(&self) -> u64 {
        self.type_key_memo.builds.get()
    }
}
