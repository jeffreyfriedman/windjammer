//! Registry of generated files and region generators; the only place that maps names to code.

use super::{gen_cli, gen_deps, gen_errors, gen_interp, gen_lang, gen_llms, gen_meta, gen_stdlib, gen_targets, util, Ctx, Finding};
use std::collections::BTreeMap;

pub const HEADER_MARK: &str = "GENERATED FILE - DO NOT EDIT";

/// Generated files that are committed: none. A generated file in git is a merge conflict between every two PRs that touch
/// its source, so every generated file is built by the docs pipeline (`PUBLISHED`). The list stays so that a new committed
/// generated file is a deliberate, reviewed addition, and so region generators and the stray-header scan have one registry.
pub const COMMITTED: &[(&str, &str)] = &[];

/// Generated files that are built, never committed: `wj-docs gen --out DIR` writes them (default `target/docs-gen/`).
/// Each must be listed in `.gitignore`, render without error, render identically twice, and not be tracked in git.
pub const PUBLISHED: &[(&str, &str)] = &[
    ("docs/reference/cli.md", "cli"),
    ("docs/reference/keywords.md", "keywords"),
    ("docs/reference/intrinsics.md", "intrinsics"),
    ("docs/reference/errors.md", "errors"),
    ("docs/reference/targets.md", "targets"),
    ("docs/reference/stdlib.md", "stdlib"),
    ("docs/book/src/reference/cli.md", "cli"),
    ("docs/book/src/reference/cli-guarantees.md", "cli_promises"),
    ("docs/book/src/reference/keywords.md", "keywords"),
    ("docs/book/src/reference/diagnostic-codes.md", "errors"),
    ("docs/book/src/reference/targets.md", "targets"),
    ("docs/book/src/reference/std.md", "stdlib"),
    ("docs/book/src/reference/grammar.md", "grammar"),
    ("llms.txt", "llms_txt"),
    ("llms-full.txt", "llms_full"),
    ("docs/errors/errors.md", "error_catalog"),
    ("docs/generated/metrics.json", "metrics"),
    ("docs/generated/deps.md", "deps_md"),
    ("docs/generated/deps.dot", "deps_dot"),
];

/// Published files under `docs/generated/` are written only by `gen --out`. Every other published file (reference pages,
/// book reference pages, `llms*.txt`, the error catalog) is also built in place by `wj-docs build` / `gen`, because
/// documents link to them and other checks read them; the checkout lists them in `.gitignore`.
pub fn in_place(path: &str) -> bool {
    !path.starts_with("docs/generated/")
}

pub const DEFAULT_OUT_DIR: &str = "target/docs-gen";

/// Where a published file lands under the `--out` directory: `docs/generated/X` is written as `X`.
pub fn out_rel(path: &str) -> &str {
    path.strip_prefix("docs/generated/").unwrap_or(path)
}

const FAIL_PIPELINE: &str = "generated files are built by the docs pipeline (wj-docs gen --out), not committed";

fn header(name: &str) -> String {
    if name == "deps_dot" {
        return format!("// {HEADER_MARK}. Generator: `{name}` (wj-docs gen --out, tools/docs_truth/).\n");
    }
    format!("<!-- {HEADER_MARK}. Generator: `{name}` (scripts/docs_gen.sh, tools/docs_truth/). Checked by `cargo test --test all docs_truth`. -->\n\n")
}

/// Body of a generator, without header.
pub fn body(ctx: &Ctx, name: &str) -> Result<String, String> {
    Ok(match name {
        "cli" => gen_cli::cli(&ctx.cli),
        "keywords" => gen_lang::keywords(),
        "intrinsics" => gen_lang::intrinsics(),
        "errors" => gen_errors::errors(ctx),
        "error_catalog" => windjammer::error_catalog::ErrorCatalog::new().generate_markdown(),
        "targets" => gen_targets::targets(ctx),
        "stdlib" => gen_stdlib::stdlib(ctx),
        "metrics" => gen_meta::metrics_json(ctx),
        "deps_md" => gen_deps::deps_md(ctx)?,
        "deps_dot" => gen_deps::deps_dot(ctx)?,
        "cli_promises" => super::book::cli_promises(ctx),
        "grammar" => super::book::grammar(ctx),
        "llms_txt" => gen_llms::llms_txt(ctx)?,
        "llms_full" => gen_llms::llms_full(ctx)?,
        _ => return Err(format!("unknown generator `{name}`")),
    })
}

pub fn render_file(ctx: &Ctx, name: &str) -> Result<String, String> {
    let b = body(ctx, name)?;
    Ok(if matches!(name, "metrics" | "llms_txt" | "llms_full") {
        b
    } else {
        format!("{}{}", header(name), b.trim_end().to_string() + "\n")
    })
}

