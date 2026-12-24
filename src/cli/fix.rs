// wj fix - migrate deprecated surface syntax (ADR-0014 Phase 1)
//
// Rewrites `println!("a {}", x)` -> `println("a ${x}")`, `vec![..]` -> `[..]`,
// `eprintln!` -> `stderr.println`, `dbg!` -> `debug`, `format!` -> interpolated strings,
// `assert!`/`assert_eq!`/`panic!`/`todo!`/`unreachable!` -> plain calls, and (ADR-0018) `Option<T>` -> `T?`,
// `x.unwrap_or(d)` -> `x ?? d`.
// Idempotent; a rewritten file is only written when it still parses.

use anyhow::{bail, Result};
use std::fs;
use std::path::{Path, PathBuf};

use crate::intrinsics::surface_fix;

#[derive(Debug, Default)]
pub struct FixSummary {
    pub files_scanned: usize,
    pub files_changed: usize,
    pub rewrites: usize,
    pub skipped: usize,
}

fn parses(path: &str, source: &str) -> bool {
    // The lexer panics on invalid characters; treat that as "does not parse".
    let (path, source) = (path.to_string(), source.to_string());
    std::panic::catch_unwind(move || {
        let tokens = crate::lexer::Lexer::new(&source).tokenize_with_locations();
        let mut parser = crate::parser::Parser::new_with_source(tokens, path, source.clone());
        parser.parse().is_ok()
    })
    .unwrap_or(false)
}

fn parse_program(path: &str, source: &str) -> Option<crate::parser::Program<'static>> {
    let (path, source) = (path.to_string(), source.to_string());
    std::panic::catch_unwind(move || {
        let tokens = crate::lexer::Lexer::new(&source).tokenize_with_locations();
        let mut parser = crate::parser::Parser::new_with_source(tokens, path, source.clone());
        parser.parse().ok()
    })
    .ok()
    .flatten()
}

/// Declared-type verdicts for the `vec![..]` occurrences of every `.wj` file (see `intrinsics::vec_context`).
/// The declaration index spans all scanned files, so calls across modules resolve.
fn vec_verdicts(files: &[(PathBuf, String)]) -> Vec<crate::intrinsics::vec_context::Verdicts> {
    use crate::intrinsics::vec_context::{verdicts, DeclIndex};
    let programs: Vec<_> = files
        .iter()
        .map(|(p, src)| {
            let wj = p.extension().is_some_and(|e| e == "wj");
            if wj && src.contains("vec!") {
                parse_program(&name_of(p), src)
            } else {
                None
            }
        })
        .collect();
    let mut index = DeclIndex::default();
    for (p, (path, src)) in programs.iter().zip(files) {
        match p {
            Some(prog) => index.add_program(prog),
            // declarations of a file that only lacks `vec!` still count
            None if path.extension().is_some_and(|e| e == "wj") => {
                if let Some(prog) = parse_program(&name_of(path), src) {
                    index.add_program(&prog);
                }
            }
            None => {}
        }
    }
    programs
        .iter()
        .map(|p| p.as_ref().map(|prog| verdicts(prog, &index)).unwrap_or_default())
        .collect()
}

fn name_of(p: &Path) -> String {
    p.display().to_string()
}

/// W0009: delete redundant trailing `return` keywords (needs a parse; a file that does not parse is untouched).
fn fix_trailing_returns(name: &str, text: String) -> String {
    let (n, t) = (name.to_string(), text.clone());
    let edited = std::panic::catch_unwind(move || {
        let tokens = crate::lexer::Lexer::new(&t).tokenize_with_locations();
        let mut parser = crate::parser::Parser::new_with_source(tokens, n, t.clone());
        parser.parse().ok().map(|p| {
            let rs = crate::linter::trailing_return::tail_returns(&p);
            crate::linter::trailing_return::fix_source(&t, &rs)
        })
    });
    match edited {
        Ok(Some(new_text)) => new_text,
        _ => text,
    }
}

