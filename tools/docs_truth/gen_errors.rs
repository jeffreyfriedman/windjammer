//! `docs/reference/errors.md`: WJ codes, catalog (E) codes and lint (W) codes.

use super::fragments;
use super::util::table;
use super::Ctx;
use windjammer::error_catalog::ErrorCatalog;
use windjammer::diagnostics::codes::{self, CodeInfo};

/// Every code the compiler can emit or document (used by the link checker too).
pub fn known_codes() -> Vec<String> {
    // The diagnostics registry (`wj check` / `wj explain` / `wj docs`): every WJ#### code and its W#### lints.
    let mut v: Vec<String> = codes::all().map(|c| c.code.to_string()).collect();
    v.extend(ErrorCatalog::new().errors.keys().cloned());
    v.sort();
    v.dedup();
    v
}

fn first_sentence(s: &str) -> String {
    let t = s.trim().lines().next().unwrap_or("");
    t.split(". ").next().unwrap_or(t).trim_end_matches('.').to_string()
}

/// The lint (`W####`) entries of the diagnostics registry, in code order.
pub fn lints() -> impl Iterator<Item = &'static CodeInfo> {
    codes::all().filter(|c| !c.code.starts_with("WJ"))
}

/// The WJ and lint tables list each `registry/diagnostics/` code that has a `code <CODE>` promise
/// (`registry/promises/code-<code>.toml`), sorted by code.
/// `tests/promise_registry_test.rs` requires a promise for every code on this page, so the page and the promises agree
/// by construction. Listing every registry code waits on promises for the rest; `wj docs` and `wj explain` have them all.
pub fn errors(ctx: &Ctx) -> String {
    let promised = |code: &str| {
        let slug = fragments::slug(&format!("code {code}"));
        ctx.root.join("registry/promises").join(format!("{slug}.toml")).is_file()
    };
    let mut wj_rows: Vec<Vec<String>> = codes::all()
        .filter(|c| c.code.starts_with("WJ") && promised(c.code))
        .map(|c| vec![format!("`{}`", c.code), c.title.to_string(), c.maturity_name(), c.rust_codes.join(", "), first_sentence(c.explanation)])
        .collect();
    wj_rows.sort();
    let cat = ErrorCatalog::new();
    let mut entries: Vec<_> = cat.errors.values().collect();
    entries.sort_by(|a, b| a.code.cmp(&b.code));
    let cat_rows: Vec<Vec<String>> = entries
        .iter()
        .map(|e| vec![format!("`{}`", e.code), e.title.clone(), e.category.clone(), e.severity.clone()])
        .collect();
    let mut lint_rows: Vec<Vec<String>> = lints()
        .filter(|c| promised(c.code))
        .map(|c| vec![format!("`{}`", c.code), c.title.to_string(), format!("{:?}", c.severity).to_lowercase(), first_sentence(c.explanation)])
        .collect();
    lint_rows.sort();
    format!(
        "# Error and lint codes\n\nGenerated from `registry/diagnostics/` and `src/error_catalog.rs`. Long-form text: `wj explain <CODE>`.\n\n## WJ codes\n\n{}\n## Error catalog (translated rustc and intrinsic codes)\n\n{}\n## Lint codes (W)\n\n{}",
        table(&["Code", "Title", "Maturity", "Rust codes", "Summary"], &wj_rows),
        table(&["Code", "Title", "Category", "Severity"], &cat_rows),
        table(&["Code", "Title", "Default level", "Summary"], &lint_rows)
    )
}

pub fn lint_range() -> String {
    format!("{}-{}", lints().next().map_or("W0000", |l| l.code), lints().last().map_or("W0000", |l| l.code))
}
