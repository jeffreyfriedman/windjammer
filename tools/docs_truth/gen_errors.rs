//! `docs/reference/errors.md`: WJ codes, catalog (E) codes and lint (W) codes, all from code registries.

use super::fragments;
use super::util::table;
use super::Ctx;
use windjammer::error_catalog::ErrorCatalog;
use windjammer::error_codes::get_registry;
use windjammer::linter::codes::LINT_CODES;

/// Every code the compiler can emit or document (used by the link checker too).
pub fn known_codes() -> Vec<String> {
    let mut v: Vec<String> = get_registry().all_codes().iter().map(|c| c.code.clone()).collect();
    v.extend(ErrorCatalog::new().errors.keys().cloned());
    v.extend(LINT_CODES.iter().map(|l| l.code.to_string()));
    // The diagnostics registry (`wj check` / `wj explain`): WJ#### front-end codes and its W#### lints.
    v.extend(windjammer::diagnostics::codes::all().map(|c| c.code.to_string()));
    v.sort();
    v.dedup();
    v
}

fn first_sentence(s: &str) -> String {
    let t = s.trim().lines().next().unwrap_or("");
    t.split(". ").next().unwrap_or(t).trim_end_matches('.').to_string()
}

/// `high_confidence` -> `HighConfidence`, the spelling the legacy table prints.
fn camel(s: &str) -> String {
    s.split('_')
        .map(|w| {
            let mut c = w.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        })
        .collect()
}

/// A new code is one `registry/diagnostics/` entry and needs no row in a legacy table. The page lists the legacy
/// rows, plus each registry code they lack that has a `code <CODE>` promise (`registry/promises/code-<code>.toml`),
/// sorted by code. `tests/promise_registry_test.rs` requires a promise for every code on this page, so the page and
/// the promises agree by construction. Listing every registry code waits on promises for the rest.
pub fn errors(ctx: &Ctx) -> String {
    let legacy = get_registry().all_codes();
    let promised = |code: &str| {
        let slug = fragments::slug(&format!("code {code}"));
        ctx.root.join("registry/promises").join(format!("{slug}.toml")).is_file()
    };
    let mut wj_rows: Vec<Vec<String>> = legacy
        .iter()
        .map(|c| vec![format!("`{}`", c.code), c.title.clone(), format!("{:?}", c.maturity), c.rust_codes.join(", "), first_sentence(&c.explanation)])
        .collect();
    wj_rows.extend(
        windjammer::diagnostics::codes::all()
            .filter(|c| c.code.starts_with("WJ") && !legacy.iter().any(|l| l.code == c.code) && promised(c.code))
            .map(|c| vec![format!("`{}`", c.code), c.title.to_string(), camel(c.maturity), c.rust_codes.join(", "), first_sentence(c.explanation)]),
    );
    wj_rows.sort();
    let cat = ErrorCatalog::new();
    let mut entries: Vec<_> = cat.errors.values().collect();
    entries.sort_by(|a, b| a.code.cmp(&b.code));
    let cat_rows: Vec<Vec<String>> = entries
        .iter()
        .map(|e| vec![format!("`{}`", e.code), e.title.clone(), e.category.clone(), e.severity.clone()])
        .collect();
    let mut lint_rows: Vec<Vec<String>> = LINT_CODES
        .iter()
        .map(|l| vec![format!("`{}`", l.code), l.name.to_string(), l.default_level.to_string(), l.summary.to_string()])
        .collect();
    let in_lint_table = |code: &str| LINT_CODES.iter().any(|l| l.code == code);
    lint_rows.extend(windjammer::diagnostics::codes::all().filter(|c| !c.code.starts_with("WJ") && !in_lint_table(c.code) && promised(c.code)).map(|c| {
        let level = format!("{:?}", c.severity).to_lowercase();
        vec![format!("`{}`", c.code), c.title.to_string(), level, first_sentence(c.explanation)]
    }));
    lint_rows.sort();
    format!(
        "# Error and lint codes\n\nGenerated from `registry/diagnostics/`, with the legacy tables `src/error_codes.rs`, `src/error_catalog.rs` and `src/linter/codes.rs`. Long-form text: `wj explain <CODE>`.\n\n## WJ codes\n\n{}\n## Error catalog (translated rustc and intrinsic codes)\n\n{}\n## Lint codes (W)\n\n{}",
        table(&["Code", "Title", "Maturity", "Rust codes", "Summary"], &wj_rows),
        table(&["Code", "Title", "Category", "Severity"], &cat_rows),
        table(&["Code", "Name", "Default level", "Summary"], &lint_rows)
    )
}

pub fn lint_range() -> String {
    format!("{}-{}", LINT_CODES.first().map(|l| l.code).unwrap_or("W0000"), LINT_CODES.last().map(|l| l.code).unwrap_or("W0000"))
}