/// ADR-0004: `thread { }` -> `spawn { }`, `ch <- v` -> `ch.send(v)`, `<-ch` -> `ch.recv()` (WJ0191), then a task nobody
/// waits on is started inside a `scope { }` that ends with its block (WJ0190). Runs before the parse guard: a file
/// with a removed form does not parse until it is migrated. Returns the text and the number of edits.
fn migrate_concurrency(name: &str, mut text: String) -> (String, usize) {
    let mut n = 0;
    for _ in 0..16 {
        let diags = crate::check::concurrency_diagnostics(name, &text);
        let edits: Vec<_> = crate::diagnostics::apply::collect_edits(&diags).into_values().flatten().collect();
        match crate::diagnostics::apply::apply_edits(&text, &edits) {
            Some(t) if !edits.is_empty() && t != text => {
                n += edits.len();
                text = t;
            }
            _ => break,
        }
    }
    (text, n)
}

/// ADR-0018: `Option<T>` -> `T?` and `x.unwrap_or(d)` -> `x ?? d` (conservative; see `intrinsics::option_fix`).
/// Returns the new text and every `unwrap_or` call left in place (reported and counted as manual migrations).
fn surface_fix_options(text: String) -> (String, Vec<crate::intrinsics::option_fix::Declined>) {
    let fixed = crate::intrinsics::option_fix::fix_options(&text);
    (fixed.text, fixed.declined)
}

fn is_target(p: &Path, docs: bool) -> bool {
    p.extension().is_some_and(|e| e == "wj" || (docs && e == "md"))
}

fn collect(path: &Path, out: &mut Vec<PathBuf>, docs: bool) -> Result<()> {
    if path.is_file() {
        if is_target(path, docs) {
            out.push(path.to_path_buf());
        }
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let p = entry?.path();
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if p.is_dir() {
            if matches!(name, "target" | "build" | ".git" | "node_modules" | "out") {
                continue;
            }
            collect(&p, out, docs)?;
        } else if is_target(&p, docs) {
            out.push(p);
        }
    }
    Ok(())
}

/// Insert `mut` where a local binding is changed without it (WJ0051) and migrate changed parameters and arguments to
/// `edit` (WJ0218, WJ0220), in the program at `path` and, with `docs`, in every ```wj code fence of the `.md` files
/// under it (each fence is its own program). Returns (files, rewrites, manual): a rewrite is one diagnostic's fix (a
/// fix that renames a reference in five places is one rewrite), and a diagnostic whose fix is missing or only suggested is a
/// manual migration.
fn add_missing_mut(path: &Path, check: bool, docs: bool) -> Result<(usize, usize, usize)> {
    // 0.50.0 `edit` (WJ0218): declaring `edit n` makes its calls need `edit a`, which makes `let a` need `mut`; each
    // round applies what the previous one made visible
    let (mut files, mut rewrites, mut manual) = (0, 0, 0);
    let mut changed_files: std::collections::BTreeSet<String> = Default::default();
    for round in 0..16 {
        let r = add_missing_mut_round(path, check, docs && round == 0)?;
        files = files.max(r.files);
        rewrites += r.rewrites;
        // what is left after the last round is what a person migrates
        manual = r.manual;
        changed_files.extend(r.names);
        if check || r.rewrites == 0 {
            break;
        }
    }
    Ok((files.max(changed_files.len()), rewrites, manual))
}

/// One round of `add_missing_mut`.
struct MutRound {
    files: usize,
    rewrites: usize,
    manual: usize,
    names: Vec<String>,
}