/// Content of a `<!-- wj:gen name=... -->` region.
pub fn region(ctx: &Ctx, name: &str, args: &BTreeMap<String, String>) -> Result<String, String> {
    match name {
        "cli_commands" => Ok(gen_cli::command_table(&ctx.cli)),
        "targets_summary" => Ok(gen_targets::summary(ctx)),
        "showcase_loc" => super::book_showcase::loc_table(ctx, args.get("page").ok_or("showcase_loc needs page=")?),
        "file_bytes" => super::book_showcase::file_bytes(ctx, args.get("path").ok_or("file_bytes needs path=")?),
        "pilot6_table" => super::book_pilot::table(ctx),
        "pilot6_by_task" => super::book_pilot::by_task(ctx),
        "pilot6_paired" => super::book_pilot::paired(ctx),
        "pilot6_value" => super::book_pilot::value(ctx, args.get("path").ok_or("pilot6_value needs path=")?, args.get("digits").and_then(|d| d.parse().ok()).unwrap_or(0)),
        "adr_index" => Ok(gen_meta::adr_index(ctx)),
        "vscode_package" => Ok(gen_meta::vscode_package(ctx)),
        "interpreter_supported" => Ok(gen_interp::supported()),
        "interpreter_unsupported" => Ok(gen_interp::unsupported()),
        "lint_range" => Ok(gen_errors::lint_range()),
        "metric" => gen_meta::metric(ctx, args.get("key").ok_or("metric needs key=")?),
        other
            if COMMITTED.iter().chain(PUBLISHED).any(|(_, g)| *g == other)
                && !matches!(other, "metrics" | "llms_txt" | "llms_full") =>
        {
            body(ctx, other)
        }
        other => Err(format!("unknown region generator `{other}`")),
    }
}

/// Build the in-place published files (`wj-docs build`): idempotent, atomic per file, never touches tracked files.
pub fn build_in_place(ctx: &Ctx) -> Result<Vec<String>, String> {
    write_all(ctx)
}

pub fn write_all(ctx: &Ctx) -> Result<Vec<String>, String> {
    let mut changed = Vec::new();
    for (path, name) in COMMITTED
        .iter()
        .chain(PUBLISHED.iter().filter(|(p, _)| in_place(p)))
    {
        let new = render_file(ctx, name)?;
        let full = ctx.root.join(path);
        if std::fs::read_to_string(&full).ok().as_deref() != Some(new.as_str()) {
            std::fs::create_dir_all(full.parent().unwrap()).map_err(|e| e.to_string())?;
            let tmp = temp_path(&full);
            std::fs::write(&tmp, new)
                .and_then(|_| std::fs::rename(&tmp, &full))
                .map_err(|e| {
                    let _ = std::fs::remove_file(&tmp);
                    format!("{}: {e}", full.display())
                })?;
            changed.push(path.to_string());
        }
    }
    Ok(changed)
}

/// A temp file next to `full` that no other writer uses. Tests, `wj-docs` subprocesses and parallel test threads all build
/// in place on a fresh clone at the same time; a shared temp name let one writer truncate or rename another's file. Each
/// writer gets its own name (process id plus a per-process counter), and the rename that publishes it is atomic.
pub fn temp_path(full: &std::path::Path) -> std::path::PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = full
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    full.with_file_name(format!(".{name}.{}.{n}.tmp-gen", std::process::id()))
}

/// Where the book workflow (`.github/workflows/book.yml`) serves a published file, or `None` when it is not on the site.
/// Committed documents link built pages through this URL: the repository copy is gitignored, so a relative link is a 404
/// on GitHub and in a fresh clone (gate: `links::built_link`).
pub fn site_url(path: &str) -> Option<String> {
    let rel = if let Some(page) = path.strip_prefix("docs/reference/") {
        format!("reference/{page}")
    } else if let Some(page) = path.strip_prefix("docs/book/src/") {
        page.strip_suffix(".md").map(|p| format!("{p}.html"))?
    } else if path == "docs/errors/errors.md" || path == "llms.txt" || path == "llms-full.txt" {
        path.strip_prefix("docs/").unwrap_or(path).to_string()
    } else {
        return None;
    };
    PUBLISHED
        .iter()
        .any(|(p, _)| *p == path)
        .then(|| format!("{SITE}{rel}"))
}

/// The published site (GitHub Pages for the public repository; `site-url` in `docs/book/book.toml`).
pub const SITE: &str = "https://jeffreyfriedman.github.io/windjammer/";