fn add_missing_mut_round(path: &Path, check: bool, docs: bool) -> Result<MutRound> {
    let has_wj = path.is_dir() || path.extension().is_some_and(|e| e == "wj");
    let checked = if has_wj {
        crate::check::local_mutability(path)?
    } else {
        crate::check::Checked { report: crate::diagnostics::Report::new("check", Vec::new()), scope: Default::default(), sources: Default::default() }
    };
    let outcome = crate::check::apply_fixes(&checked.report.diagnostics, &checked.sources, !check)?;
    for f in &outcome.files_skipped {
        crate::neprintln!("warning: {f}: adding `mut` would not parse; left unchanged");
    }
    // only a diagnostic whose fix `wj fix` applies is a rewrite: a changed loop copy (WJ0208) has no fix, and WJ0211 on an
    // `edit` parameter only suggests one
    let mut rewrites = 0;
    let mut manual = 0;
    for d in &checked.report.diagnostics {
        let at = d.secondary_spans.first().or(d.primary_span.as_ref());
        let skipped = at.is_some_and(|s| outcome.files_skipped.contains(&s.file));
        let applied = d
            .fixes
            .iter()
            .any(|f| f.applicability == crate::diagnostics::Applicability::MachineApplicable);
        if !applied || skipped {
            if d.severity == crate::diagnostics::Severity::Error {
                manual += 1;
                if let Some(s) = d.primary_span.as_ref() {
                    crate::nprintln!(
                        "{}:{}: {} ({}, needs a manual migration{})",
                        s.file,
                        s.line_start,
                        d.message,
                        d.code,
                        // a rewrite that changes what the program does is the author's choice (WJ0211 on an `edit` parameter)
                        match d.fixes.first().filter(|_| !applied) {
                            Some(f) => format!("; suggested, not applied: {}", f.description),
                            None => String::new(),
                        }
                    );
                }
            }
            continue;
        }
        rewrites += 1;
        let Some(decl) = at else { continue };
        let name = checked.sources.get(&decl.file).and_then(|t| t.get(decl.byte_start..decl.byte_end)).unwrap_or("?");
        let verb = if check { "is missing" } else { "added" };
        let what = match d.code.as_str() {
            c if c == crate::check::local_mut::param_moved::CODE => "a local copy",
            c if c == crate::check::local_mut::edit_marker::CODE => "`edit`",
            _ => "`mut`",
        };
        if d.code == crate::check::local_mut::edit_marker::CODE
            || d.code == crate::check::local_mut::edit_marker::CODE_LOCAL_REF
        {
            let fix = &d.fixes[0].description;
            crate::nprintln!(
                "{}:{}: {fix} ({}{})",
                decl.file,
                decl.line_start,
                d.code,
                if check { ", not applied" } else { "" }
            );
        } else {
            crate::nprintln!(
                "{}:{}: `{name}` is changed: {what} {verb} ({})",
                decl.file,
                decl.line_start,
                d.code
            );
        }
    }
    let names: Vec<String> = crate::diagnostics::apply::collect_edits(&checked.report.diagnostics)
        .into_keys()
        .filter(|f| !outcome.files_skipped.contains(f))
        .collect();
    let (mut files, mut edits) = (outcome.files_changed, rewrites);
    if docs {
        let mut md = Vec::new();
        collect(path, &mut md, true)?;
        for file in md.iter().filter(|p| p.extension().is_some_and(|e| e == "md")) {
            let text = fs::read_to_string(file)?;
            let (new, n) = mut_in_fences(&text);
            if n > 0 {
                files += 1;
                edits += n;
                crate::nprintln!("fixed {} ({n} `mut` added in code fences)", file.display());
                if !check {
                    fs::write(file, new)?;
                }
            }
        }
    }
    Ok(MutRound {
        files,
        rewrites: edits,
        manual,
        names,
    })
}

/// ADR-0040 (WJ0194): add the `pub use child::Name` lines a program relies on without having. Each round adds the
/// missing lines of every module; a name reached through two levels needs a second round. A diagnostic without a
/// fix (the re-exporting module is declared inline) is listed and counted as manual. Returns (files, edits, manual).
fn add_missing_reexports(path: &Path, check: bool) -> Result<(usize, usize, usize)> {
    if !(path.is_dir() || path.extension().is_some_and(|e| e == "wj")) {
        return Ok((0, 0, 0));
    }
    let mut changed: std::collections::BTreeSet<String> = Default::default();
    let mut edits = 0;
    let mut manual = 0;
    let mut printed: std::collections::BTreeSet<String> = Default::default();
    for _ in 0..64 {
        let checked = crate::check::implicit_reexports(path)?;
        let diags = &checked.report.diagnostics;
        if diags.is_empty() {
            manual = 0;
            break;
        }
        manual = diags.iter().filter(|d| d.fixes.is_empty()).count();
        let outcome = crate::check::apply_fixes(diags, &checked.sources, !check)?;
        for f in &outcome.files_skipped {
            crate::neprintln!("warning: {f}: adding a `pub use` would not parse; left unchanged");
        }
        let verb = if check { "is missing" } else { "added" };
        for d in diags {
            match d.fixes.first().and_then(|f| f.edits.first()) {
                Some(e) => {
                    if printed.insert(format!("{}\n{}", e.span.file, e.replacement)) {
                        crate::nprintln!(
                            "{}:{}: `{}` ({verb}, {})",
                            e.span.file,
                            e.span.line_start,
                            e.replacement.trim(),
                            d.code
                        )
                    }
                }
                None => crate::nprintln!(
                    "{}: {} (needs a manual `pub use`)",
                    d.primary_span
                        .as_ref()
                        .map(|s| format!("{}:{}", s.file, s.line_start))
                        .unwrap_or_default(),
                    d.message
                ),
            }
        }
        edits += outcome.edits_applied;
        if check || outcome.edits_applied == 0 {
            break;
        }
        // files changed this round
        for d in diags {
            for e in d.fixes.iter().flat_map(|f| &f.edits) {
                changed.insert(e.span.file.clone());
            }
        }
    }
    let files = if check { checked_files_needing(path)? } else { changed.len() };
    Ok((files, edits, manual))
}

/// `--check`: the number of module files that lack a `pub use` line.
fn checked_files_needing(path: &Path) -> Result<usize> {
    let checked = crate::check::implicit_reexports(path)?;
    let files: std::collections::BTreeSet<String> = checked.report.diagnostics.iter().flat_map(|d| d.fixes.iter().flat_map(|f| f.edits.iter().map(|e| e.span.file.clone()))).collect();
    Ok(files.len())
}

/// Whether a fence info string (```wj, ```wj,test, ```windjammer) holds Windjammer code.
fn is_wj_fence(line: &str) -> bool {
    let info = line.trim().strip_prefix("```").unwrap_or("");
    !line.trim().is_empty() && line.trim().starts_with("```") && matches!(info.split(',').next(), Some("wj" | "windjammer"))
}

/// `md` with `mut` inserted in the code fences that change a binding declared without it, and the edit count.
fn mut_in_fences(md: &str) -> (String, usize) {
    let mut out = String::with_capacity(md.len() + 16);
    let mut count = 0;
    let mut lines = md.split_inclusive('\n');
    while let Some(line) = lines.next() {
        out.push_str(line);
        if !is_wj_fence(line) {
            continue;
        }
        let mut body = String::new();
        let mut closing = None;
        for l in lines.by_ref() {
            if l.trim() == "```" {
                closing = Some(l);
                break;
            }
            body.push_str(l);
        }
        let diags = crate::check::local_mutability_sources(&[("fence.wj".to_string(), body.clone())]);
        let edits: Vec<crate::diagnostics::Edit> = crate::diagnostics::apply::collect_edits(&diags).into_values().flatten().collect();
        match crate::diagnostics::apply::apply_edits(&body, &edits).filter(|new| parses("fence.wj", new)) {
            Some(new) if !edits.is_empty() => {
                count += edits.len();
                out.push_str(&new);
            }
            _ => out.push_str(&body),
        }
        if let Some(c) = closing {
            out.push_str(c);
        }
    }
    (out, count)
}