/// Render every published file into `out` (`wj-docs gen --out`); returns the paths written.
pub fn write_published(ctx: &Ctx, out: &std::path::Path) -> Result<Vec<String>, String> {
    let mut written = Vec::new();
    write_all(ctx)?; // renderers such as llms-full.txt read the built pages
    for (path, name) in PUBLISHED {
        let full = out.join(out_rel(path));
        std::fs::create_dir_all(full.parent().unwrap()).map_err(|e| e.to_string())?;
        std::fs::write(&full, render_file(ctx, name)?).map_err(|e| e.to_string())?;
        written.push(full.to_string_lossy().to_string());
    }
    Ok(written)
}

pub fn check(ctx: &Ctx) -> Vec<Finding> {
    let mut out = check_committed(ctx);
    out.extend(check_published(ctx, &render_file));
    out
}

fn is_generated_header(text: &str) -> bool {
    text.lines().take(3).any(|l| l.contains(HEADER_MARK))
}

fn check_committed(ctx: &Ctx) -> Vec<Finding> {
    let mut out = Vec::new();
    for (path, name) in COMMITTED {
        match render_file(ctx, name) {
            Err(e) => out.push(Finding::fail("gen", path, 0, e)),
            Ok(want) => {
                let have = ctx.read(path);
                if have.is_empty() {
                    out.push(Finding::fail("gen", path, 0, "generated file missing: run scripts/docs_gen.sh"));
                } else if have != want {
                    let line = have.lines().zip(want.lines()).position(|(a, b)| a != b).map(|i| i + 1).unwrap_or(1);
                    out.push(Finding::fail("gen", path, line, "generated file is stale or hand-edited: run scripts/docs_gen.sh"));
                }
            }
        }
    }
    let registered: Vec<&str> = COMMITTED.iter().chain(PUBLISHED).map(|(p, _)| *p).collect();
    for f in util::walk(&ctx.root.join("docs")) {
        let rel = format!("docs/{f}");
        if registered.contains(&rel.as_str()) || !(f.ends_with(".md") || f.ends_with(".json") || f.ends_with(".dot")) {
            continue;
        }
        if rel.starts_with("docs/reference/") && rel != "docs/reference/README.md" {
            out.push(Finding::fail("gen", &rel, 1, "hand-written file in docs/reference/ (that directory is generated only; register a generator or move it)"));
        } else if is_generated_header(&ctx.read(&rel)) {
            out.push(Finding::fail("gen", &rel, 1, format!("carries a GENERATED header but is not in genfiles::COMMITTED or genfiles::PUBLISHED: {FAIL_PIPELINE}")));
        }
    }
    out
}

/// Published files: listed in `.gitignore`, not tracked in git, rendering without error and identically twice.
/// `render` is a parameter so tests can plant a nondeterministic generator.
pub fn check_published(ctx: &Ctx, render: &dyn Fn(&Ctx, &str) -> Result<String, String>) -> Vec<Finding> {
    let mut out = Vec::new();
    let ignore = ctx.read(".gitignore");
    let ignored: Vec<&str> = ignore.lines().map(str::trim).collect();
    let tracked = util::git_tracked_only(&ctx.root);
    for (path, name) in PUBLISHED {
        match (render(ctx, name), render(ctx, name)) {
            (Err(e), _) | (_, Err(e)) => out.push(Finding::fail("gen", path, 0, e)),
            (Ok(a), Ok(b)) if a != b => out.push(Finding::fail("gen", path, 0, format!("generator `{name}` renders differently on two runs (nondeterministic)"))),
            (Ok(a), _) if in_place(path) => {
                let have = ctx.read(path);
                if have.is_empty() {
                    out.push(Finding::fail(
                        "gen",
                        path,
                        0,
                        "published file is not built: run `wj-docs build` (scripts/docs_gen.sh)",
                    ));
                } else if have != a {
                    let line = have
                        .lines()
                        .zip(a.lines())
                        .position(|(x, y)| x != y)
                        .map(|i| i + 1)
                        .unwrap_or(1);
                    out.push(Finding::fail(
                        "gen",
                        path,
                        line,
                        "published file is stale: run `wj-docs build` (scripts/docs_gen.sh)",
                    ));
                }
            }
            _ => {}
        }
        if !ignored.iter().any(|l| *l == *path || l.strip_prefix('/') == Some(*path)) {
            out.push(Finding::fail("gen", path, 0, "published file is not listed in .gitignore"));
        }
        if tracked.as_ref().is_some_and(|t| t.iter().any(|f| f == path)) {
            out.push(Finding::fail("gen", path, 0, format!("generated file is tracked in git: {FAIL_PIPELINE}")));
        }
    }
    out
}