/// Fix a path (file or directory). With `check`, nothing is written and the call fails if
/// any file would change.
pub fn execute(path: &Path, check: bool, docs: bool) -> Result<FixSummary> {
    if !path.exists() {
        bail!("Path does not exist: {}", path.display());
    }
    let mut files = Vec::new();
    collect(path, &mut files, docs)?;
    files.sort();
    let mut summary = FixSummary::default();
    let sources: Vec<(PathBuf, String)> = files
        .iter()
        .map(|f| Ok((f.clone(), fs::read_to_string(f)?)))
        .collect::<Result<_>>()?;
    let verdicts = vec_verdicts(&sources);
    for (idx, (file, (_, source))) in files.iter().zip(sources).enumerate() {
        let source = source;
        let mut conc_rewrites = 0;
        let mut option_declined = Vec::new();
        summary.files_scanned += 1;
        let is_md = file.extension().is_some_and(|e| e == "md");
        let out = if is_md {
            let text = surface_fix::fix_markdown(&source);
            surface_fix::FixOutput {
                findings: Vec::new(),
                text,
            }
        } else {
            let (migrated, conc) = migrate_concurrency(&name_of(file), source.clone());
            conc_rewrites = conc;
            let mut out = surface_fix::fix_source_with(&migrated, &verdicts[idx]);
            out.text = fix_trailing_returns(&name_of(file), out.text);
            let (text, declined) = surface_fix_options(out.text);
            out.text = text;
            option_declined = declined;
            out.text = crate::linter::redundant_as_str::fix(&out.text);
            // one `std::test` module: removed assertion spellings become the canonical names
            let (renamed, n) = crate::stdlib_surface::removed_names::fix(&out.text);
            out.text = renamed;
            conc_rewrites += n;
            out
        };
        summary.skipped += out.skipped_count() + option_declined.len();
        for d in &option_declined {
            crate::nprintln!(
                "{}:{}: `unwrap_or` needs manual migration to `??`: {}",
                file.display(),
                d.line,
                d.reason
            );
        }
        for f in out.findings.iter().filter(|f| f.replacement.is_none() && f.original.starts_with("vec!")) {
            crate::nprintln!("{}:{}:{}: {}", file.display(), f.line, f.col, f.message);
        }
        if out.text == source {
            continue;
        }
        let name = file.display().to_string();
        // a file the ADR-0004 migration changed did not parse before it; the result must parse
        if !is_md && !((conc_rewrites > 0 || parses(&name, &source)) && parses(&name, &out.text)) {
            crate::neprintln!(
                "warning: {name}: does not parse before/after rewrite; left unchanged"
            );
            summary.skipped += 1; // the file keeps its old spelling: counted, never silent
            continue;
        }
        summary.files_changed += 1;
        summary.rewrites += (out.changed_count() + conc_rewrites).max(1);
        if !check {
            fs::write(file, &out.text)?;
        }
        crate::nprintln!(
            "fixed {} ({} rewrite(s))",
            name,
            out.changed_count() + conc_rewrites
        );
    }
    // ADR-0040: every name a module is used for without re-exporting it gets its `pub use` line
    let (re_files, re_edits, re_manual) = add_missing_reexports(path, check)?;
    summary.files_changed += re_files;
    summary.rewrites += re_edits;
    summary.skipped += re_manual;
    // ADR-0002: every local binding the program changes is declared `mut` (WJ0051), after the rewrites above
    let (mut_files, mut_edits, mut_manual) = add_missing_mut(path, check, docs)?;
    summary.files_changed += mut_files;
    summary.rewrites += mut_edits;
    summary.skipped += mut_manual;
    crate::nprintln!(
        "wj fix: {} file(s) scanned, {} changed, {} rewrite(s), {} occurrence(s) need manual migration",
        summary.files_scanned, summary.files_changed, summary.rewrites, summary.skipped
    );
    if check && summary.files_changed > 0 {
        bail!("{} file(s) need `wj fix`", summary.files_changed);
    }
    Ok(summary)
}
